use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cfb::CompoundFile;
use encoding_rs::WINDOWS_1252;
use flate2::read::ZlibDecoder;

use super::pcblib::{ModelData, PcbLibrary, write_pcblib};
use super::schlib::Component;
use super::version::{AdLibVersion, reencode_component_data};
use crate::error::{AppError, Result};

const PCBLIB_LIBRARY_DATA_TEMPLATE: &str = include_str!("pcblib_library_data_template.txt");

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SchlibRecord {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) header_part_count: usize,
    pub(crate) weight: usize,
    pub(crate) identity: Option<String>,
    /// The `.SchLib` layout `data` is currently written in.
    pub(crate) data_version: AdLibVersion,
    pub(crate) data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PcblibComponentRecord {
    pub(crate) name: String,
    pub(crate) primitive_count: i32,
    pub(crate) parameters: Vec<u8>,
    pub(crate) wide_strings: Vec<u8>,
    pub(crate) data: Vec<u8>,
    pub(crate) extended_primitive_information_header: Option<Vec<u8>>,
    pub(crate) extended_primitive_information: Option<Vec<u8>>,
    pub(crate) unique_id_primitive_information: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct PcblibModelRecord {
    pub(crate) entry: Vec<u8>,
    pub(crate) stream: ModelData,
}

#[derive(Debug, Default)]
pub(crate) struct PcblibRecordLibrary {
    pub(crate) components: Vec<PcblibComponentRecord>,
    pub(crate) models: Vec<PcblibModelRecord>,
}

/// Summary returned by [`merge_library_directory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryMergeSummary {
    pub schlib_files: usize,
    pub pcblib_files: usize,
    pub schlib_components: usize,
    pub pcblib_components: usize,
    pub outputs: Vec<PathBuf>,
}

pub fn directory_has_libraries(input_dir: &Path) -> Result<bool> {
    if !input_dir.is_dir() {
        return Err(AppError::Other(format!(
            "merge input is not a directory: {}",
            input_dir.display()
        )));
    }
    for entry in fs::read_dir(input_dir)? {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
            continue;
        };
        if extension.eq_ignore_ascii_case("SchLib") || extension.eq_ignore_ascii_case("PcbLib") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Merge the Altium libraries directly inside `input_dir` into one library set.
///
/// The output is a base path: `output_base` becomes `<base>.SchLib` and/or
/// `<base>.PcbLib`, depending on which input file types are present. Files are
/// read completely before either output is written. The requested outputs are
/// excluded from discovery; identical records from previous merges are kept once.
pub fn merge_library_directory(
    input_dir: &Path,
    output_base: &Path,
    force: bool,
) -> Result<DirectoryMergeSummary> {
    if !input_dir.is_dir() {
        return Err(AppError::Other(format!(
            "merge input is not a directory: {}",
            input_dir.display()
        )));
    }

    let schlib_path = output_with_extension(output_base, "SchLib");
    let pcblib_path = output_with_extension(output_base, "PcbLib");
    let destinations = [&schlib_path, &pcblib_path]
        .into_iter()
        .filter(|path| path.exists())
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut schlib_paths = Vec::new();
    let mut pcblib_paths = Vec::new();
    for entry in fs::read_dir(input_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if destinations.contains(&path.canonicalize()?) {
            continue;
        }
        let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
            continue;
        };
        if extension.eq_ignore_ascii_case("SchLib") {
            schlib_paths.push(path);
        } else if extension.eq_ignore_ascii_case("PcbLib") {
            pcblib_paths.push(path);
        }
    }
    schlib_paths.sort();
    pcblib_paths.sort();

    if schlib_paths.is_empty() && pcblib_paths.is_empty() {
        return Err(AppError::Other(format!(
            "no source .SchLib or .PcbLib files found in {} after excluding output libraries",
            input_dir.display()
        )));
    }

    let existing = [
        (schlib_paths.is_empty(), &schlib_path),
        (pcblib_paths.is_empty(), &pcblib_path),
    ]
    .into_iter()
    .filter_map(|(unused, path)| (!unused && path.exists()).then_some(path.display().to_string()))
    .collect::<Vec<_>>();
    if !existing.is_empty() {
        let _ = force;
        return Err(AppError::Other(format!(
            "merge output already exists: {}. Choose another output name",
            existing.join(", ")
        )));
    }

    let mut schlib_records = Vec::new();
    let mut schlib_names = HashMap::new();
    for path in &schlib_paths {
        let records = read_schlib_records(path).map_err(|err| {
            AppError::Other(format!("failed to read SchLib {}: {err}", path.display()))
        })?;
        let scratch = temp_path("seex-audit", "SchLib");
        write_schlib_records(&records, &scratch)?;
        let audit = audit_preserved_streams(path, &scratch);
        let _ = fs::remove_file(&scratch);
        audit?;
        for record in records {
            append_unique_record(
                &mut schlib_records,
                &mut schlib_names,
                record.name.clone(),
                record,
                path,
                "SchLib component",
            )?;
        }
    }

    let mut pcblib_library = PcblibRecordLibrary::default();
    let mut footprint_names = HashMap::new();
    let mut model_ids: HashMap<String, (usize, PathBuf)> = HashMap::new();
    for path in &pcblib_paths {
        let library = read_pcblib_records(path).map_err(|err| {
            AppError::Other(format!("failed to read PcbLib {}: {err}", path.display()))
        })?;
        let scratch = temp_path("seex-audit", "PcbLib");
        write_pcblib_records(&library, &scratch)?;
        let audit = audit_preserved_streams(path, &scratch);
        let _ = fs::remove_file(&scratch);
        audit?;
        for component in library.components {
            append_unique_record(
                &mut pcblib_library.components,
                &mut footprint_names,
                component.name.clone(),
                component,
                path,
                "PcbLib component",
            )?;
        }
        for model in library.models {
            let pairs = parse_param_pairs(&cstring_text(&model.entry));
            let id = param_value(&pairs, "ID")
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    AppError::Other(format!("{}: PcbLib model has no ID", path.display()))
                })?;
            let key = id.to_ascii_lowercase();
            if let Some((index, previous_path)) = model_ids.get(&key) {
                let previous = &pcblib_library.models[*index];
                // The model table entry carries the stable ID and all placement
                // metadata. Payload streams are preserved by the first occurrence;
                // duplicate merged outputs have identical entries.
                if previous.entry != model.entry
                    || model_bytes(&previous.stream)? != model_bytes(&model.stream)?
                {
                    return Err(AppError::Other(format!(
                        "conflicting duplicate PcbLib model ID '{id}' in {} and {}",
                        previous_path.display(),
                        path.display()
                    )));
                }
            } else {
                model_ids.insert(key, (pcblib_library.models.len(), path.clone()));
                pcblib_library.models.push(model);
            }
        }
    }

    if let Some(parent) = output_base
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    // Build both outputs before publishing either. Hard links create the
    // destination only when absent, including if another process raced us.
    let stage = temp_path("seex-library-merge", "stage");
    fs::create_dir(&stage)?;
    let mut outputs = Vec::new();
    let result = (|| -> Result<()> {
        let mut staged = Vec::new();
        if !schlib_records.is_empty() {
            let file = stage.join("merged.SchLib");
            write_schlib_records(&schlib_records, &file)?;
            staged.push((file, schlib_path));
        }
        if !pcblib_library.components.is_empty() {
            let file = stage.join("merged.PcbLib");
            write_pcblib_records(&pcblib_library, &file)?;
            staged.push((file, pcblib_path));
        }
        for (file, destination) in staged {
            // Copy into the destination filesystem before atomic publication.
            let sibling = destination.with_extension(format!("seex-stage-{}", std::process::id()));
            let mut target = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&sibling)?;
            let copy = std::io::copy(&mut File::open(&file)?, &mut target);
            drop(target);
            if let Err(error) = copy {
                let _ = fs::remove_file(&sibling);
                return Err(error.into());
            }
            let publish = fs::hard_link(&sibling, &destination);
            let _ = fs::remove_file(&sibling);
            publish?;
            outputs.push(destination);
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    if let Err(error) = result {
        for output in &outputs {
            let _ = fs::remove_file(output);
        }
        return Err(error);
    }

    Ok(DirectoryMergeSummary {
        schlib_files: schlib_paths.len(),
        pcblib_files: pcblib_paths.len(),
        schlib_components: schlib_records.len(),
        pcblib_components: pcblib_library.components.len(),
        outputs,
    })
}

fn output_with_extension(base: &Path, extension: &str) -> PathBuf {
    if base
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
    {
        base.to_path_buf()
    } else {
        base.with_extension(extension)
    }
}

fn append_unique_record<T: PartialEq>(
    records: &mut Vec<T>,
    seen: &mut HashMap<String, (usize, PathBuf)>,
    name: String,
    record: T,
    source: &Path,
    kind: &str,
) -> Result<()> {
    let key = name.to_ascii_lowercase();
    if seen.contains_key(&key) {
        // Equivalent Altium exports can serialize the same component with
        // different compound-file metadata. The component name is the stable
        // identity, so retain the first record.
        let (index, previous) = &seen[&key];
        if records[*index] != record {
            return Err(AppError::Other(format!(
                "Conflicting {kind} '{name}' in {} and {}",
                previous.display(),
                source.display()
            )));
        }
    } else {
        seen.insert(key, (records.len(), source.to_owned()));
        records.push(record);
    }
    Ok(())
}

pub(crate) fn schlib_record_from_component(component: &Component) -> Result<SchlibRecord> {
    parse_schlib_record(
        component.schlib_name().to_string(),
        component.schlib_data_bytes(),
    )
}

pub(crate) fn pcblib_records_from_library(library: &PcbLibrary) -> Result<PcblibRecordLibrary> {
    let path = temp_path("export_pcblib_record", "PcbLib");
    let result = (|| {
        write_pcblib(library, &path)?;
        read_pcblib_records(&path)
    })();
    fs::remove_file(&path).ok();
    result
}

pub(crate) fn read_schlib_records(path: &Path) -> Result<Vec<SchlibRecord>> {
    let file =
        File::open(path).map_err(|e| crate::text_export::io_error("read library", path, e))?;
    let mut compound = CompoundFile::open(file)?;
    let header = read_stream_bytes(&mut compound, "/FileHeader")?;
    let header_pairs = first_schlib_param_block_pairs(&header, "SchLib file header")?;
    // The minor version says which pin layout every record of this library is
    // in. Extremely old libraries without one use the legacy-era layouts.
    let data_version = match param_value(&header_pairs, "MINORVERSION")
        .and_then(|value| value.trim().parse::<u32>().ok())
    {
        Some(2..) => AdLibVersion::Modern,
        _ => AdLibVersion::Legacy,
    };
    let count = parse_usize_param(&header_pairs, "COMPCOUNT").unwrap_or(0);
    let names: Vec<String> = (0..count)
        .filter_map(|index| param_value(&header_pairs, &format!("LIBREF{index}")))
        .map(ToOwned::to_owned)
        .collect();

    let derived_sections = collect_sections(names.iter().map(String::as_str));
    let explicit_sections = read_schlib_section_keys(&mut compound).unwrap_or_default();
    let mut records = Vec::with_capacity(names.len());
    for (index, name) in names.into_iter().enumerate() {
        let section_key = resolve_section_key(
            &mut compound,
            &name,
            explicit_sections.get(&name).map(String::as_str),
            &derived_sections[index],
            "Data",
        )?;
        let data = read_stream_bytes(&mut compound, &format!("/{section_key}/Data"))?;
        let mut record = parse_schlib_record(name, data)?;
        record.data_version = data_version;
        records.push(record);
    }
    Ok(records)
}

pub(crate) fn write_schlib_records(records: &[SchlibRecord], output_path: &Path) -> Result<()> {
    write_schlib_records_with_version(records, output_path, AdLibVersion::Modern)
}

/// Writes the records as an `.SchLib` of `version`.
///
/// Records built by seex carry the modern layout while records read from an
/// older library keep theirs; each record knows which layout it is in and is
/// re-encoded to the target before it is written. A merged library therefore
/// always comes out in one consistent format, whichever sources it was made
/// from.
pub(crate) fn write_schlib_records_with_version(
    records: &[SchlibRecord],
    output_path: &Path,
    version: AdLibVersion,
) -> Result<()> {
    if records.is_empty() {
        return Err(AppError::Other(
            "cannot write empty SchLib library".to_string(),
        ));
    }

    // The storage names stay ASCII-safe (`collect_sections` derives them from
    // the name); the header carries the real name in the generation's own
    // encoding (UTF-8 companion for modern, GBK for legacy).
    let sections = collect_sections(records.iter().map(|record| record.name.as_str()));
    let section_pairs =
        collect_section_key_pairs(records.iter().map(|record| record.name.as_str()), &sections);
    let file = File::create(output_path)
        .map_err(|e| crate::text_export::io_error("write library", output_path, e))?;
    let mut compound = CompoundFile::create(file)?;

    write_stream(
        &mut compound,
        "/FileHeader",
        &schlib_file_header_bytes_for(records, version),
    )?;
    if !section_pairs.is_empty() {
        write_stream(
            &mut compound,
            "/SectionKeys",
            &schlib_section_keys_bytes(&section_pairs, version),
        )?;
    }
    for (record, section_key) in records.iter().zip(sections.iter()) {
        compound.create_storage(&format!("/{section_key}/"))?;
        let (data, _) = reencode_component_data(&record.data, record.data_version, version)?;
        write_stream(&mut compound, &format!("/{section_key}/Data"), &data)?;
    }
    write_stream(&mut compound, "/Storage", &schlib_storage_bytes())?;
    compound.flush()?;
    Ok(())
}

pub(crate) fn read_pcblib_records(path: &Path) -> Result<PcblibRecordLibrary> {
    let file =
        File::open(path).map_err(|e| crate::text_export::io_error("read library", path, e))?;
    let mut compound = CompoundFile::open(file)?;
    let names = read_pcblib_component_names(&mut compound)?;
    let derived_sections = collect_sections(names.iter().map(String::as_str));
    let explicit_sections = read_pcblib_section_keys(&mut compound).unwrap_or_default();

    let mut components = Vec::with_capacity(names.len());
    for (index, name) in names.into_iter().enumerate() {
        let section_key = resolve_section_key(
            &mut compound,
            &name,
            explicit_sections.get(&name).map(String::as_str),
            &derived_sections[index],
            "Header",
        )?;
        let primitive_count = read_storage_header(
            &mut compound,
            &format!("/{section_key}/Header"),
            "PcbLib component header",
        )?;
        let parameters = read_stream_bytes(&mut compound, &format!("/{section_key}/Parameters"))?;
        let wide_strings =
            read_stream_bytes(&mut compound, &format!("/{section_key}/WideStrings"))?;
        let data = read_stream_bytes(&mut compound, &format!("/{section_key}/Data"))?;
        let unique_id_primitive_information = read_stream_bytes(
            &mut compound,
            &format!("/{section_key}/UniqueIdPrimitiveInformation/Data"),
        )?;
        // Custom pad solder mask openings are described by the extended primitive
        // information stream, so it has to survive merge/append exports as well.
        let extended_primitive_information_header = read_optional_stream_bytes(
            &mut compound,
            &format!("/{section_key}/ExtendedPrimitiveInformation/Header"),
        );
        let extended_primitive_information = read_optional_stream_bytes(
            &mut compound,
            &format!("/{section_key}/ExtendedPrimitiveInformation/Data"),
        );
        let _ = first_param_block_pairs(&parameters, "PcbLib parameters")?;
        components.push(PcblibComponentRecord {
            name,
            primitive_count,
            parameters,
            wide_strings,
            data,
            extended_primitive_information_header,
            extended_primitive_information,
            unique_id_primitive_information,
        });
    }

    let model_count = read_storage_header(
        &mut compound,
        "/Library/Models/Header",
        "PcbLib models header",
    )?;
    let model_entries = read_pcblib_model_entries(&mut compound, model_count.max(0) as usize)?;

    Ok(PcblibRecordLibrary {
        components,
        models: model_entries,
    })
}

pub(crate) fn write_pcblib_records(
    library: &PcblibRecordLibrary,
    output_path: &Path,
) -> Result<()> {
    let file = File::create(output_path)
        .map_err(|e| crate::text_export::io_error("write library", output_path, e))?;
    let mut compound = CompoundFile::create(file)?;
    let sections = collect_sections(library.components.iter().map(|record| record.name.as_str()));
    let section_pairs = collect_section_key_pairs(
        library.components.iter().map(|record| record.name.as_str()),
        &sections,
    );

    write_stream(&mut compound, "/FileHeader", &pcblib_file_header_bytes())?;
    if !section_pairs.is_empty() {
        write_stream(
            &mut compound,
            "/SectionKeys",
            &pcblib_section_keys_bytes(&section_pairs),
        )?;
    }

    compound.create_storage("/Library/")?;
    write_stream(&mut compound, "/Library/Header", &storage_header_bytes(1))?;
    write_stream(
        &mut compound,
        "/Library/Data",
        &pcblib_library_data_bytes(library, output_path),
    )?;

    compound.create_storage("/Library/Models/")?;
    write_stream(
        &mut compound,
        "/Library/Models/Header",
        &storage_header_bytes(library.models.len() as i32),
    )?;
    write_stream(
        &mut compound,
        "/Library/Models/Data",
        &pcblib_models_data_bytes(&library.models),
    )?;
    for (index, model) in library.models.iter().enumerate() {
        let path = format!("/Library/Models/{index}");
        let mut stream = compound.create_stream(&path)?;
        model.stream.copy_to(&mut stream)?;
    }

    compound.create_storage("/Library/Textures/")?;
    write_stream(
        &mut compound,
        "/Library/Textures/Header",
        &storage_header_bytes(0),
    )?;
    write_stream(&mut compound, "/Library/Textures/Data", &[])?;

    compound.create_storage("/Library/ModelsNoEmbed/")?;
    write_stream(
        &mut compound,
        "/Library/ModelsNoEmbed/Header",
        &storage_header_bytes(0),
    )?;
    write_stream(&mut compound, "/Library/ModelsNoEmbed/Data", &[])?;

    for (component, section_key) in library.components.iter().zip(sections.iter()) {
        compound.create_storage(&format!("/{section_key}/"))?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/Header"),
            &storage_header_bytes(component.primitive_count),
        )?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/Parameters"),
            &component.parameters,
        )?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/WideStrings"),
            &component.wide_strings,
        )?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/Data"),
            &component.data,
        )?;
        if let Some(extended_primitive_information) = &component.extended_primitive_information {
            let header = component
                .extended_primitive_information_header
                .clone()
                .unwrap_or_else(|| storage_header_bytes(0));
            compound.create_storage(&format!("/{section_key}/ExtendedPrimitiveInformation/"))?;
            write_stream(
                &mut compound,
                &format!("/{section_key}/ExtendedPrimitiveInformation/Header"),
                &header,
            )?;
            write_stream(
                &mut compound,
                &format!("/{section_key}/ExtendedPrimitiveInformation/Data"),
                extended_primitive_information,
            )?;
        }
        compound.create_storage(&format!("/{section_key}/UniqueIdPrimitiveInformation/"))?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/UniqueIdPrimitiveInformation/Header"),
            &storage_header_bytes(component.primitive_count),
        )?;
        write_stream(
            &mut compound,
            &format!("/{section_key}/UniqueIdPrimitiveInformation/Data"),
            &component.unique_id_primitive_information,
        )?;
    }

    compound.flush()?;
    Ok(())
}

pub(crate) fn normalize_lcsc_id(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let Some(digits) = trimmed
        .strip_prefix('C')
        .or_else(|| trimmed.strip_prefix('c'))
    else {
        return None;
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(format!("C{digits}"))
}

// ---------------------------------------------------------------------------
// Viewer editing of Altium libraries
// ---------------------------------------------------------------------------

/// One device of a `.SchLib`, as the viewer shows and edits it.
#[derive(Debug, Clone)]
pub(crate) struct SchlibDeviceInfo {
    pub name: String,
    pub description: String,
    /// The text of the Designator record (`RECORD=34`).
    pub designator: String,
    /// The text of the Comment record (`RECORD=41`, `NAME=Comment`).
    pub comment: String,
    /// The parameter rows the device carries, in file order (Comment excluded).
    pub parameters: Vec<(String, String)>,
    /// The footprint the device links to: the PCBLIB implementation record's
    /// MODELNAME (RECORD=45), when it has one.
    pub footprint: Option<String>,
}

/// One footprint of a `.PcbLib` with its parameter rows.
#[derive(Debug, Clone)]
pub(crate) struct PcblibEntry {
    pub name: String,
    /// The rows of the footprint's Parameters stream (PATTERN, HEIGHT, …).
    pub parameters: Vec<(String, String)>,
}

/// Reads every device of one `.SchLib` with its editable content.
pub(crate) fn read_schlib_devices(path: &Path) -> Result<Vec<SchlibDeviceInfo>> {
    let records = read_schlib_records(path)?;
    let mut devices = Vec::with_capacity(records.len());
    for record in &records {
        let mut designator = String::new();
        let mut comment = String::new();
        let mut parameters = Vec::new();
        let mut footprint: Option<String> = None;
        let mut offset = 0usize;
        let data = &record.data;
        while offset < data.len() {
            let block = read_block(data, &mut offset, "SchLib component data")?;
            if block.flags != 0 {
                continue;
            }
            let pairs = parse_param_pairs(&schlib_cstring_text(block.payload));
            match param_value(&pairs, "RECORD").unwrap_or_default() {
                "34" => designator = param_value(&pairs, "TEXT").unwrap_or_default().to_string(),
                "41" => {
                    let name = param_value(&pairs, "NAME").unwrap_or_default().to_string();
                    let value = param_value(&pairs, "TEXT").unwrap_or_default().to_string();
                    if name.eq_ignore_ascii_case("Comment") {
                        comment = value;
                    } else {
                        parameters.push((name, value));
                    }
                }
                "45" => {
                    let model_type = param_value(&pairs, "MODELTYPE").unwrap_or_default();
                    if model_type.is_empty() || model_type.eq_ignore_ascii_case("PCBLIB") {
                        let name = param_value(&pairs, "MODELNAME").unwrap_or_default().trim();
                        if !name.is_empty() {
                            footprint = Some(name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        devices.push(SchlibDeviceInfo {
            name: record.name.clone(),
            description: record.description.clone(),
            designator,
            comment,
            parameters,
            footprint,
        });
    }
    Ok(devices)
}

/// Writes one device's edited content back into its `.SchLib`.
///
/// The device's drawing is untouched: only the text blocks carry the edit — the
/// header's description, the Designator and Comment records, and the parameter
/// records — and each edited block is re-serialized with its other parameters
/// kept as they were. No block is added or removed, so the record count the
/// library's weight refers to stays valid.
pub(crate) fn save_schlib_device(
    path: &Path,
    name: &str,
    designator: &str,
    comment: &str,
    description: &str,
    parameters: &[(String, String)],
) -> Result<()> {
    let mut records = read_schlib_records(path)?;
    let Some(record) = records
        .iter_mut()
        .find(|record| record.name.eq_ignore_ascii_case(name))
    else {
        return Err(AppError::Other(format!(
            "device {name} is not in {}",
            path.display()
        )));
    };

    // The parameter rows are read in block order (see read_schlib_devices), so
    // the edited rows line up with the parameter blocks in the same order: a
    // row can rename its parameter as well as change its value.
    let mut updated = Vec::with_capacity(record.data.len());
    let mut offset = 0usize;
    let data = std::mem::take(&mut record.data);
    let mut row_index = 0usize;
    while offset < data.len() {
        let block_start = offset;
        let block = read_block(&data, &mut offset, "SchLib component data")?;
        if block.flags == 0 {
            let pairs = parse_param_pairs(&schlib_cstring_text(block.payload));
            let mut new_pairs = pairs.clone();
            let mut changed = false;
            match param_value(&pairs, "RECORD").unwrap_or_default() {
                "1" => replace_param(
                    &mut new_pairs,
                    "COMPONENTDESCRIPTION",
                    description,
                    &mut changed,
                ),
                "34" => replace_param(&mut new_pairs, "TEXT", designator, &mut changed),
                "41" => {
                    let param_name = param_value(&pairs, "NAME").unwrap_or_default().to_string();
                    if param_name.eq_ignore_ascii_case("Comment") {
                        replace_param(&mut new_pairs, "TEXT", comment, &mut changed);
                    } else {
                        if let Some((edited_name, edited_value)) = parameters.get(row_index) {
                            let edited_name = edited_name.trim();
                            if !edited_name.is_empty() && edited_name != param_name {
                                replace_param(&mut new_pairs, "NAME", edited_name, &mut changed);
                            }
                            replace_param(&mut new_pairs, "TEXT", edited_value, &mut changed);
                        }
                        row_index += 1;
                    }
                }
                _ => {}
            }
            if changed {
                updated.extend_from_slice(&param_block_bytes(&new_pairs));
                continue;
            }
        }
        // Untouched: the block's original bytes travel as they were.
        updated.extend_from_slice(&data[block_start..offset]);
    }

    record.data = updated;
    record.description = description.to_string();
    // Keep the library in the format it was opened in: an old AD16 library
    // must not be silently rewritten in the MinorVersion 2 layout it cannot read.
    let version = super::version::detect_schlib(path)
        .map(|info| info.version)
        .unwrap_or(AdLibVersion::Modern);
    write_schlib_records_with_version(&records, path, version)
}

/// Removes one device from a `.SchLib`; the header is rebuilt around the rest.
pub(crate) fn delete_schlib_device(path: &Path, name: &str) -> Result<()> {
    let mut records = read_schlib_records(path)?;
    let before = records.len();
    records.retain(|record| !record.name.eq_ignore_ascii_case(name));
    if records.len() == before {
        return Err(AppError::Other(format!(
            "device {name} is not in {}",
            path.display()
        )));
    }
    if records.is_empty() {
        return Err(AppError::Other(
            "a SchLib cannot be emptied — delete the file instead".to_string(),
        ));
    }
    let version = super::version::detect_schlib(path)
        .map(|info| info.version)
        .unwrap_or(AdLibVersion::Modern);
    write_schlib_records_with_version(&records, path, version)
}

/// Reads every footprint of one `.PcbLib` with its parameter rows.
pub(crate) fn read_pcblib_entries(path: &Path) -> Result<Vec<PcblibEntry>> {
    let library = read_pcblib_records(path)?;
    let mut entries = Vec::with_capacity(library.components.len());
    for component in &library.components {
        let parameters =
            first_param_block_pairs(&component.parameters, "PcbLib parameters").unwrap_or_default();
        entries.push(PcblibEntry {
            name: component.name.clone(),
            parameters,
        });
    }
    Ok(entries)
}

/// Writes one footprint's edited parameter rows back into its `.PcbLib`.
pub(crate) fn save_pcblib_footprint_parameters(
    path: &Path,
    name: &str,
    pairs: &[(String, String)],
) -> Result<()> {
    let mut library = read_pcblib_records(path)?;
    let Some(component) = library
        .components
        .iter_mut()
        .find(|component| component.name.eq_ignore_ascii_case(name))
    else {
        return Err(AppError::Other(format!(
            "footprint {name} is not in {}",
            path.display()
        )));
    };
    component.parameters = param_block_bytes(pairs);
    write_pcblib_records(&library, path)
}

/// Removes one footprint from a `.PcbLib`. Its 3D models stay in the library:
/// a model entry carries a GUID, not the footprint's name, so which model
/// belonged to it cannot be read back without parsing the footprint data.
pub(crate) fn delete_pcblib_footprint(path: &Path, name: &str) -> Result<()> {
    let mut library = read_pcblib_records(path)?;
    let before = library.components.len();
    library
        .components
        .retain(|component| !component.name.eq_ignore_ascii_case(name));
    if library.components.len() == before {
        return Err(AppError::Other(format!(
            "footprint {name} is not in {}",
            path.display()
        )));
    }
    write_pcblib_records(&library, path)
}

/// Serialize one parameter block, the shape the library streams hold.
fn param_block_bytes(pairs: &[(String, String)]) -> Vec<u8> {
    let mut writer = SchWriter::default();
    let mut params = SchParams::default();
    for (key, value) in pairs {
        params.push(key.clone(), value.clone());
    }
    writer.write_cstring_param_block(&params);
    writer.into_inner()
}

/// Set one parameter's value in place, appending it when the block never had
/// it; `changed` reports whether the block's bytes differ.
fn replace_param(pairs: &mut Vec<(String, String)>, key: &str, value: &str, changed: &mut bool) {
    match pairs
        .iter()
        .position(|(existing, _)| existing.eq_ignore_ascii_case(key))
    {
        Some(index) => {
            if pairs[index].1 != value {
                pairs[index].1 = value.to_string();
                *changed = true;
            }
        }
        None => {
            pairs.push((key.to_string(), value.to_string()));
            *changed = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Reading Altium integrated libraries (.IntLib)
// ---------------------------------------------------------------------------

/// The contents of an Altium integrated library: the devices of its embedded
/// schematic library and the footprints of its embedded footprint library.
#[derive(Debug, Clone, Default)]
pub struct IntLibContents {
    pub devices: Vec<SchlibDeviceInfo>,
    pub footprints: Vec<PcblibEntry>,
}

const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Decompresses one embedded library stream. The stream carries a one-byte
/// marker before the zlib payload; both offsets are tried so a stream without
/// the marker still reads. The result must be a compound-file library.
fn decompress_embedded(data: &[u8]) -> Result<Vec<u8>> {
    for skip in [0usize, 1] {
        let mut decoder = ZlibDecoder::new(&data[skip..]);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_ok() && out.starts_with(&CFB_MAGIC) {
            return Ok(out);
        }
    }
    Err(AppError::Other(
        "the embedded library stream is not a zlib-compressed library".to_string(),
    ))
}

/// Reads an Altium integrated library (.IntLib). Its embedded schematic and
/// footprint libraries are zlib-compressed standard library files, so each is
/// decompressed to a scratch file and read with the ordinary library readers.
pub(crate) fn read_intlib(path: &Path) -> Result<IntLibContents> {
    let file =
        File::open(path).map_err(|e| crate::text_export::io_error("read library", path, e))?;
    let mut compound = CompoundFile::open(file)?;

    // The embedded libraries live under the SchLib/ and PCBLib/ storages.
    let mut schlib_paths = Vec::new();
    let mut pcblib_paths = Vec::new();
    for entry in compound.walk() {
        if !entry.is_stream() {
            continue;
        }
        let full = entry.path().to_path_buf();
        let parent = full
            .parent()
            .map(|parent| parent.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let name = full.to_string_lossy().to_lowercase();
        if parent == "/schlib" && name.ends_with(".schlib") {
            schlib_paths.push(full);
        } else if parent == "/pcblib" && name.ends_with(".pcblib") {
            pcblib_paths.push(full);
        }
    }
    schlib_paths.sort();
    pcblib_paths.sort();

    let mut contents = IntLibContents::default();
    for stream_path in &schlib_paths {
        let data = read_stream_bytes(&mut compound, &stream_path.to_string_lossy())?;
        let library = decompress_embedded(&data)?;
        let scratch = temp_path("intlib_schlib", "SchLib");
        fs::write(&scratch, &library)
            .map_err(|e| AppError::Other(format!("could not stage the embedded SchLib: {e}")))?;
        let devices = read_schlib_devices(&scratch)?;
        fs::remove_file(&scratch).ok();
        contents.devices.extend(devices);
    }
    for stream_path in &pcblib_paths {
        let data = read_stream_bytes(&mut compound, &stream_path.to_string_lossy())?;
        let library = decompress_embedded(&data)?;
        let scratch = temp_path("intlib_pcblib", "PcbLib");
        fs::write(&scratch, &library)
            .map_err(|e| AppError::Other(format!("could not stage the embedded PcbLib: {e}")))?;
        let file = File::open(&scratch)
            .map_err(|e| AppError::Other(format!("could not open the embedded PcbLib: {e}")))?;
        let mut embedded = CompoundFile::open(file)?;
        let footprints = read_embedded_footprints(&mut embedded)?;
        fs::remove_file(&scratch).ok();
        contents.footprints.extend(footprints);
    }

    if contents.devices.is_empty() && contents.footprints.is_empty() {
        return Err(AppError::Other(format!(
            "{} holds no readable embedded libraries",
            path.display()
        )));
    }
    Ok(contents)
}

/// Reads the footprints of an embedded PcbLib leniently. Altium's own embedded
/// footprint libraries do not carry every stream seex writes — no WideStrings,
/// no UniqueIdPrimitiveInformation — so only the names and the Parameters
/// streams are read; a footprint whose parameters cannot be resolved is still
/// listed, by name, rather than failing the whole library.
fn read_embedded_footprints(compound: &mut CompoundFile<File>) -> Result<Vec<PcblibEntry>> {
    let names = read_pcblib_component_names(compound)?;
    let derived_sections = collect_sections(names.iter().map(String::as_str));
    let explicit_sections = read_pcblib_section_keys(compound).unwrap_or_default();

    let mut entries = Vec::with_capacity(names.len());
    for (index, name) in names.into_iter().enumerate() {
        let parameters = resolve_section_key(
            compound,
            &name,
            explicit_sections.get(&name).map(String::as_str),
            &derived_sections[index],
            "Parameters",
        )
        .ok()
        .and_then(|section_key| {
            read_stream_bytes(compound, &format!("/{section_key}/Parameters")).ok()
        })
        .and_then(|data| first_param_block_pairs(&data, "PcbLib parameters").ok())
        .unwrap_or_default();
        entries.push(PcblibEntry { name, parameters });
    }
    Ok(entries)
}

/// Splits an embedded library stream into its leading marker byte (when it has
/// one) and the decompressed library bytes.
fn split_embedded(data: &[u8]) -> Result<(Option<u8>, Vec<u8>)> {
    let library = decompress_embedded(data)?;
    let mut marker = None;
    if data.len() > 1 {
        let mut decoder = ZlibDecoder::new(&data[1..]);
        let mut probe = Vec::new();
        if decoder.read_to_end(&mut probe).is_ok() && probe == library {
            marker = Some(data[0]);
        }
    }
    Ok((marker, library))
}

/// Recompresses library bytes into the form an embedded stream carries: the
/// original marker byte followed by zlib data.
fn compress_embedded(marker: Option<u8>, library: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(library)
        .map_err(|e| AppError::Other(format!("could not compress the embedded library: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| AppError::Other(format!("could not compress the embedded library: {e}")))?;
    let mut out = Vec::with_capacity(compressed.len() + 1);
    if let Some(marker) = marker {
        out.push(marker);
    }
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// Deletes a device from an `.IntLib`: its record is removed from whichever
/// embedded schematic library carries it, and that stream is compressed back
/// into the compound file. The library cross-reference tables are left as they
/// were.
pub(crate) fn delete_intlib_device(path: &Path, device_name: &str) -> Result<()> {
    let mut compound = cfb::open_rw(path)?;

    // The embedded schematic libraries, in a stable order.
    let mut schlib_paths: Vec<PathBuf> = Vec::new();
    for entry in compound.walk() {
        if !entry.is_stream() {
            continue;
        }
        let full = entry.path().to_path_buf();
        let parent = full
            .parent()
            .map(|parent| parent.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let name = full.to_string_lossy().to_lowercase();
        if parent == "/schlib" && name.ends_with(".schlib") {
            schlib_paths.push(full);
        }
    }
    schlib_paths.sort();

    for stream_path in schlib_paths {
        let data = read_stream_bytes(&mut compound, &stream_path.to_string_lossy())?;
        let (marker, library) = split_embedded(&data)?;
        let scratch = temp_path("intlib_del_schlib", "SchLib");
        fs::write(&scratch, &library)
            .map_err(|e| AppError::Other(format!("could not stage the embedded SchLib: {e}")))?;
        let devices = read_schlib_devices(&scratch)?;
        if !devices
            .iter()
            .any(|device| device.name.eq_ignore_ascii_case(device_name))
        {
            fs::remove_file(&scratch).ok();
            continue;
        }
        if let Err(error) = delete_schlib_device(&scratch, device_name) {
            fs::remove_file(&scratch).ok();
            return Err(error);
        }
        let new_library = fs::read(&scratch);
        fs::remove_file(&scratch).ok();
        let new_library = new_library?;
        let new_stream = compress_embedded(marker, &new_library)?;
        compound.remove_stream(&stream_path)?;
        {
            let mut created = compound.create_stream(&stream_path)?;
            created.write_all(&new_stream)?;
        }
        compound.flush()?;
        return Ok(());
    }

    Err(AppError::Other(format!(
        "device {device_name} is not in {}",
        path.display()
    )))
}

fn parse_schlib_record(name: String, data: Vec<u8>) -> Result<SchlibRecord> {
    let blocks = parse_block_stream(&data, "SchLib component data")?;
    let mut description = String::new();
    let mut header_part_count = 2usize;
    let mut identity = None;

    for block in &blocks {
        if block.flags != 0 {
            continue;
        }
        let pairs = parse_param_pairs(&schlib_cstring_text(block.payload));
        if param_value(&pairs, "RECORD").is_some_and(|value| value == "1") {
            if let Some(value) = param_value(&pairs, "COMPONENTDESCRIPTION") {
                description = value.to_string();
            }
            if let Some(value) =
                param_value(&pairs, "PARTCOUNT").and_then(|value| value.parse().ok())
            {
                header_part_count = value;
            }
        }
        if identity.is_none() {
            identity = extract_schlib_identity(&pairs);
        }
    }

    Ok(SchlibRecord {
        name,
        description,
        header_part_count,
        weight: blocks.len(),
        identity,
        data_version: AdLibVersion::Modern,
        data,
    })
}

fn read_schlib_section_keys(compound: &mut CompoundFile<File>) -> Result<HashMap<String, String>> {
    let data = match read_stream_bytes(compound, "/SectionKeys") {
        Ok(data) => data,
        Err(_) => return Ok(HashMap::new()),
    };
    let pairs = first_schlib_param_block_pairs(&data, "SchLib section keys")?;
    let count = parse_usize_param(&pairs, "KeyCount").unwrap_or(0);
    let mut sections = HashMap::with_capacity(count);
    for index in 0..count {
        let Some(name) = param_value(&pairs, &format!("LibRef{index}")) else {
            continue;
        };
        let Some(section_key) = param_value(&pairs, &format!("SectionKey{index}")) else {
            continue;
        };
        if !name.trim().is_empty() && !section_key.trim().is_empty() {
            sections.insert(name.to_string(), section_key.to_string());
        }
    }
    Ok(sections)
}

fn extract_schlib_identity(pairs: &[(String, String)]) -> Option<String> {
    let name = param_value(pairs, "NAME")?;
    let value = param_value(pairs, "TEXT")?;
    if !matches_param_name(name) {
        return None;
    }
    normalize_lcsc_id(value)
}

fn matches_param_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "seex_component_id" | "supplier part" | "supplier part number" | "lcsc id"
    )
}

fn read_pcblib_component_names(compound: &mut CompoundFile<File>) -> Result<Vec<String>> {
    let data = read_stream_bytes(compound, "/Library/Data")?;
    let mut offset = 0usize;
    let _ = read_block(&data, &mut offset, "PcbLib library data params")?;
    if offset + 4 > data.len() {
        return Err(AppError::InvalidResponse(
            "invalid PcbLib library data stream".to_string(),
        ));
    }
    let count = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
    offset += 4;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let block = read_block(&data, &mut offset, "PcbLib component name")?;
        names.push(parse_pascal_short_string(block.payload));
    }
    Ok(names)
}

fn read_pcblib_section_keys(compound: &mut CompoundFile<File>) -> Result<HashMap<String, String>> {
    let data = match read_stream_bytes(compound, "/SectionKeys") {
        Ok(data) => data,
        Err(_) => return Ok(HashMap::new()),
    };
    let mut offset = 0usize;
    if offset + 4 > data.len() {
        return Err(AppError::InvalidResponse(
            "invalid PcbLib section keys stream".to_string(),
        ));
    }
    let count = i32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()).max(0) as usize;
    offset += 4;
    let mut sections = HashMap::with_capacity(count);
    for _ in 0..count {
        let name_block = read_block(&data, &mut offset, "PcbLib section key name")?;
        let key_block = read_block(&data, &mut offset, "PcbLib section key value")?;
        let name = parse_pascal_short_string(name_block.payload);
        let section_key = parse_pascal_short_string(key_block.payload);
        if !name.trim().is_empty() && !section_key.trim().is_empty() {
            sections.insert(name, section_key);
        }
    }
    Ok(sections)
}

fn read_pcblib_model_entries(
    compound: &mut CompoundFile<File>,
    count: usize,
) -> Result<Vec<PcblibModelRecord>> {
    let data = read_stream_bytes(compound, "/Library/Models/Data")?;
    let mut offset = 0usize;
    let mut records = Vec::with_capacity(count);
    for index in 0..count {
        if offset + 4 > data.len() {
            return Err(AppError::InvalidResponse(
                "invalid PcbLib models data stream".to_string(),
            ));
        }
        let len = i32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        if len < 0 {
            return Err(AppError::InvalidResponse(
                "invalid negative PcbLib model record length".to_string(),
            ));
        }
        let len = len as usize;
        offset += 4;
        if offset + len > data.len() {
            return Err(AppError::InvalidResponse(
                "truncated PcbLib model record".to_string(),
            ));
        }
        let entry = data[offset..offset + len].to_vec();
        offset += len;
        // Copied straight out of the library: an appended library's models are as
        // bulky as a fresh one's, and they are only needed again when the merged file
        // is written (see `ModelData`).
        let mut stream = compound.open_stream(&format!("/Library/Models/{index}"))?;
        let stream = ModelData::from_reader(&mut stream)?;
        records.push(PcblibModelRecord { entry, stream });
    }
    Ok(records)
}

fn read_storage_header(compound: &mut CompoundFile<File>, path: &str, label: &str) -> Result<i32> {
    let data = read_stream_bytes(compound, path)?;
    if data.len() < 4 {
        return Err(AppError::InvalidResponse(format!("invalid {label} stream")));
    }
    Ok(i32::from_le_bytes(data[..4].try_into().unwrap()))
}

fn read_stream_bytes(compound: &mut CompoundFile<File>, path: &str) -> Result<Vec<u8>> {
    let mut stream = compound.open_stream(path)?;
    let mut data = Vec::new();
    use std::io::Read as _;
    stream.read_to_end(&mut data)?;
    Ok(data)
}

fn read_optional_stream_bytes(compound: &mut CompoundFile<File>, path: &str) -> Option<Vec<u8>> {
    read_stream_bytes(compound, path).ok()
}

fn resolve_section_key(
    compound: &mut CompoundFile<File>,
    name: &str,
    explicit: Option<&str>,
    derived: &str,
    required_stream: &str,
) -> Result<String> {
    let candidates = section_key_candidates(name, explicit, derived);
    for section_key in &candidates {
        if compound
            .open_stream(&format!("/{section_key}/{required_stream}"))
            .is_ok()
        {
            return Ok(section_key.clone());
        }
    }

    // A library written by an older build can key a section on a name none of the
    // candidates spell exactly — an older rule, a uniqueness suffix, or a name whose
    // bytes are in the system code page rather than Windows-1252 — so fall back to
    // the storage whose name matches a candidate once those differences are levelled
    // out. Without this, appending to such a library fails before it starts.
    let wanted: Vec<String> = candidates
        .iter()
        .map(|key| normalize_section_key(key))
        .collect();
    let mut stored: Vec<String> = Vec::new();
    if let Ok(entries) = compound.walk_storage("/") {
        for entry in entries {
            let entry_name = entry.name().to_string();
            if !entry_name.is_empty() && !stored.contains(&entry_name) {
                stored.push(entry_name);
            }
        }
    }
    for entry_name in stored {
        let normalized = normalize_section_key(&entry_name);
        let matches_candidate = wanted.iter().any(|key| {
            normalized == *key
                || normalized
                    .strip_prefix(key.as_str())
                    .is_some_and(|suffix| suffix.starts_with('_'))
        });
        if !matches_candidate {
            continue;
        }
        if compound
            .open_stream(&format!("/{entry_name}/{required_stream}"))
            .is_ok()
        {
            return Ok(entry_name);
        }
    }

    let tried = candidates
        .iter()
        .map(|section_key| format!("/{section_key}/{required_stream}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(AppError::Other(format!(
        "component {name:?} has no {required_stream} stream; tried {tried}"
    )))
}

/// Section keys differ in case and in which characters they keep, so compare them
/// with the case folded and the file-name characters levelled out.
fn normalize_section_key(key: &str) -> String {
    key.trim()
        .chars()
        .map(|character| {
            if character.is_ascii_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '_'
            } else {
                character
            }
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn first_param_block_pairs(data: &[u8], label: &str) -> Result<Vec<(String, String)>> {
    let mut offset = 0usize;
    let block = read_block(data, &mut offset, label)?;
    if block.flags != 0 {
        return Err(AppError::InvalidResponse(format!(
            "missing text block in {label}"
        )));
    }
    Ok(parse_param_pairs(&cstring_text(block.payload)))
}

fn first_schlib_param_block_pairs(data: &[u8], label: &str) -> Result<Vec<(String, String)>> {
    let mut offset = 0usize;
    let block = read_block(data, &mut offset, label)?;
    if block.flags != 0 {
        return Err(AppError::InvalidResponse(format!(
            "missing text block in {label}"
        )));
    }
    Ok(parse_param_pairs(&schlib_cstring_text(block.payload)))
}

fn parse_usize_param(pairs: &[(String, String)], key: &str) -> Option<usize> {
    param_value(pairs, key)?.trim().parse().ok()
}

fn param_value<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

fn parse_param_pairs(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut unicode = Vec::new();
    for segment in text.split('|').filter(|segment| !segment.is_empty()) {
        let Some((name, value)) = segment.split_once('=') else {
            continue;
        };
        if let Some(key) = name.strip_prefix("%UTF8%") {
            unicode.push((key.to_string(), decode_utf8_parameter_value(value)));
        } else {
            // Old Chinese Windows libraries store ANSI fallbacks in GBK;
            // decode them so the text is Chinese rather than mojibake. Lists
            // written by older seex builds still carry `&#NNNN;` entities in
            // their fallback text, so those are decoded as well.
            let decoded = crate::util::repair_misdecoded_gbk_text(value);
            pairs.push((
                name.to_string(),
                super::version::decode_numeric_entities(&decoded),
            ));
        }
    }
    // Altium may store the UTF-8 parameter before its lossy ANSI fallback.
    // param_value resolves the last occurrence, so Unicode must come last.
    pairs.extend(unicode);
    pairs
}

fn cstring_text(data: &[u8]) -> String {
    let len = data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(data.len());
    let (text, _, _) = WINDOWS_1252.decode(&data[..len]);
    text.into_owned()
}

fn schlib_cstring_text(data: &[u8]) -> String {
    let len = data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(data.len());
    let (text, _, _) = WINDOWS_1252.decode(&data[..len]);
    text.into_owned()
}

fn decode_utf8_parameter_value(text: &str) -> String {
    let (bytes, _, _) = WINDOWS_1252.encode(text);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, Clone, Copy)]
struct Block<'a> {
    flags: u8,
    payload: &'a [u8],
}

fn parse_block_stream<'a>(data: &'a [u8], label: &str) -> Result<Vec<Block<'a>>> {
    let mut offset = 0usize;
    let mut blocks = Vec::new();
    while offset < data.len() {
        blocks.push(read_block(data, &mut offset, label)?);
    }
    Ok(blocks)
}

fn read_block<'a>(data: &'a [u8], offset: &mut usize, label: &str) -> Result<Block<'a>> {
    if *offset + 4 > data.len() {
        return Err(AppError::InvalidResponse(format!(
            "truncated {label} block header"
        )));
    }
    let header = u32::from_le_bytes(data[*offset..*offset + 4].try_into().unwrap());
    *offset += 4;
    let flags = (header >> 24) as u8;
    let len = (header & 0x00FF_FFFF) as usize;
    if *offset + len > data.len() {
        return Err(AppError::InvalidResponse(format!(
            "truncated {label} block payload"
        )));
    }
    let payload = &data[*offset..*offset + len];
    *offset += len;
    Ok(Block { flags, payload })
}

fn parse_pascal_short_string(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let len = data[0] as usize;
    let end = (1 + len).min(data.len());
    decode_single_byte_text(&data[1..end])
}

fn decode_single_byte_text(data: &[u8]) -> String {
    data.iter().map(|byte| char::from(*byte)).collect()
}

fn temp_path(prefix: &str, extension: &str) -> PathBuf {
    // The clock alone is not enough for a scratch file: macOS resolves `SystemTime` to
    // microseconds, so two callers in the same microsecond got the same path and wrote
    // over each other's file (one read it while the other was still writing, which surfaced
    // as "malformed directory" and "no such file" in the custom-pad tests). The sequence
    // makes every call unique inside the process and the pid outside it.
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "{prefix}_{}_{timestamp}_{sequence}.{extension}",
        std::process::id()
    ))
}

fn collect_sections<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut used = HashSet::new();
    names
        .map(|name| unique_section_key(name, &mut used))
        .collect()
}

fn collect_section_key_pairs<'a>(
    names: impl Iterator<Item = &'a str>,
    sections: &[String],
) -> Vec<(String, String)> {
    names
        .zip(sections.iter())
        .filter_map(|(name, section_key)| {
            (section_key.as_str() != name).then(|| (name.to_string(), section_key.clone()))
        })
        .collect()
}

fn unique_section_key(name: &str, used: &mut HashSet<String>) -> String {
    let base = section_key_from_name(name);
    if used.insert(base.clone()) {
        return base;
    }

    let mut index = 2usize;
    loop {
        let suffix = format!("_{index}");
        let max_len = 31usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(max_len.max(1)).collect();
        let candidate = format!("{prefix}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        index += 1;
    }
}

fn section_key_from_name(name: &str) -> String {
    let mut key = String::new();
    for character in name.trim().chars() {
        if key.len() >= 31 {
            break;
        }
        if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.') {
            key.push(character);
        } else {
            key.push('_');
        }
    }
    if key.is_empty() { "_".to_string() } else { key }
}

fn legacy_section_key_from_name(name: &str) -> String {
    if name.is_empty() {
        return "_".to_string();
    }
    name.chars()
        .take(31)
        .map(|character| if character == '/' { '_' } else { character })
        .collect()
}

/// A section key derived the way the library turns a name into a file name: only the
/// characters a file name cannot hold are replaced, so spaces and non-ASCII letters
/// stay. Older exports keyed their sections this way (`AF 90?WJDG` is stored as
/// `AF 90_WJDG`), so reading an existing library has to try it.
fn file_section_key_from_name(name: &str) -> String {
    if name.is_empty() {
        return "_".to_string();
    }
    name.chars()
        .take(31)
        .map(|character| {
            if character.is_ascii_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '_'
            } else {
                character
            }
        })
        .collect()
}

fn section_key_candidates(name: &str, explicit: Option<&str>, derived: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(explicit) = explicit.filter(|value| !value.trim().is_empty()) {
        push_unique_section_key(&mut candidates, explicit.to_string());
    }
    push_unique_section_key(&mut candidates, derived.to_string());
    push_unique_section_key(&mut candidates, file_section_key_from_name(name));
    push_unique_section_key(&mut candidates, legacy_section_key_from_name(name));
    push_unique_section_key(&mut candidates, name.to_string());

    // A name from an older library is stored in the system code page, so it arrives as
    // mojibake (`IC座-40P` reads back as `IC×ù-40P`). The repaired spelling is only
    // ever used when it matches a section the library actually holds.
    let repaired = crate::util::repair_misdecoded_gbk_text(name);
    if repaired != name {
        push_unique_section_key(&mut candidates, file_section_key_from_name(&repaired));
        push_unique_section_key(&mut candidates, repaired);
    }
    candidates
}

fn push_unique_section_key(candidates: &mut Vec<String>, value: String) {
    if value.is_empty() || candidates.iter().any(|existing| existing == &value) {
        return;
    }
    candidates.push(value);
}

fn write_stream(compound: &mut CompoundFile<File>, path: &str, data: &[u8]) -> std::io::Result<()> {
    let mut stream = compound.create_stream(path)?;
    stream.write_all(data)
}

fn schlib_file_header_bytes(records: &[SchlibRecord]) -> Vec<u8> {
    schlib_file_header_bytes_for(records, AdLibVersion::Modern)
}

fn schlib_file_header_bytes_for(records: &[SchlibRecord], version: AdLibVersion) -> Vec<u8> {
    // Legacy headers are written in the ANSI code page of Chinese Windows
    // (GBK); modern headers keep the Windows-1252 fallback plus %UTF8%.
    let mut writer = SchWriter::for_version(version);
    let mut params = match version {
        AdLibVersion::Modern => SchParams::default(),
        AdLibVersion::Legacy => SchParams::without_utf8_companions(),
    };
    params.push("HEADER", super::version::SCHLIB_HEADER);
    params.push(
        "WEIGHT",
        records
            .iter()
            .map(|record| record.weight)
            .sum::<usize>()
            .to_string(),
    );
    params.push("MINORVERSION", version.minor_version().to_string());
    if version == AdLibVersion::Modern {
        // Real MinorVersion 2 libraries (AD 16 and later) carry this file-level
        // id; the MinorVersion 1 libraries (AD 8 - 15) do not.
        let seed = records
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>()
            .join("|");
        params.push("UNIQUEID", super::version::stable_file_id(&seed));
    }
    params.push("FONTIDCOUNT", "1");
    params.push("SIZE1", "10");
    params.push("FONTNAME1", "Times New Roman");
    params.push("USEMBCS", "T");
    params.push("ISBOC", "T");
    params.push("SHEETSTYLE", "9");
    // `SYSTEMFONT` only exists in newer headers; AD 8 - 17 files omit it.
    params.push("BORDERON", "T");
    params.push("SHEETNUMBERSPACESIZE", "4");
    params.push("AREACOLOR", "16317695");
    params.push("SNAPGRIDON", "T");
    params.push("SNAPGRIDSIZE", "10");
    params.push("VISIBLEGRIDON", "T");
    params.push("VISIBLEGRIDSIZE", "10");
    params.push("CUSTOMX", "2000");
    params.push("CUSTOMY", "2000");
    params.push("USECUSTOMSHEET", "T");
    params.push("REFERENCEZONESON", "T");
    params.push("DISPLAY_UNIT", "4");
    params.push("COMPCOUNT", records.len().to_string());
    for (index, record) in records.iter().enumerate() {
        params.push(format!("LIBREF{index}"), &record.name);
        params.push(format!("COMPDESCR{index}"), &record.description);
        params.push(
            format!("PARTCOUNT{index}"),
            record.header_part_count.to_string(),
        );
    }
    writer.write_cstring_param_block(&params);
    writer.write_i32(records.len() as i32);
    for record in records {
        writer.write_string_block(&record.name);
    }
    writer.into_inner()
}

fn schlib_section_keys_bytes(pairs: &[(String, String)], version: AdLibVersion) -> Vec<u8> {
    let mut writer = SchWriter::for_version(version);
    let mut params = match version {
        AdLibVersion::Modern => SchParams::default(),
        AdLibVersion::Legacy => SchParams::without_utf8_companions(),
    };
    params.push("KeyCount", pairs.len().to_string());
    for (index, (name, key)) in pairs.iter().enumerate() {
        params.push(format!("LibRef{index}"), name);
        params.push(format!("SectionKey{index}"), key);
    }
    writer.write_cstring_param_block(&params);
    writer.into_inner()
}

fn schlib_storage_bytes() -> Vec<u8> {
    let mut writer = SchWriter::default();
    let mut params = SchParams::default();
    params.push("HEADER", "Icon storage");
    writer.write_cstring_param_block(&params);
    writer.into_inner()
}

fn pcblib_file_header_bytes() -> Vec<u8> {
    let mut writer = PcbWriter::default();
    let version = "PCB 6.0 Binary Library File";
    writer.write_i32(version.len() as i32);
    writer.write_pascal_short_string(version);
    writer.into_inner()
}

fn pcblib_section_keys_bytes(pairs: &[(String, String)]) -> Vec<u8> {
    let mut writer = PcbWriter::default();
    writer.write_i32(pairs.len() as i32);
    for (name, key) in pairs {
        writer.write_pascal_string(name);
        writer.write_string_block(key);
    }
    writer.into_inner()
}

fn storage_header_bytes(record_count: i32) -> Vec<u8> {
    record_count.to_le_bytes().to_vec()
}

fn pcblib_library_data_bytes(library: &PcblibRecordLibrary, output_path: &Path) -> Vec<u8> {
    let mut writer = PcbWriter::default();
    writer.write_block(0, |inner| {
        inner.write_cstring(&pcblib_library_data_params(output_path))
    });
    writer.write_u32(library.components.len() as u32);
    for component in &library.components {
        writer.write_string_block(&component.name);
    }
    writer.into_inner()
}

fn pcblib_library_data_params(output_path: &Path) -> String {
    let mut filename = output_path
        .canonicalize()
        .unwrap_or_else(|_| output_path.to_path_buf())
        .to_string_lossy()
        .replace('/', "\\");
    if let Some(stripped) = filename.strip_prefix("\\\\?\\") {
        filename = stripped.to_string();
    }
    let (date_text, time_text) = current_library_date_time();
    PCBLIB_LIBRARY_DATA_TEMPLATE
        .replace("__FILE__", &filename)
        .replace("__DATE__", &date_text)
        .replace("__TIME__", &time_text)
}

fn current_library_date_time() -> (String, String) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = now.as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour24 = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    let (hour12, suffix) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        _ => (hour24 - 12, "PM"),
    };
    (
        format!("{month}/{day}/{year}"),
        format!("{hour12}:{minute:02}:{second:02} {suffix}"),
    )
}

fn civil_from_days(days_since_unix_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_unix_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

fn pcblib_models_data_bytes(models: &[PcblibModelRecord]) -> Vec<u8> {
    let mut writer = PcbWriter::default();
    for model in models {
        writer.write_i32(model.entry.len() as i32);
        writer.write_bytes(&model.entry);
    }
    writer.into_inner()
}

struct SchParams {
    pairs: Vec<(String, String)>,
    /// Write the `%UTF8%key=…` companion for values outside Windows-1252
    /// (AD 16+). Legacy targets only keep the ANSI/entity fallback.
    utf8_companions: bool,
}

impl Default for SchParams {
    fn default() -> Self {
        Self {
            pairs: Vec::new(),
            utf8_companions: true,
        }
    }
}

impl SchParams {
    /// Parameters for a legacy (MinorVersion 1) header: no `%UTF8%` companions.
    fn without_utf8_companions() -> Self {
        Self {
            pairs: Vec::new(),
            utf8_companions: false,
        }
    }

    fn push(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.pairs.push((key.into(), value.into()));
    }

    fn as_string(&self) -> String {
        let mut text = String::new();
        for (key, value) in &self.pairs {
            // Altium writes the %UTF8% companion before its ANSI fallback.
            if self.utf8_companions && requires_utf8_parameter(value) {
                text.push('|');
                text.push_str("%UTF8%");
                text.push_str(key);
                text.push('=');
                text.push_str(&encode_utf8_parameter_value(value));
            }
            text.push('|');
            text.push_str(key);
            text.push('=');
            text.push_str(value);
        }
        text
    }
}

#[derive(Debug, Default)]
struct SchWriter {
    data: Vec<u8>,
    /// MinorVersion 1 headers use the GBK code page; modern ones use
    /// Windows-1252 with `%UTF8%` companion parameters.
    gbk: bool,
}

impl SchWriter {
    fn for_version(version: AdLibVersion) -> Self {
        Self {
            data: Vec::new(),
            gbk: version == AdLibVersion::Legacy,
        }
    }

    fn into_inner(self) -> Vec<u8> {
        self.data
    }

    fn write_u8(&mut self, value: u8) {
        self.data.push(value);
    }

    fn write_i32(&mut self, value: i32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn write_pascal_short_string(&mut self, value: &str) {
        let bytes = self.encode_text(value);
        let len = bytes.len().min(255);
        self.write_u8(len as u8);
        self.data.extend_from_slice(&bytes[..len]);
    }

    fn write_cstring(&mut self, value: &str) {
        let bytes = self.encode_text(value);
        self.data.extend_from_slice(&bytes);
        self.write_u8(0);
    }

    fn encode_text(&self, value: &str) -> Vec<u8> {
        if self.gbk {
            super::version::encode_gbk_entities(value)
        } else {
            sch_encode_ansi_lossy(value)
        }
    }

    fn write_block(&mut self, flags: u8, serializer: impl FnOnce(&mut Self)) {
        let mut child = Self {
            data: Vec::new(),
            gbk: self.gbk,
        };
        serializer(&mut child);
        let child_data = child.into_inner();
        self.write_u32(((flags as u32) << 24) | child_data.len() as u32);
        self.data.extend_from_slice(&child_data);
    }

    fn write_string_block(&mut self, value: &str) {
        self.write_block(0, |writer| writer.write_pascal_short_string(value));
    }

    fn write_cstring_param_block(&mut self, params: &SchParams) {
        let text = params.as_string();
        self.write_block(0, |writer| writer.write_cstring(&text));
    }
}

fn sch_encode_ansi_lossy(text: &str) -> Vec<u8> {
    let sanitized = text.replace('\0', "?");
    let (bytes, _, _) = WINDOWS_1252.encode(&sanitized);
    bytes.into_owned()
}

#[derive(Debug, Default)]
struct PcbWriter {
    data: Vec<u8>,
}

impl PcbWriter {
    fn into_inner(self) -> Vec<u8> {
        self.data
    }

    fn write_u8(&mut self, value: u8) {
        self.data.push(value);
    }

    fn write_i32(&mut self, value: i32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn write_bytes(&mut self, value: &[u8]) {
        self.data.extend_from_slice(value);
    }

    fn write_block(&mut self, flags: u8, serializer: impl FnOnce(&mut Self)) {
        let mut child = Self::default();
        serializer(&mut child);
        let child_data = child.into_inner();
        self.write_u32(((flags as u32) << 24) | child_data.len() as u32);
        self.write_bytes(&child_data);
    }

    fn write_pascal_short_string(&mut self, value: &str) {
        let bytes = pcb_encode_ansi_lossy(value);
        let len = bytes.len().min(255);
        self.write_u8(len as u8);
        self.write_bytes(&bytes[..len]);
    }

    fn write_cstring(&mut self, value: &str) {
        self.write_bytes(&pcb_encode_ansi_lossy(value));
        self.write_u8(0);
    }

    fn write_string_block(&mut self, value: &str) {
        self.write_block(0, |writer| writer.write_pascal_short_string(value));
    }

    fn write_pascal_string(&mut self, value: &str) {
        self.write_block(0, |writer| {
            writer.write_pascal_short_string(value);
            writer.write_u8(0);
        });
    }
}

fn pcb_encode_ansi_lossy(text: &str) -> Vec<u8> {
    let sanitized = text.replace('\0', "?");
    let (bytes, _, _) = WINDOWS_1252.encode(&sanitized);
    bytes.into_owned()
}

fn requires_utf8_parameter(text: &str) -> bool {
    let (_, _, had_errors) = WINDOWS_1252.encode(text);
    had_errors
}

fn encode_utf8_parameter_value(text: &str) -> String {
    let bytes = text.as_bytes();
    let (value, _, _) = WINDOWS_1252.decode(bytes);
    value.into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn scratch_paths_stay_unique_without_a_nanosecond_clock() {
        // macOS resolves the clock to microseconds, so consecutive calls can report the
        // same timestamp. Sharing a scratch file made two parallel custom-pad tests clobber
        // each other, which failed the release build on macOS.
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1_000 {
            let path = temp_path("seex-scratch", "tmp");
            assert!(seen.insert(path), "each call gets its own scratch path");
        }
    }
    use super::{
        normalize_lcsc_id, pcblib_records_from_library, read_pcblib_records, read_schlib_records,
        schlib_file_header_bytes, schlib_record_from_component, schlib_storage_bytes,
        section_key_candidates, temp_path, write_pcblib_records, write_schlib_records,
        write_stream,
    };
    use crate::altium::footprint::build_pcblib_from_payload;
    use crate::altium::schlib::{
        SchlibMetadata, SchlibParameter, build_component_from_payload_with_metadata,
    };
    use serde_json::Value;
    use std::fs::{self, File};

    const STEP_FIXTURE: &[u8] =
        b"ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";

    #[test]
    fn normalizes_lcsc_ids_case_insensitively() {
        assert_eq!(normalize_lcsc_id(" c2040 ").as_deref(), Some("C2040"));
        assert!(normalize_lcsc_id("RP2040").is_none());
    }

    #[test]
    fn section_keys_cover_the_names_older_libraries_used() {
        // A library written by an older build keys this on the file-name rule.
        let candidates = section_key_candidates("AF 90?WJDG", None, "AF_90_WJDG");
        assert!(
            candidates.iter().any(|key| key == "AF 90_WJDG"),
            "the file-name spelling has to be tried: {candidates:?}"
        );
        // This one has no illegal characters, so the name itself is the key.
        let candidates = section_key_candidates("IC座-40P", None, "IC_-40P");
        assert!(
            candidates.iter().any(|key| key == "IC座-40P"),
            "a name without illegal characters is its own key: {candidates:?}"
        );
        // A name written in the system code page arrives as mojibake, and the repaired
        // spelling has to be among the keys that get tried.
        let candidates = section_key_candidates("IC×ù-40P", None, "IC__-40P");
        assert!(
            candidates.iter().any(|key| key == "IC座-40P"),
            "the repaired spelling has to be tried: {candidates:?}"
        );
    }

    #[test]
    fn schlib_records_round_trip_component_identity() {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let make_component = |name: &str, component_id: &str| {
            let metadata = SchlibMetadata {
                description: Some("Roundtrip component".to_string()),
                designator: Some("U?".to_string()),
                comment: Some(name.to_string()),
                parameters: vec![SchlibParameter {
                    name: "SEEX_COMPONENT_ID".to_string(),
                    value: component_id.to_string(),
                }],
                footprint_model_name: None,
                footprint_library_file: None,
            };
            build_component_from_payload_with_metadata(&payload, name, &metadata)
                .expect("build component")
        };

        let record_a = schlib_record_from_component(&make_component("COMP_A", "C2040"))
            .expect("capture SchLib record");
        let record_b = schlib_record_from_component(&make_component("COMP_B", "C42"))
            .expect("capture SchLib record");
        assert_eq!(record_a.identity.as_deref(), Some("C2040"));
        assert_eq!(record_b.identity.as_deref(), Some("C42"));

        let path = temp_path("export_merge_schlib_roundtrip", "SchLib");
        write_schlib_records(&[record_a, record_b], &path).expect("write merged SchLib");
        let records = read_schlib_records(&path).expect("read merged SchLib");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].name, "COMP_A");
        assert_eq!(records[0].identity.as_deref(), Some("C2040"));
        assert_eq!(records[1].name, "COMP_B");
        assert_eq!(records[1].identity.as_deref(), Some("C42"));
        fs::remove_file(path).ok();
    }

    #[test]
    fn schlib_records_round_trip_non_ascii_component_name() {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let non_ascii_name = "SMD7525-32\u{03A9}";
        let metadata = SchlibMetadata {
            description: Some("Non ASCII component".to_string()),
            designator: Some("BUZZER?".to_string()),
            comment: Some(non_ascii_name.to_string()),
            parameters: vec![SchlibParameter {
                name: "SEEX_COMPONENT_ID".to_string(),
                value: "C50387083".to_string(),
            }],
            footprint_model_name: None,
            footprint_library_file: None,
        };
        let ascii_metadata = SchlibMetadata {
            description: Some("ASCII component".to_string()),
            designator: Some("U?".to_string()),
            comment: Some("COMP_A".to_string()),
            parameters: vec![SchlibParameter {
                name: "SEEX_COMPONENT_ID".to_string(),
                value: "C2040".to_string(),
            }],
            footprint_model_name: None,
            footprint_library_file: None,
        };
        let ascii_component =
            build_component_from_payload_with_metadata(&payload, "COMP_A", &ascii_metadata)
                .expect("build ASCII component");
        let component =
            build_component_from_payload_with_metadata(&payload, non_ascii_name, &metadata)
                .expect("build component");

        let record = schlib_record_from_component(&component).expect("capture SchLib record");
        assert_eq!(record.name, non_ascii_name);
        assert_eq!(record.identity.as_deref(), Some("C50387083"));
        let ascii_record =
            schlib_record_from_component(&ascii_component).expect("capture ASCII SchLib record");

        let path = temp_path("export_merge_schlib_non_ascii", "SchLib");
        write_schlib_records(&[ascii_record, record], &path).expect("write merged SchLib");
        let records = read_schlib_records(&path).expect("read merged SchLib");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].name, "COMP_A");
        assert_eq!(records[0].identity.as_deref(), Some("C2040"));
        assert_eq!(records[1].name, non_ascii_name);
        assert_eq!(records[1].identity.as_deref(), Some("C50387083"));
        fs::remove_file(path).ok();
    }

    #[test]
    fn schlib_records_read_legacy_space_section_name_without_section_keys() {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let name = "0.5-8P CTSJ-H2.0 119";
        let metadata = SchlibMetadata {
            description: Some("Legacy space section".to_string()),
            designator: Some("J?".to_string()),
            comment: Some(name.to_string()),
            parameters: vec![SchlibParameter {
                name: "SEEX_COMPONENT_ID".to_string(),
                value: "C424242".to_string(),
            }],
            footprint_model_name: None,
            footprint_library_file: None,
        };
        let component = build_component_from_payload_with_metadata(&payload, name, &metadata)
            .expect("build component");
        let record = schlib_record_from_component(&component).expect("capture SchLib record");

        let path = temp_path("export_merge_schlib_legacy_space", "SchLib");
        let file = File::create(&path).expect("create legacy SchLib");
        let mut compound = cfb::CompoundFile::create(file).expect("create compound");
        write_stream(
            &mut compound,
            "/FileHeader",
            &schlib_file_header_bytes(std::slice::from_ref(&record)),
        )
        .expect("write header");
        compound
            .create_storage(&format!("/{name}/"))
            .expect("create legacy storage");
        write_stream(&mut compound, &format!("/{name}/Data"), &record.data).expect("write data");
        write_stream(&mut compound, "/Storage", &schlib_storage_bytes()).expect("write storage");
        compound.flush().expect("flush compound");
        drop(compound);

        let records = read_schlib_records(&path).expect("read legacy SchLib");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, name);
        assert_eq!(records[0].identity.as_deref(), Some("C424242"));
        fs::remove_file(path).ok();
    }

    #[test]
    fn pcblib_records_round_trip_component_streams() {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_footprint.json"))
                .expect("footprint fixture");
        let library =
            build_pcblib_from_payload(&payload, "ROUNDTRIP_FOOTPRINT", Some(STEP_FIXTURE))
                .expect("build footprint library");
        let records = pcblib_records_from_library(&library).expect("capture PcbLib records");
        assert_eq!(records.components.len(), 1);
        assert_eq!(records.models.len(), 1);

        let path = temp_path("export_merge_pcblib_roundtrip", "PcbLib");
        write_pcblib_records(&records, &path).expect("write merged PcbLib");
        let round_trip = read_pcblib_records(&path).expect("read merged PcbLib");
        assert_eq!(round_trip.components.len(), 1);
        assert_eq!(round_trip.components[0].name, "ROUNDTRIP_FOOTPRINT");
        assert_eq!(round_trip.models.len(), 1);
        fs::remove_file(path).ok();

        // Appending reads an existing library's models back and writes them out
        // again, so a model stream has to survive that round trip byte for byte.
        let again = build_pcblib_from_payload(&payload, "ROUNDTRIP_FOOTPRINT", Some(STEP_FIXTURE))
            .expect("build footprint library again");
        let again = pcblib_records_from_library(&again).expect("capture PcbLib records again");
        let expected = again.models[0].stream.read().expect("read captured model");
        let actual = round_trip.models[0]
            .stream
            .read()
            .expect("read round tripped model");
        assert!(!expected.is_empty());
        assert_eq!(actual, expected, "an appended model must keep its stream");
    }

    #[test]
    fn merged_pcblib_keeps_custom_pad_ownership_and_mask_information() {
        let payload: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/lceda_footprint_c29073231.json"
        ))
        .expect("footprint fixture");
        let library = build_pcblib_from_payload(&payload, "MASK_FOOTPRINT", None)
            .expect("build footprint library");
        assert!(
            !library.components[0]
                .extended_primitive_information
                .is_empty(),
            "irregular pads must produce mask entries"
        );

        let mut records = pcblib_records_from_library(&library).expect("capture PcbLib records");
        let other = build_pcblib_from_payload(&payload, "SECOND_CUSTOM_FOOTPRINT", None)
            .expect("build second footprint");
        records
            .components
            .extend(pcblib_records_from_library(&other).unwrap().components);
        let captured = records.components[0]
            .extended_primitive_information
            .clone()
            .expect("extended primitive information must be captured");

        let path = temp_path("export_merge_pcblib_mask", "PcbLib");
        write_pcblib_records(&records, &path).expect("write merged PcbLib");
        let round_trip = read_pcblib_records(&path).expect("read merged PcbLib");
        assert_eq!(round_trip.components.len(), 2);
        for (before, after) in records.components.iter().zip(&round_trip.components) {
            assert!(
                before
                    .data
                    .windows(b"|PADINDEX=".len())
                    .any(|bytes| bytes == b"|PADINDEX=")
            );
            assert_eq!(
                after.data, before.data,
                "pad ownership and contour records must survive merge without global reindexing"
            );
        }
        assert_eq!(
            round_trip.components[0]
                .extended_primitive_information
                .as_deref(),
            Some(captured.as_slice()),
            "merged libraries must keep the custom pad mask entries"
        );
        fs::remove_file(path).ok();
    }
}

fn model_bytes(model: &ModelData) -> Result<Vec<u8>> {
    match model {
        ModelData::Bytes(bytes) => Ok(bytes.clone()),
        ModelData::Scratch(path) => Ok(fs::read(path)?),
    }
}

// Refuse external extensions that the existing exporter cannot preserve. This
// includes schematic image storage and additional vendor-specific PCB streams.
fn audit_preserved_streams(source: &Path, roundtrip: &Path) -> Result<()> {
    let mut original = CompoundFile::open(File::open(source)?)?;
    let mut generated = CompoundFile::open(File::open(roundtrip)?)?;
    let paths: Vec<_> = original
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_owned())
        .collect();
    for path in paths {
        if path == Path::new("/SectionKeys") {
            continue;
        }
        let name = path.to_string_lossy();
        let a = read_stream_bytes(&mut original, &name)?;
        let b = read_stream_bytes(&mut generated, &name).ok();
        if b.as_deref() != Some(a.as_slice()) {
            return Err(AppError::Other(format!(
                "{}: stream {} cannot be preserved by this merger; no outputs were written",
                source.display(),
                name
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod editing_tests {
    use super::{
        PcblibComponentRecord, PcblibRecordLibrary, delete_pcblib_footprint, delete_schlib_device,
        param_block_bytes, read_pcblib_entries, read_schlib_devices, read_schlib_records,
        save_pcblib_footprint_parameters, save_schlib_device, schlib_record_from_component,
        temp_path, write_pcblib_records, write_schlib_records,
    };
    use crate::altium::schlib::{
        SchlibMetadata, SchlibParameter, build_component_from_payload_with_metadata,
    };
    use serde_json::Value;
    use std::fs;

    fn fixture_component(name: &str) -> super::SchlibRecord {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let metadata = SchlibMetadata {
            description: Some("Original".to_string()),
            designator: Some("U?".to_string()),
            comment: Some(name.to_string()),
            parameters: vec![SchlibParameter {
                name: "SEEX_COMPONENT_ID".to_string(),
                value: "C2040".to_string(),
            }],
            footprint_model_name: None,
            footprint_library_file: None,
        };
        let component = build_component_from_payload_with_metadata(&payload, name, &metadata)
            .expect("build component");
        schlib_record_from_component(&component).expect("capture record")
    }

    #[test]
    fn schlib_device_editing_writes_back_and_keeps_the_drawing() {
        let path = temp_path("edit_schlib_device", "SchLib");
        write_schlib_records(&[fixture_component("COMP_A")], &path).expect("write SchLib");

        let devices = read_schlib_devices(&path).expect("read devices");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name, "COMP_A");
        assert_eq!(devices[0].designator, "U?");
        assert_eq!(devices[0].comment, "COMP_A");
        assert_eq!(devices[0].description, "Original");
        assert!(devices[0].parameters.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("SEEX_COMPONENT_ID") && value == "C2040"
        }));

        let before = read_schlib_records(&path).expect("read before");
        save_schlib_device(
            &path,
            "COMP_A",
            "R?",
            "Edited comment",
            "Edited description",
            &[("SEEX_COMPONENT_ID".to_string(), "C9999".to_string())],
        )
        .expect("save device");

        let after_devices = read_schlib_devices(&path).expect("read after");
        assert_eq!(after_devices[0].designator, "R?");
        assert_eq!(after_devices[0].comment, "Edited comment");
        assert_eq!(after_devices[0].description, "Edited description");
        assert_eq!(
            after_devices[0]
                .parameters
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("SEEX_COMPONENT_ID"))
                .map(|(_, value)| value.as_str()),
            Some("C9999")
        );

        // The drawing survived: the block count the weight refers to is
        // unchanged — only the edited text blocks' bytes differ.
        let after = read_schlib_records(&path).expect("read after");
        assert_eq!(after[0].weight, before[0].weight);
        fs::remove_file(path).ok();
    }

    #[test]
    fn schlib_device_editing_can_rename_a_parameter() {
        let path = temp_path("edit_schlib_rename", "SchLib");
        write_schlib_records(&[fixture_component("COMP_A")], &path).expect("write SchLib");

        let devices = read_schlib_devices(&path).expect("read devices");
        assert_eq!(devices[0].parameters.len(), 1);
        assert_eq!(devices[0].parameters[0].0, "SEEX_COMPONENT_ID");

        // Rename the parameter as well as change its value.
        let rows = vec![("Supplier_Part".to_string(), "C9999".to_string())];
        save_schlib_device(&path, "COMP_A", "U?", "COMP_A", "Original", &rows)
            .expect("save device");

        let after = read_schlib_devices(&path).expect("read after");
        assert_eq!(after[0].parameters.len(), 1);
        assert_eq!(after[0].parameters[0].0, "Supplier_Part");
        assert_eq!(after[0].parameters[0].1, "C9999");
        // The rest of the device still reads as before.
        assert_eq!(after[0].designator, "U?");
        assert_eq!(after[0].comment, "COMP_A");
        assert_eq!(after[0].description, "Original");
        fs::remove_file(path).ok();
    }

    #[test]
    fn schlib_device_deletion_keeps_the_rest_of_the_library() {
        let path = temp_path("edit_schlib_delete", "SchLib");
        write_schlib_records(
            &[fixture_component("COMP_A"), fixture_component("COMP_B")],
            &path,
        )
        .expect("write SchLib");

        let devices = read_schlib_devices(&path).expect("read devices");
        assert_eq!(devices.len(), 2);
        delete_schlib_device(&path, "COMP_A").expect("delete device");

        let after = read_schlib_devices(&path).expect("read after");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "COMP_B");

        assert!(delete_schlib_device(&path, "Missing").is_err());
        fs::remove_file(path).ok();
    }

    #[test]
    fn pcblib_footprint_parameters_round_trip_and_deletion() {
        let mut library = PcblibRecordLibrary::default();
        library.components.push(PcblibComponentRecord {
            name: "Foot_C1".to_string(),
            primitive_count: 0,
            parameters: param_block_bytes(&[
                ("PATTERN".to_string(), "Foot_C1".to_string()),
                ("HEIGHT".to_string(), "0".to_string()),
            ]),
            wide_strings: Vec::new(),
            data: Vec::new(),
            extended_primitive_information_header: None,
            extended_primitive_information: None,
            unique_id_primitive_information: Vec::new(),
        });
        let path = temp_path("edit_pcblib_footprint", "PcbLib");
        write_pcblib_records(&library, &path).expect("write PcbLib");

        let entries = read_pcblib_entries(&path).expect("read entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Foot_C1");
        assert_eq!(entries[0].parameters.len(), 2);

        let edited = vec![
            ("PATTERN".to_string(), "Foot_C1".to_string()),
            ("HEIGHT".to_string(), "1.5".to_string()),
            ("DESCRIPTION".to_string(), "edited".to_string()),
        ];
        save_pcblib_footprint_parameters(&path, "Foot_C1", &edited).expect("save parameters");
        let after = read_pcblib_entries(&path).expect("read after");
        assert_eq!(after[0].parameters, edited);

        delete_pcblib_footprint(&path, "Foot_C1").expect("delete footprint");
        let gone = read_pcblib_entries(&path).expect("read after delete");
        assert!(gone.is_empty());

        assert!(delete_pcblib_footprint(&path, "Missing").is_err());
        fs::remove_file(path).ok();
    }
}

#[cfg(test)]
mod intlib_tests {
    use super::{read_intlib, schlib_record_from_component, temp_path, write_schlib_records};
    use crate::altium::pcblib::{PcbComponent, PcbLibrary, write_pcblib};
    use crate::altium::schlib::{
        SchlibMetadata, SchlibParameter, build_component_from_payload_with_metadata,
    };
    use serde_json::Value;
    use std::fs;
    use std::io::Write;
    use std::path::Path;

    /// Wraps library bytes the way an `.IntLib` embeds them: a one-byte marker
    /// followed by the zlib-compressed library.
    fn embed(library: &[u8]) -> Vec<u8> {
        let mut compressed = Vec::new();
        {
            let mut encoder =
                flate2::write::ZlibEncoder::new(&mut compressed, flate2::Compression::default());
            encoder.write_all(library).unwrap();
            encoder.finish().unwrap();
        }
        let mut out = vec![0x02];
        out.extend(compressed);
        out
    }

    /// Writes an `.IntLib` whose SchLib/ and PCBLib/ storages hold the given
    /// libraries, embedded the way Altium embeds them.
    fn write_test_intlib(path: &Path, schlib: &[u8], pcblib: &[u8]) {
        let file = fs::File::create(path).expect("create IntLib file");
        let mut compound = cfb::CompoundFile::create(file).expect("create IntLib");
        compound
            .create_storage("/SchLib/")
            .expect("create SchLib storage");
        let mut stream = compound
            .create_stream("/SchLib/0.schlib")
            .expect("create 0.schlib stream");
        stream.write_all(&embed(schlib)).expect("write schlib");
        compound
            .create_storage("/PCBLib/")
            .expect("create PCBLib storage");
        let mut stream = compound
            .create_stream("/PCBLib/0.pcblib")
            .expect("create 0.pcblib stream");
        stream.write_all(&embed(pcblib)).expect("write pcblib");
        compound.flush().expect("flush IntLib");
    }

    #[test]
    fn intlib_round_trip_reads_the_embedded_libraries() {
        // The embedded schematic library, written by seex's own writer.
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let metadata = SchlibMetadata {
            description: Some("Roundtrip component".to_string()),
            designator: Some("U?".to_string()),
            comment: Some("COMP_A".to_string()),
            parameters: vec![SchlibParameter {
                name: "SEEX_COMPONENT_ID".to_string(),
                value: "C2040".to_string(),
            }],
            footprint_model_name: None,
            footprint_library_file: None,
        };
        let component = build_component_from_payload_with_metadata(&payload, "COMP_A", &metadata)
            .expect("build component");
        let record = schlib_record_from_component(&component).expect("capture record");
        let schlib_path = temp_path("intlib_test_schlib", "SchLib");
        write_schlib_records(&[record], &schlib_path).expect("write SchLib");

        // The embedded footprint library, written by seex's own writer.
        let mut library = PcbLibrary::default();
        library.components.push(PcbComponent {
            name: "Foot_C1".to_string(),
            description: String::new(),
            height_raw: 0,
            pads: Vec::new(),
            arcs: Vec::new(),
            tracks: Vec::new(),
            regions: Vec::new(),
            bodies: Vec::new(),
            extended_primitive_information: Vec::new(),
        });
        let pcblib_path = temp_path("intlib_test_pcblib", "PcbLib");
        write_pcblib(&library, &pcblib_path).expect("write PcbLib");

        // Assemble the integrated library and read it back.
        let intlib_path = temp_path("intlib_test", "IntLib");
        write_test_intlib(
            &intlib_path,
            &fs::read(&schlib_path).unwrap(),
            &fs::read(&pcblib_path).unwrap(),
        );

        let contents = read_intlib(&intlib_path).expect("read IntLib");
        assert_eq!(contents.devices.len(), 1);
        assert_eq!(contents.devices[0].name, "COMP_A");
        assert_eq!(contents.devices[0].designator, "U?");
        assert_eq!(contents.footprints.len(), 1);
        assert_eq!(contents.footprints[0].name, "Foot_C1");

        fs::remove_file(&schlib_path).ok();
        fs::remove_file(&pcblib_path).ok();
        fs::remove_file(&intlib_path).ok();
    }

    #[test]
    fn intlib_device_deletion_removes_the_record_from_the_embedded_schlib() {
        let payload: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json"))
                .expect("symbol fixture");
        let make = |name: &str| {
            let metadata = SchlibMetadata {
                description: Some("Del component".to_string()),
                designator: Some("U?".to_string()),
                comment: Some(name.to_string()),
                parameters: Vec::new(),
                footprint_model_name: None,
                footprint_library_file: None,
            };
            let component = build_component_from_payload_with_metadata(&payload, name, &metadata)
                .expect("build component");
            schlib_record_from_component(&component).expect("capture record")
        };
        let schlib_path = temp_path("intlib_del_test_schlib", "SchLib");
        write_schlib_records(&[make("COMP_A"), make("COMP_B")], &schlib_path)
            .expect("write SchLib");
        let pcblib_path = temp_path("intlib_del_test_pcblib", "PcbLib");
        let mut library = PcbLibrary::default();
        library.components.push(PcbComponent {
            name: "Foot_C1".to_string(),
            description: String::new(),
            height_raw: 0,
            pads: Vec::new(),
            arcs: Vec::new(),
            tracks: Vec::new(),
            regions: Vec::new(),
            bodies: Vec::new(),
            extended_primitive_information: Vec::new(),
        });
        write_pcblib(&library, &pcblib_path).expect("write PcbLib");

        let intlib_path = temp_path("intlib_del_test", "IntLib");
        write_test_intlib(
            &intlib_path,
            &fs::read(&schlib_path).unwrap(),
            &fs::read(&pcblib_path).unwrap(),
        );

        let before = read_intlib(&intlib_path).expect("read IntLib");
        assert_eq!(before.devices.len(), 2);

        super::delete_intlib_device(&intlib_path, "COMP_A").expect("delete device");

        let after = read_intlib(&intlib_path).expect("read after");
        assert_eq!(after.devices.len(), 1);
        assert_eq!(after.devices[0].name, "COMP_B");
        // The footprint library is untouched.
        assert_eq!(after.footprints.len(), 1);
        assert_eq!(after.footprints[0].name, "Foot_C1");

        assert!(super::delete_intlib_device(&intlib_path, "Missing").is_err());

        fs::remove_file(&schlib_path).ok();
        fs::remove_file(&pcblib_path).ok();
        fs::remove_file(&intlib_path).ok();
    }
}

#[cfg(test)]
mod offline_merge_tests {
    use super::*;
    use crate::altium::schlib::{SchlibMetadata, build_component_from_payload_with_metadata};

    #[test]
    fn unicode_parameters_take_precedence_over_ansi_in_either_order() {
        let utf8 = encode_utf8_parameter_value("-25℃~+85℃ ±20% 1.1Ω 中文");
        for text in [
            format!("|%UTF8%ComponentDescription={utf8}|ComponentDescription=broken legacy"),
            format!("|ComponentDescription=broken legacy|%UTF8%ComponentDescription={utf8}"),
        ] {
            let pairs = parse_param_pairs(&text);
            assert_eq!(
                param_value(&pairs, "COMPONENTDESCRIPTION"),
                Some("-25℃~+85℃ ±20% 1.1Ω 中文")
            );
        }
        assert_eq!(
            param_value(
                &parse_param_pairs("|Description=café ? original"),
                "description"
            ),
            Some("café ? original")
        );
    }
    #[test]
    fn directory_merge_rejects_conflicts_and_preserves_sources() {
        let root = temp_path("seex-offline-test", "dir");
        fs::create_dir(&root).unwrap();
        let payload =
            serde_json::from_str(include_str!("../../tests/fixtures/easyeda_symbol.json")).unwrap();
        let component = build_component_from_payload_with_metadata(
            &payload,
            "Handmade",
            &SchlibMetadata::default(),
        )
        .unwrap();
        let record = schlib_record_from_component(&component).unwrap();
        write_schlib_records(&[record.clone()], &root.join("a.SchLib")).unwrap();
        write_schlib_records(&[record.clone()], &root.join("b.SchLib")).unwrap();
        let result = merge_library_directory(&root, &root.join("Merged"), false).unwrap();
        assert_eq!(result.schlib_components, 1);
        let extra = root.join("vendor.SchLib");
        fs::copy(root.join("a.SchLib"), &extra).unwrap();
        {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&extra)
                .unwrap();
            let mut compound = CompoundFile::open(file).unwrap();
            compound
                .create_stream("/VendorData")
                .unwrap()
                .write_all(b"custom content")
                .unwrap();
            compound.flush().unwrap();
        }
        let error =
            merge_library_directory(&root, &root.join("RejectedVendor"), false).unwrap_err();
        assert!(error.to_string().contains("cannot be preserved"), "{error}");
        assert!(!root.join("RejectedVendor.SchLib").exists());
        fs::remove_file(extra).unwrap();

        let different = build_component_from_payload_with_metadata(
            &payload,
            "Handmade",
            &SchlibMetadata {
                description: Some("Different handmade part".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let conflict = schlib_record_from_component(&different).unwrap();
        write_schlib_records(&[conflict], &root.join("b.SchLib")).unwrap();
        assert!(merge_library_directory(&root, &root.join("Conflict"), false).is_err());
        assert!(!root.join("Conflict.SchLib").exists());
        assert!(root.join("a.SchLib").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
