//! Batch export of LCSC components to final Cadence library files.
//!
//! Default output (nothing else is left behind):
//!
//! ```text
//! <output>/<Library>_cadence/<Library>.olb      OrCAD Capture library (all parts)
//! <output>/<Library>_cadence/footprints/        Allegro *.dra, *.psm and *.pad
//! <output>/<Library>_cadence/3d/                STEP models named after footprints
//! ```
//!
//! Every location can be changed with [`CadencePaths`]: point the symbol library at an
//! existing `.olb` (your own parts in it are kept), and the footprints, padstacks and
//! 3D models at the folders your Allegro `psmpath` / `padpath` / `steppath` use.
//! `{category}` in the symbol library path and `{model_category}` in the 3D path sort
//! parts into category libraries (`LIB_{category}.olb` -> `LIB_IC_Power.olb`) and
//! KiCad-style model folders (`Package_TO_SOT_SMD`); see [`crate::cadence::classify`].
//! A symbol library with numbered category libraries next to it (`01_Resistors.olb`
//! ... `13_Mechanical_Misc.olb`, the way the 3D library is sorted) needs no
//! placeholder: each part goes into the library of its kind.
//! Each footprint gets its STEP model mapped, so Allegro's 3D view shows it.
//!
//! Symbol XML, SKILL scripts, Tcl scripts, logs, journals and Cadence backups are
//! produced in a temporary work folder that is always deleted. New parts are merged
//! into an existing library; parts already in it are skipped unless `force` is set,
//! in which case they are replaced. A merge is only written back after checking that
//! every part the library had before is still in it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::cadence::allegro::{
    StepModel, build_allegro_footprint_with, pad_centre_mm, pad_extent_mm, pad_positions_mm,
};
use crate::cadence::allegro::{allegro_identifier, footprint_pin_numbers};
use crate::cadence::allegro::{footprint_name_for, package_footprint_name};
use crate::cadence::capture::{
    PinLabels, SymbolStyle, build_capture_part_for, capture_identifier, render_library_xml,
};
use crate::cadence::classify::{
    CATEGORIES, LIBRARY_GROUPS, MODEL_CATEGORIES, PartClass, PartFacts, assign_ic_pin_types,
    classify, passive_value,
};
use crate::cadence::ipc7351;
use crate::cadence::library_models::{LibraryModels, first_pin, kicad_rotation};
use crate::cadence::step_place::StepTransform;
use crate::cadence::step_place::{
    allegro_transform, bounds_of, model_centre_mm, model_points, step_bounds,
};
use crate::cadence::symbol_layout::{ipc2612_layout, is_box_symbol};
use crate::cadence::tools::{CadenceTools, collect_footprint_files, package_footprints};
use crate::custom_params::CustomSchParams;
use crate::easyeda::ComponentData;
use crate::easyeda::EasyedaApi;
use crate::easyeda::step_logo::plain_model;
use crate::error::{AppError, Result};
use crate::kicad::workflow::{apply_requested_metadata, validate_lcsc_id};
use crate::kicad::{KiFootprint, KiSymbol, build_ki_footprint, build_ki_symbol};
use crate::lcsc::LcscClient;
use crate::monitor::ExportProgressCallback;

/// Parallel Allegro processes; each one starts a full Allegro session.
const MAX_ALLEGRO_JOBS: usize = 4;

#[derive(Debug, Clone, Default)]
pub struct CadenceExportOptions {
    pub symbol: bool,
    pub footprint: bool,
    pub model_3d: bool,
    pub full: bool,
    pub force: bool,
    /// Keep the LCEDA / EasyEDA logo that EasyEDA puts on its 3D models.
    pub keep_model_logo: bool,
    /// Write the symbols into a new Capture library instead of merging them into
    /// the chosen one: the chosen file when it does not exist yet, otherwise a new
    /// file next to it named `<name>_<date>_<time>.olb`.
    pub new_library: bool,
}

impl CadenceExportOptions {
    pub fn targets_symbol(&self) -> bool {
        self.symbol || self.full
    }

    pub fn targets_footprint(&self) -> bool {
        self.footprint || self.full
    }

    pub fn targets_model_3d(&self) -> bool {
        self.model_3d || self.full
    }
}

#[derive(Clone)]
pub struct CadenceBatchOptions {
    pub ids: Vec<String>,
    pub output: PathBuf,
    pub library_name: String,
    pub export: CadenceExportOptions,
    pub english_metadata: bool,
    pub parallel: usize,
    pub continue_on_error: bool,
    pub progress: Option<ExportProgressCallback>,
    /// Cadence SPB folder (e.g. `D:\Cadence\SPB_25.1`); auto-detected when `None`.
    pub cadence_root: Option<PathBuf>,
    /// Allegro `-product` name; read from pcbenv/allegro.ini when `None`.
    pub allegro_product: Option<String>,
    /// Custom output locations; empty entries use the default layout.
    pub paths: CadencePaths,
    /// User-set schematic library parameters applied before the export runs.
    pub custom: CustomSchParams,
}

/// User-chosen output locations. Each entry is optional; a relative path is taken
/// relative to the export directory and `{lib}` is replaced by the library name.
/// The symbol library may use `{category}` and the 3D folder `{model_category}`.
#[derive(Debug, Clone, Default)]
pub struct CadencePaths {
    /// Capture library: an `.olb` file (new or existing) or a folder for `<lib>.olb`.
    pub olb: Option<String>,
    /// Folder for `.dra` / `.psm` footprints.
    pub footprints: Option<String>,
    /// Folder for `.pad` padstacks; defaults to the footprint folder.
    pub padstacks: Option<String>,
    /// Folder for `.step` models.
    pub models: Option<String>,
}

impl CadencePaths {
    fn entries(&self) -> [Option<&str>; 4] {
        fn value(v: &Option<String>) -> Option<&str> {
            v.as_deref()
                .map(|v| v.trim().trim_matches('"').trim())
                .filter(|v| !v.is_empty())
        }
        [
            value(&self.olb),
            value(&self.footprints),
            value(&self.padstacks),
            value(&self.models),
        ]
    }

    /// Whether the library name decides any location: an empty field (default
    /// `<lib>_cadence` layout), a `{lib}` placeholder, or a symbol-library folder
    /// (which gets `<lib>.olb`).
    pub fn uses_library_name(&self) -> bool {
        let [olb, footprints, padstacks, models] = self.entries();
        let (Some(olb), Some(footprints), Some(models)) = (olb, footprints, models) else {
            return true;
        };
        !olb.to_ascii_lowercase().ends_with(".olb")
            || [Some(olb), Some(footprints), padstacks, Some(models)]
                .into_iter()
                .flatten()
                .any(|v| v.contains("{lib}"))
    }

    /// Whether the export directory decides any location: an empty field, or a
    /// relative path (taken relative to it).
    pub fn uses_export_dir(&self) -> bool {
        let [olb, footprints, padstacks, models] = self.entries();
        let (Some(olb), Some(footprints), Some(models)) = (olb, footprints, models) else {
            return true;
        };
        [Some(olb), Some(footprints), padstacks, Some(models)]
            .into_iter()
            .flatten()
            .any(|v| !is_absolute_path(v))
    }
}

/// Absolute on Windows or elsewhere: `E:\…`, `E:/…`, `\\server\…` or `/…`.
fn is_absolute_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || value.starts_with("\\\\") || value.starts_with('/') || Path::new(value).is_absolute()
}

#[derive(Debug, Clone, Default)]
pub struct CadenceBatchSummary {
    pub total: usize,
    pub skipped: usize,
    pub success: usize,
    pub failed: usize,
    pub failed_ids: Vec<String>,
    pub failure_details: Vec<String>,
    pub generated_files: Vec<PathBuf>,
    pub output: PathBuf,
    pub notes: Vec<String>,
    pub parts_added: usize,
    pub footprints_built: usize,
    /// Parts linked to a footprint built for another part or already in the library.
    pub footprints_linked: usize,
    pub models_written: usize,
    /// Parts linked to a model already in the 3D library (e.g. KiCad's).
    pub models_from_library: usize,
    pub models_skipped: usize,
    pub models_missing: usize,
    pub cadence_root: PathBuf,
    pub layout: Option<CadenceLayout>,
    /// One line per exported part: where its symbol and 3D model went.
    pub placements: Vec<String>,
}

/// Resolved locations of one export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CadenceLayout {
    /// Library name (sanitized for Capture).
    pub name: String,
    pub olb: PathBuf,
    pub footprint_dir: PathBuf,
    pub padstack_dir: PathBuf,
    pub model_dir: PathBuf,
    /// Send each part to the numbered category library of its kind when the symbol
    /// library has such libraries next to it. Off for a fresh library.
    pub sort_symbols: bool,
}

impl CadenceLayout {
    pub fn resolve(output: &Path, library_name: &str, paths: &CadencePaths) -> Self {
        let name = capture_identifier(library_name);
        let root = output.join(format!("{name}_cadence"));
        let custom = |value: &Option<String>| -> Option<PathBuf> {
            let value = value.as_deref()?.trim().trim_matches('"').trim();
            if value.is_empty() {
                return None;
            }
            let path = PathBuf::from(value.replace("{lib}", &name));
            // Judged the same on every system, so a library kept on a Windows
            // drive resolves alike wherever the layout is worked out.
            Some(if is_absolute_path(&path.to_string_lossy()) {
                path
            } else {
                output.join(path)
            })
        };
        let olb = match custom(&paths.olb) {
            Some(path) if has_extension(&path, "olb") => path,
            Some(dir) => dir.join(format!("{name}.olb")),
            None => root.join(format!("{name}.olb")),
        };
        let footprint_dir = custom(&paths.footprints).unwrap_or_else(|| root.join("footprints"));
        let padstack_dir = custom(&paths.padstacks).unwrap_or_else(|| footprint_dir.clone());
        let model_dir = custom(&paths.models).unwrap_or_else(|| root.join("3d"));
        Self {
            name,
            olb,
            footprint_dir,
            padstack_dir,
            model_dir,
            sort_symbols: true,
        }
    }

    /// True when the symbol library path sorts parts by `{category}`.
    pub fn routes_symbols(&self) -> bool {
        self.olb.to_string_lossy().contains("{category}")
    }

    /// True when the 3D path sorts models by `{model_category}`.
    pub fn routes_models(&self) -> bool {
        self.model_dir
            .to_string_lossy()
            .contains("{model_category}")
    }

    /// Numbered category libraries next to the symbol library (`01_Resistors.olb`
    /// ...) that parts are sorted into, or none. A library that is itself one of
    /// them (`07_ICs.olb` picked on purpose) gets every part.
    fn category_libraries(&self) -> Vec<(String, PathBuf)> {
        if !self.sort_symbols || self.routes_symbols() || numbered_name(&self.olb).is_some() {
            return Vec::new();
        }
        self.olb
            .parent()
            .map(numbered_libraries)
            .unwrap_or_default()
    }

    /// True when parts are sorted into numbered category libraries.
    pub fn sorts_symbols(&self) -> bool {
        !self.category_libraries().is_empty()
    }

    /// Capture library for a part.
    pub fn olb_for(&self, class: &PartClass) -> PathBuf {
        let libraries = self.category_libraries();
        if libraries.is_empty() {
            return fill(&self.olb, "{category}", class.category);
        }
        if let Some(olb) = pick_numbered(&libraries, class.group) {
            return olb.clone();
        }
        // No library of this kind yet: a new one named like the 3D library's
        // folder for it (03_Inductors_Transformers.olb).
        let dir = self.olb.parent().unwrap_or(Path::new(""));
        let folders = numbered_folders(&self.model_root());
        if let Some(name) = pick_numbered(&folders, class.group)
            .and_then(|folder| folder.file_name())
            .map(|name| name.to_string_lossy().to_string())
        {
            return dir.join(format!("{name}.olb"));
        }
        pick_numbered(&libraries, "mechanical")
            .cloned()
            .unwrap_or_else(|| self.olb.clone())
    }

    /// STEP folder for a part. A 3D library sorted into numbered category
    /// folders (`01_Resistors` ... `13_Mechanical_Misc`) gets the part's model in
    /// the folder of its kind.
    pub fn model_dir_for(&self, class: &PartClass) -> PathBuf {
        if !self.routes_models() {
            if let Some(dir) = sorted_folder(&self.model_dir, class.model_category) {
                return dir;
            }
        }
        fill(&self.model_dir, "{model_category}", class.model_category)
    }

    /// Every library a part could go to.
    fn candidate_olbs(&self) -> Vec<PathBuf> {
        let libraries = self.category_libraries();
        if !libraries.is_empty() {
            // The library itself too: parts already in it are not added again.
            let mut olbs = vec![self.olb.clone()];
            olbs.extend(libraries.into_iter().map(|(_, olb)| olb));
            return olbs;
        }
        if self.routes_symbols() {
            CATEGORIES
                .iter()
                .map(|c| fill(&self.olb, "{category}", c))
                .collect()
        } else {
            vec![self.olb.clone()]
        }
    }

    /// Every STEP folder a model could go to.
    /// Folder holding the 3D library: the parent of the `{model_category}` folders,
    /// or the 3D folder itself.
    pub(crate) fn model_root(&self) -> PathBuf {
        if self.routes_models() {
            let template = self.model_dir.to_string_lossy().to_string();
            let cut = template.find("{model_category}").unwrap_or(template.len());
            PathBuf::from(template[..cut].trim_end_matches(['/', '\\']))
        } else {
            self.model_dir.clone()
        }
    }

    #[cfg(test)]
    pub(crate) fn model_root_for_tests(&self) -> PathBuf {
        self.model_root()
    }

    fn candidate_model_dirs(&self) -> Vec<PathBuf> {
        let sorted = numbered_folders(&self.model_dir);
        if !self.routes_models() && !sorted.is_empty() {
            let mut dirs = vec![self.model_dir.clone()];
            dirs.extend(sorted.into_iter().map(|(_, dir)| dir));
            return dirs;
        }
        if self.routes_models() {
            MODEL_CATEGORIES
                .iter()
                .map(|c| fill(&self.model_dir, "{model_category}", c))
                .collect()
        } else {
            vec![self.model_dir.clone()]
        }
    }

    /// Folder that hosts the temporary work folder: next to the outputs.
    fn work_parent(&self, export: &CadenceExportOptions, output: &Path) -> PathBuf {
        if export.targets_footprint() {
            self.footprint_dir.clone()
        } else if export.targets_symbol() && !self.routes_symbols() {
            self.olb
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| output.to_path_buf())
        } else if export.targets_model_3d() && !self.routes_models() {
            self.model_dir.clone()
        } else {
            output.to_path_buf()
        }
    }
}

/// A Capture library that does not exist yet: `olb` itself when it is new,
/// otherwise `<name>_<stamp>.olb` (then `_2`, `_3` ...) next to it. A path that
/// sorts parts by `{category}` always gets the stamp, since each category file is
/// only known per part.
pub(crate) fn fresh_library(olb: &Path, stamp: &str) -> PathBuf {
    let routed = olb.to_string_lossy().contains("{category}");
    if !routed && !olb.exists() {
        return olb.to_path_buf();
    }
    let parent = olb.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = olb
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "library".to_string());
    let mut candidate = parent.join(format!("{stem}_{stamp}.olb"));
    let mut n = 2;
    while !routed && candidate.exists() {
        candidate = parent.join(format!("{stem}_{stamp}_{n}.olb"));
        n += 1;
    }
    candidate
}

/// The numbered category folders (`07_ICs`) of a 3D library: (lower-case name
/// without the number, folder).
fn numbered_folders(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut folders: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            let (number, rest) = name.split_once('_')?;
            (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
                .then(|| (rest.to_ascii_lowercase(), p.clone()))
        })
        .collect();
    folders.sort();
    folders
}

/// Numbered `.olb` files in `dir` (`07_ICs.olb` -> ("ics", path)).
fn numbered_libraries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut libraries: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && has_extension(p, "olb"))
        .filter_map(|p| Some((numbered_name(&p)?, p)))
        .collect();
    libraries.sort();
    libraries
}

/// `07_ICs.olb` / `07_ICs` -> `ics`; `None` without a number in front.
fn numbered_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let (number, rest) = stem.split_once('_')?;
    (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty())
        .then(|| rest.to_ascii_lowercase())
}

/// Words a numbered library or folder name uses for a part group
/// ([`LIBRARY_GROUPS`]), best first.
fn group_words(group: &str) -> &'static [&'static [&'static str]] {
    debug_assert!(LIBRARY_GROUPS.contains(&group), "{group}");
    match group {
        "resistor" => &[&["resistor"]],
        "capacitor" => &[&["capacitor"]],
        "inductor" => &[&["inductor", "transformer", "magnetic"]],
        "diode" => &[&["diode"], &["discrete"]],
        "led" => &[
            &["led", "opto", "optoelectronic", "optoelectronics"],
            &["display"],
        ],
        "transistor" => &[&["transistor", "mosfet", "discrete"]],
        "ic" => &[&["ic"]],
        "crystal" => &[&["crystal", "oscillator", "frequency"]],
        "connector" => &[&["connector"]],
        "switch" => &[&["switch", "relay", "button", "key"]],
        "power" => &[&["fuse", "battery", "power"]],
        "audio" => &[
            &[
                "audio",
                "sound",
                "acoustic",
                "buzzer",
                "speaker",
                "microphone",
            ],
            &["sensor"],
        ],
        _ => &[&["mechanical", "misc", "other"]],
    }
}

/// The numbered library or folder for a part group; `names` as made by
/// [`numbered_libraries`] / [`numbered_folders`]. Plural names match
/// (`switches`, `batteries`).
fn pick_numbered<'a>(names: &'a [(String, PathBuf)], group: &str) -> Option<&'a PathBuf> {
    let fits = |word: &str, wanted: &str| {
        word == wanted
            || word.strip_suffix('s') == Some(wanted)
            || word.strip_suffix("es") == Some(wanted)
            || wanted
                .strip_suffix('y')
                .is_some_and(|stem| word == format!("{stem}ies"))
    };
    group_words(group).iter().find_map(|wanted| {
        names.iter().find_map(|(name, path)| {
            name.split(['_', '-', ' '])
                .any(|word| wanted.iter().any(|w| fits(word, w)))
                .then_some(path)
        })
    })
}

/// The category folder of a sorted 3D library for a STEP category
/// ([`MODEL_CATEGORIES`]), or `None` when the library is not sorted that way.
pub(crate) fn sorted_folder(root: &Path, model_category: &str) -> Option<PathBuf> {
    let folders = numbered_folders(root);
    if folders.is_empty() {
        return None;
    }
    let category = model_category.to_ascii_lowercase();
    let wanted: &[&str] = if category.starts_with("resistor") {
        &["resistor"]
    } else if category.starts_with("capacitor") {
        &["capacitor"]
    } else if category.starts_with("inductor") || category.starts_with("transformer") {
        &["inductor", "transformer"]
    } else if category.starts_with("diode") {
        &["diode"]
    } else if category.starts_with("led") || category.starts_with("opto") {
        &["led", "opto"]
    } else if category.starts_with("package_to_sot") {
        &["transistor", "discrete"]
    } else if category.starts_with("package") {
        &["ic"]
    } else if category.starts_with("crystal") || category.starts_with("oscillator") {
        &["crystal", "oscillator"]
    } else if category.starts_with("connector") {
        &["connector"]
    } else if category.starts_with("button") || category.starts_with("relay") {
        &["switch", "relay"]
    } else {
        &["mechanical", "misc"]
    };
    let words = |name: &str| -> Vec<String> { name.split('_').map(str::to_string).collect() };
    folders
        .iter()
        .find(|(name, _)| {
            words(name)
                .iter()
                .any(|w| wanted.contains(&w.trim_end_matches('s')))
        })
        .or_else(|| {
            folders
                .iter()
                .find(|(name, _)| name.contains("misc") || name.contains("other"))
        })
        .map(|(_, dir)| dir.clone())
}

fn fill(path: &Path, placeholder: &str, value: &str) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace(placeholder, value))
}

/// File name of a Capture library, used as its name inside the XML.
fn olb_file_name(olb: &Path) -> String {
    olb.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "library.olb".to_string())
}

fn has_extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Temporary folder for every intermediate file; removed on drop, success or not.
pub(crate) struct WorkDir(PathBuf);

impl WorkDir {
    pub(crate) fn create(parent: &Path) -> Result<Self> {
        Self::create_named(parent, "work")
    }

    /// `<parent>/.seex_<tag>_<pid>`, so two jobs in one folder never share it.
    pub(crate) fn create_named(parent: &Path, tag: &str) -> Result<Self> {
        fs::create_dir_all(parent)?;
        let path = parent.join(format!(".seex_{tag}_{}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path)?;
        }
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelOutcome {
    Written,
    Skipped,
    Missing,
    /// Another part of this export provides the model for the shared package.
    Shared,
    /// The 3D library already has this package (e.g. KiCad's model); linked.
    Library,
}

/// Everything generated for one component before the Cadence tools run.
struct GeneratedComponent {
    lcsc_id: String,
    /// Capture library this part goes to.
    olb: PathBuf,
    placement: String,
    part_xml: Option<String>,
    /// Package symbol name (shared by every part with the same package).
    footprint_name: String,
    /// SKILL script when this part builds the footprint; `None` when it links to
    /// one that exists or that another part of the export builds.
    footprint: Option<(String, String)>,
    footprint_linked: bool,
    notes: Vec<String>,
    model: Option<ModelOutcome>,
}

/// Symbol libraries read earlier in this run of seex: path -> (modified, size,
/// Capture Library XML). A library whose file has not changed since is not read
/// again, which saves a Cadence start on every export after the first.
static LIBRARY_CACHE: LazyLock<Mutex<HashMap<PathBuf, (SystemTime, u64, String)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Modification time and size of a file, the cache's test for "unchanged".
fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn cached_library(olb: &Path) -> Option<String> {
    let stamp = file_stamp(olb)?;
    let cache = LIBRARY_CACHE.lock().ok()?;
    let (modified, size, xml) = cache.get(olb)?;
    ((*modified, *size) == stamp).then(|| xml.clone())
}

fn remember_library(olb: &Path, xml: &str) {
    if let (Some((modified, size)), Ok(mut cache)) = (file_stamp(olb), LIBRARY_CACHE.lock()) {
        cache.insert(olb.to_path_buf(), (modified, size, xml.to_string()));
    }
}

/// What already exists in the output library.
#[derive(Default)]
struct Existing {
    /// LCSC id -> the part's PCB Footprint.
    parts: HashMap<String, String>,
    /// Package symbols (`.psm` stems, lower case).
    footprints: HashSet<String>,
    /// STEP models (stems, lower case) in any 3D folder of the layout.
    models: HashSet<String>,
    /// Each symbol library as Capture Library XML, as read for `parts`; the merge
    /// starts from it and does not read the library again.
    libraries: HashMap<PathBuf, String>,
}

pub async fn export_cadence_batch(options: CadenceBatchOptions) -> Result<CadenceBatchSummary> {
    validate_options(&options)?;
    // Fail before downloading anything if Cadence is not available.
    let tools = Arc::new(CadenceTools::locate(
        options.cadence_root.as_deref(),
        options.allegro_product.as_deref(),
    )?);

    // Cadence runs inside the work folder, so every path handed to it must be absolute.
    let output = std::path::absolute(&options.output)?;
    let mut library = CadenceLayout::resolve(&output, &options.library_name, &options.paths);
    let export = Arc::new(options.export.clone());
    let mut new_library_note = None;
    if export.targets_symbol() && export.new_library {
        let fresh = fresh_library(
            &library.olb,
            &chrono::Local::now().format("%Y%m%d_%H%M").to_string(),
        );
        if fresh != library.olb {
            new_library_note = Some(format!("New symbol library: {}", fresh.display()));
        }
        library.olb = fresh;
        // A new library is one file, not a set of category libraries.
        library.sort_symbols = false;
    }
    if export.targets_symbol() {
        for olb in library.candidate_olbs() {
            ensure_not_open_in_capture(&olb)?;
        }
    }
    let work_parent = library.work_parent(&export, &output);
    let work = WorkDir::create(&work_parent)?;

    // Models already in the 3D library (e.g. the KiCad library) are linked, not
    // downloaded again.
    let library_models = Arc::new(if export.targets_model_3d() || export.targets_footprint() {
        LibraryModels::scan(&library.model_root())
    } else {
        LibraryModels::default()
    });

    let mut existing = if export.force {
        Existing::default()
    } else {
        let mut existing = existing_contents(&tools, &library, work.path(), &export).await?;
        // A package the 3D library already covers counts as having its model.
        let covered: Vec<String> = existing
            .parts
            .values()
            .filter(|footprint| library_models.find(footprint).is_some())
            .cloned()
            .collect();
        existing.models.extend(covered);
        existing
    };

    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0usize;
    for id in &options.ids {
        let key = normalize_id(id);
        if !seen.insert(key.clone()) {
            continue;
        }
        if is_complete(&existing, &key, &export) {
            skipped += 1;
        } else {
            ids.push(id.clone());
        }
    }

    let mut summary = CadenceBatchSummary {
        total: ids.len() + skipped,
        skipped,
        output: work_parent.clone(),
        cadence_root: tools.root.clone(),
        layout: Some(library.clone()),
        notes: new_library_note.into_iter().collect(),
        ..CadenceBatchSummary::default()
    };
    report(&options, &summary, "Preparing Cadence export");

    // 1. Fetch and convert every component (symbols / footprint scripts / 3D models).
    let api = Arc::new(EasyedaApi::new());
    let lcsc_client = options.english_metadata.then(LcscClient::new).map(Arc::new);
    // The LCSC catalogue category sorts parts into libraries and decides pin types.
    let catalog = Arc::new(LcscClient::new());
    let layout = Arc::new(library.clone());
    // First part of the export to use a package builds its footprint and 3D model;
    // the others link to them.
    let claims: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let parallel = options.parallel.max(1).min(ids.len().max(1));
    let semaphore = Arc::new(Semaphore::new(parallel));
    let mut join_set = JoinSet::new();
    let custom = options.custom.clone();
    for id in ids {
        let api = api.clone();
        let lcsc_client = lcsc_client.clone();
        let catalog = catalog.clone();
        let export = export.clone();
        let layout = layout.clone();
        let claims = claims.clone();
        let library_models = library_models.clone();
        let semaphore = semaphore.clone();
        let custom = custom.clone();
        join_set.spawn(async move {
            let _permit = semaphore
                .acquire_owned()
                .await
                .expect("Cadence batch semaphore should remain open");
            let result = generate_component(
                &api,
                lcsc_client.as_deref(),
                &catalog,
                &export,
                &layout,
                &claims,
                &library_models,
                &id,
                &custom,
            )
            .await;
            (id, result)
        });
    }

    let mut generated = Vec::new();
    let mut first_error = None;
    let mut fetched = 0usize;
    while let Some(joined) = join_set.join_next().await {
        fetched += 1;
        match joined {
            Ok((_, Ok(component))) => generated.push(component),
            Ok((id, Err(err))) => record_failure(&mut summary, &mut first_error, &id, err),
            Err(err) => record_failure(
                &mut summary,
                &mut first_error,
                "?",
                AppError::Other(format!("Cadence task join failed: {err}")),
            ),
        }
        report(
            &options,
            &summary,
            &format!("Converted {fetched}/{}", summary.total - summary.skipped),
        );
    }
    generated.sort_by(|a, b| a.lcsc_id.cmp(&b.lcsc_id));

    // 2. Allegro: one hidden Allegro session per footprint.
    let mut failed_ids: HashSet<String> = HashSet::new();
    let footprint_jobs: Vec<(String, String, String)> = generated
        .iter()
        .filter_map(|c| {
            c.footprint
                .as_ref()
                .map(|(name, script)| (c.lcsc_id.clone(), name.clone(), script.clone()))
        })
        .collect();
    if !footprint_jobs.is_empty() {
        report(&options, &summary, "Building Allegro footprints");
        let total = footprint_jobs.len();
        let allegro_slots = Arc::new(Semaphore::new(options.parallel.clamp(1, MAX_ALLEGRO_JOBS)));
        let mut jobs = JoinSet::new();
        for (id, name, script) in footprint_jobs {
            let tools = tools.clone();
            let work = work.path().to_path_buf();
            let out_dir = library.footprint_dir.clone();
            let pad_dir = library.padstack_dir.clone();
            let slots = allegro_slots.clone();
            jobs.spawn(async move {
                let _permit = slots
                    .acquire_owned()
                    .await
                    .expect("Allegro semaphore should remain open");
                let job_name = name.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let (built, notes) = tools.build_footprint(&name, &script, &work)?;
                    collect_footprint_files(&built, &name, &out_dir, &pad_dir)?;
                    Ok(notes)
                })
                .await
                .unwrap_or_else(|err| Err(AppError::Other(format!("Allegro task failed: {err}"))));
                (id, job_name, result)
            });
        }
        let mut done = 0usize;
        let mut failed_footprints: HashSet<String> = HashSet::new();
        while let Some(joined) = jobs.join_next().await {
            done += 1;
            if let Ok((id, name, result)) = joined {
                match result {
                    Ok(notes) => {
                        summary.footprints_built += 1;
                        summary.notes.extend(
                            notes
                                .iter()
                                .map(|note| format!("{id}: footprint {name}: {note}")),
                        );
                    }
                    Err(err) => {
                        failed_ids.insert(id.clone());
                        failed_footprints.insert(name);
                        record_failure(&mut summary, &mut first_error, &id, err);
                    }
                }
            }
            report(
                &options,
                &summary,
                &format!("Allegro footprints {done}/{total}"),
            );
        }
        // Parts linked to a footprint that failed have nothing to link to.
        for component in &generated {
            if component.footprint.is_none()
                && failed_footprints.contains(&component.footprint_name)
                && failed_ids.insert(component.lcsc_id.clone())
            {
                record_failure(
                    &mut summary,
                    &mut first_error,
                    &component.lcsc_id,
                    AppError::Other(format!(
                        "shared footprint {} could not be built",
                        component.footprint_name
                    )),
                );
            }
        }
    }

    // 3. Capture: merge the new symbols into their libraries, one conversion each.
    let mut by_library: BTreeMap<PathBuf, Vec<&GeneratedComponent>> = BTreeMap::new();
    for component in generated
        .iter()
        .filter(|c| c.part_xml.is_some() && !failed_ids.contains(&c.lcsc_id))
    {
        by_library
            .entry(component.olb.clone())
            .or_default()
            .push(component);
    }
    for (index, (olb, parts)) in by_library.into_iter().enumerate() {
        report(
            &options,
            &summary,
            &format!("Building Capture library {}", olb_file_name(&olb)),
        );
        let lib_work = work.path().join(format!("olb{index}"));
        fs::create_dir_all(&lib_work)?;
        let fragments: Vec<String> = parts.iter().filter_map(|c| c.part_xml.clone()).collect();
        let xml = lib_work.join("parts.xml");
        fs::write(&xml, render_library_xml(&olb_file_name(&olb), &fragments))?;
        let tools = tools.clone();
        let target = olb.clone();
        // Read at the start of this export; nothing has written to it since.
        let library_xml = existing.libraries.remove(&olb);
        let converted = tokio::task::spawn_blocking(move || {
            tools.xml_to_olb_from(&xml, &target, &lib_work, library_xml)
        })
        .await
        .unwrap_or_else(|err| Err(AppError::Other(format!("Capture task failed: {err}"))));
        match converted {
            Ok(merged) => {
                // The library as it is now: the next export need not read it.
                remember_library(&olb, &merged);
                summary.parts_added += parts.len();
                if !summary.generated_files.contains(&olb) {
                    summary.generated_files.push(olb.clone());
                }
            }
            Err(err) => {
                for component in &parts {
                    failed_ids.insert(component.lcsc_id.clone());
                    summary.failed_ids.push(component.lcsc_id.clone());
                    summary.failed += 1;
                }
                summary.failure_details.push(err.to_string());
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    for component in &generated {
        if failed_ids.contains(&component.lcsc_id) {
            continue;
        }
        summary.success += 1;
        match component.model {
            Some(ModelOutcome::Written) => summary.models_written += 1,
            Some(ModelOutcome::Skipped) => summary.models_skipped += 1,
            Some(ModelOutcome::Missing) => summary.models_missing += 1,
            Some(ModelOutcome::Shared) => summary.models_skipped += 1,
            Some(ModelOutcome::Library) => summary.models_from_library += 1,
            None => {}
        }
        if component.footprint_linked {
            summary.footprints_linked += 1;
        }
        summary.placements.push(component.placement.clone());
        summary.notes.extend(
            component
                .notes
                .iter()
                .map(|note| format!("{}: {note}", component.lcsc_id)),
        );
    }
    report(&options, &summary, "Cadence export finished");

    drop(work);
    let mut outputs = std::mem::take(&mut summary.generated_files);
    outputs.extend(final_outputs(&library));
    outputs.dedup();
    summary.generated_files = outputs;

    if summary.failed > 0 && !options.continue_on_error {
        return Err(first_error.unwrap_or_else(|| AppError::Other("Cadence export failed".into())));
    }
    if summary.success == 0 && summary.skipped == 0 {
        return Err(first_error.unwrap_or_else(|| {
            AppError::Other("no Cadence components exported successfully".to_string())
        }));
    }
    Ok(summary)
}

async fn existing_contents(
    tools: &Arc<CadenceTools>,
    library: &CadenceLayout,
    work: &Path,
    export: &CadenceExportOptions,
) -> Result<Existing> {
    let mut existing = Existing::default();
    if export.targets_symbol() {
        // Libraries unchanged since seex last read them come from the cache; the
        // rest are read in one Cadence session.
        let olbs: Vec<PathBuf> = library
            .candidate_olbs()
            .into_iter()
            .filter(|olb| olb.exists())
            .collect();
        let mut known: Vec<(PathBuf, String)> = Vec::new();
        let mut unread: Vec<PathBuf> = Vec::new();
        for olb in olbs {
            match cached_library(&olb) {
                Some(xml) => known.push((olb, xml)),
                None => unread.push(olb),
            }
        }
        if !unread.is_empty() {
            // Stamped before reading: a file changed meanwhile is read again next time.
            let stamps: Vec<Option<(SystemTime, u64)>> =
                unread.iter().map(|olb| file_stamp(olb)).collect();
            let listed = {
                let tools = tools.clone();
                let work = work.to_path_buf();
                let unread = unread.clone();
                tokio::task::spawn_blocking(move || tools.libraries_xml(&unread, &work, "existing"))
                    .await
                    .unwrap_or_else(|err| {
                        Err(AppError::Other(format!("Capture task failed: {err}")))
                    })?
            };
            for ((olb, xml), stamp) in unread.into_iter().zip(listed).zip(stamps) {
                if let (Some((modified, size)), Ok(mut cache)) = (stamp, LIBRARY_CACHE.lock()) {
                    cache.insert(olb.clone(), (modified, size, xml.clone()));
                }
                known.push((olb, xml));
            }
        }
        for (olb, xml) in known {
            for (name, footprint) in package_footprints(&xml) {
                if let Some((_, id)) = name.rsplit_once('_') {
                    existing
                        .parts
                        .insert(normalize_id(id), footprint.to_ascii_lowercase());
                }
            }
            existing.libraries.insert(olb, xml);
        }
    }
    existing.footprints = file_stems(&library.footprint_dir, "psm");
    for dir in library.candidate_model_dirs() {
        existing.models.extend(file_stems(&dir, "step"));
    }
    Ok(existing)
}

/// Lower-case stems of the `.<ext>` files in `dir`.
fn file_stems(dir: &Path, ext: &str) -> HashSet<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return HashSet::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        })
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_ascii_lowercase()))
        .collect()
}

/// The part is in the library with its footprint and 3D model; nothing to do.
fn is_complete(existing: &Existing, id: &str, export: &CadenceExportOptions) -> bool {
    let Some(footprint) = existing.parts.get(id) else {
        // Without the symbol the footprint name is only known after fetching.
        return false;
    };
    (!export.targets_footprint() || existing.footprints.contains(footprint))
        && (!export.targets_model_3d() || existing.models.contains(footprint))
}

/// Everything the export derives from EasyEDA for one part before any file is
/// written. The export and the preview both start here, so the preview shows what
/// the export writes.
pub(crate) struct PreparedPart {
    pub lcsc_id: String,
    pub component: ComponentData,
    /// EasyEDA title without the LCSC number.
    pub title: String,
    /// Capture part name.
    pub part_name: String,
    /// Package symbol name (shared by every part with the same package).
    pub footprint_name: String,
    pub class: PartClass,
    pub symbol: Result<KiSymbol>,
    pub labels: PinLabels,
    /// Drawn as its own symbol, or as the library's standard one (resistors).
    pub style: SymbolStyle,
    /// Capture library this part goes to.
    pub olb: PathBuf,
    /// The footprint the export writes: the IPC-7351B land pattern, or EasyEDA's.
    pub ki_footprint: Result<KiFootprint>,
    /// EasyEDA's own footprint, which its 3D model placement refers to.
    pub easyeda_footprint: Result<KiFootprint>,
    /// Quarter turn (degrees) and shift (mm) from EasyEDA's footprint to the IPC one.
    pub ipc_alignment: Option<(f64, (f64, f64))>,
    /// One-line description of the IPC-7351B land pattern, when there is one.
    pub land_pattern: Option<String>,
    /// The lands themselves are IPC-7351B calculated (not the manufacturer's).
    pub ipc_lands: bool,
    /// Model from the 3D library (e.g. KiCad's) and how it sits on the footprint.
    pub library_model: Option<(PathBuf, StepTransform)>,
    /// EasyEDA's model for this package, already in the 3D library from an
    /// earlier export (`<package symbol>.step`, in any of its folders).
    pub local_model: Option<PathBuf>,
    pub notes: Vec<String>,
}

impl PreparedPart {
    /// Reference designator prefix used on the footprint.
    pub fn refdes(&self) -> String {
        self.symbol
            .as_ref()
            .map(|symbol| symbol.reference.clone())
            .unwrap_or_else(|_| self.class.prefix.clone())
    }

    /// Where the part's 3D model lives: the library model, or the file the export
    /// writes for EasyEDA's model.
    pub fn model_location(&self, layout: &CadenceLayout) -> (PathBuf, String) {
        match &self.library_model {
            Some((path, _)) => (
                path.parent().map(Path::to_path_buf).unwrap_or_default(),
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default(),
            ),
            None => match &self.local_model {
                Some(path) => (
                    path.parent().map(Path::to_path_buf).unwrap_or_default(),
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default(),
                ),
                None => (
                    layout.model_dir_for(&self.class),
                    format!("{}.step", self.footprint_name),
                ),
            },
        }
    }
}

pub(crate) async fn prepare_part(
    api: &EasyedaApi,
    lcsc_client: Option<&LcscClient>,
    catalog: &LcscClient,
    layout: &CadenceLayout,
    library_models: &LibraryModels,
    lcsc_id: &str,
    custom: &CustomSchParams,
) -> Result<PreparedPart> {
    validate_lcsc_id(lcsc_id)?;
    let lcsc_id = normalize_id(lcsc_id);
    // EasyEDA's data and LCSC's catalogue come from different servers: ask both
    // at once.
    let (component, lcsc_category) = tokio::join!(
        api.get_component_data(&lcsc_id),
        catalog.product_category(&lcsc_id)
    );
    let mut component = component?;
    apply_requested_metadata(&mut component, lcsc_client).await;
    // The designator set on the Export page replaces the fetched one; it feeds
    // the reference prefix the part is classified and named with below.
    if let Some(designator) = custom.designator_override() {
        component.designator = designator;
    }

    // Some LCSC titles already end in the part number ("BAT54WS_C466657").
    let title = strip_lcsc_suffix(&component.title, &lcsc_id);
    // Final name is PREFIX_MPN_LCSC (R_0402WGF1002TCE_C25744), set once the
    // reference prefix is known; the symbol is built with the plain name first.
    let mut part_name = capture_identifier(&format!("{title}_{lcsc_id}"));
    // Short package key (r0402, sot23-6, ...): names the footprint, IPC-7351B
    // pattern or not, so parts with the same package share one footprint and one
    // 3D model. The IPC-7351B name stays in the land-pattern note.
    let package_name = package_footprint_name(&component.package);
    let package_key = package_name
        .clone()
        .unwrap_or_else(|| footprint_name_for(&lcsc_id, &title));
    let mut notes = Vec::new();

    let mut symbol = build_ki_symbol(&component, &part_name, package_key.clone());
    let pins: Vec<(String, String)> = symbol
        .as_ref()
        .map(|symbol| {
            symbol
                .pins
                .iter()
                .chain(symbol.units.iter().flat_map(|unit| unit.pins.iter()))
                .map(|pin| (pin.number.clone(), pin.name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let given_prefix = designator_prefix(&component.designator).unwrap_or_default();
    let class = classify(&PartFacts {
        prefix: &given_prefix,
        title: &component.title,
        package: &component.package,
        description: &component.description,
        pin_names: pins.iter().map(|(_, name)| name.as_str()).collect(),
        lcsc_category: lcsc_category.as_deref(),
    });
    if !class.from_catalog {
        notes.push(format!(
            "category {} guessed from prefix/pins (no LCSC catalogue category)",
            class.category
        ));
    }
    if !given_prefix.is_empty() && given_prefix != class.prefix {
        notes.push(format!(
            "reference prefix {} instead of LCSC's {given_prefix}",
            class.prefix
        ));
    }
    part_name = library_part_name(&class.prefix, &title, &lcsc_id);
    // A resistor, capacitor or inductor shows its value and no pin labels; a
    // passive with more pins (a LAN transformer, C507595, a resistor array, a
    // common-mode choke) keeps its pin names and numbers like any other part.
    let pin_count = pins
        .iter()
        .map(|(number, _)| number.as_str())
        .collect::<HashSet<_>>()
        .len();
    let two_terminal = class.is_two_terminal_passive() && pin_count <= 2;
    // The symbol also provides the reference designator prefix for the footprint.
    if let Ok(symbol) = symbol.as_mut() {
        symbol.name = part_name.clone();
        symbol.reference = class.prefix.clone();
        if class.is_ic() {
            assign_ic_pin_types(symbol);
            if symbol.units.len() > 1 {
                // A multi-part IC keeps EasyEDA's sections (U?A, U?B, ...): one
                // IPC-2612-1 box with hundreds of pins is unreadable.
                notes.push(format!(
                    "symbol: {} parts, each kept as EasyEDA draws it",
                    symbol.units.len()
                ));
            } else if !is_box_symbol(symbol) {
                notes.push(
                    "symbol keeps EasyEDA's drawing because it shows how the part works (the IPC-2612-1 layout is for plain IC boxes); pins are on the 0.1\" grid"
                        .to_string(),
                );
            } else if let Some(note) = ipc2612_layout(symbol) {
                notes.push(note);
            }
        }
        symbol.value = if two_terminal {
            passive_value(class.category, &component.value, &title)
        } else {
            title.clone()
        };
    }
    // The parameter rows set on the Export page: names the symbol already carries
    // replace that field, the rest travel on as extra user properties.
    if let Ok(symbol) = symbol.as_mut() {
        crate::kicad::symbol_converter::apply_custom_parameters(symbol, custom);
    }
    let labels = if two_terminal {
        PinLabels {
            names: false,
            numbers: false,
        }
    } else if class.is_ic() {
        PinLabels::default()
    } else {
        pin_labels(&component)
    };
    // Plain resistors, capacitors and LEDs are drawn the way the library draws
    // them; anything whose symbol says what it is keeps EasyEDA's drawing.
    let style = standard_style(&class, &component, lcsc_category.as_deref(), pin_count);
    let olb = layout.olb_for(&class);

    // IPC-7351B land pattern in zero orientation, lined up with EasyEDA's pads for
    // the pin numbers; EasyEDA's own lands when the package is not a standard one.
    let easyeda_footprint = build_ki_footprint(&component, &package_key);
    let polarized = matches!(class.prefix.as_str(), "D" | "LED");
    let first = first_pin(&pins, polarized);
    let pattern = match &easyeda_footprint {
        Ok(footprint) => {
            match ipc7351::land_pattern(&component.package, &class.prefix, footprint, &first) {
                Ok(pattern) => Some(pattern),
                Err(reason) => {
                    notes.push(format!(
                        "IPC-7351B lands not calculated ({reason}); the manufacturer's lands are kept with IPC-7351B courtyard, silkscreen and assembly rules"
                    ));
                    None
                }
            }
        }
        Err(_) => None,
    };
    let kicad_names: Vec<String> = pattern
        .as_ref()
        .map(|p| p.package.kicad.clone())
        .unwrap_or_default();
    // Without a package name from EasyEDA, an IPC-7351B pattern keeps its IPC
    // name rather than one made from the LCSC title.
    let footprint_name = match (&package_name, &pattern) {
        (None, Some(pattern)) => allegro_identifier(&pattern.name, 31),
        _ => package_key.clone(),
    };
    let ipc_package = pattern.as_ref().map(|p| p.package.clone());
    let mut land_pattern = pattern.as_ref().map(|p| p.summary());
    let ipc_lands = pattern.is_some();
    let ipc_alignment = pattern.as_ref().map(|p| (p.turn, p.shift));
    if let Some(pattern) = &pattern {
        notes.extend(pattern.notes.iter().cloned());
    }
    let ki_footprint = match pattern {
        Some(pattern) => Ok(pattern.footprint),
        None => build_ki_footprint(&component, &footprint_name).map(|footprint| {
            let (footprint, changes) = ipc7351::conform(&footprint);
            land_pattern = Some(format!(
                "Manufacturer lands with IPC-7351B rules: {}",
                if changes.is_empty() {
                    "already compliant".to_string()
                } else {
                    changes.join("; ")
                }
            ));
            footprint
        }),
    };

    // A model the 3D library already has for this package (e.g. KiCad's) is linked
    // instead of downloading EasyEDA's copy, when the pads show how to turn it.
    let library_model: Option<(PathBuf, StepTransform)> = library_models
        .find_any(&kicad_names)
        .or_else(|| {
            let pitch = ki_footprint.as_ref().ok().and_then(lead_pitch_mm);
            library_models.find_pitched(&package_key, pitch)
        })
        .and_then(|path| {
            let ki = ki_footprint.as_ref().ok()?;
            let pads = pad_positions_mm(ki);
            let rotation = kicad_rotation(&pads, &first)?;
            let (cx, cy) = pad_centre_mm(ki)?;
            Some((
                path.to_path_buf(),
                StepTransform {
                    rotation: [0.0, 0.0, rotation],
                    // KiCad models sit on the board, centred on the footprint origin.
                    offset: [cx, cy, 0.0].map(|v: f64| (v * 10_000.0).round() / 10_000.0 + 0.0),
                },
            ))
        })
        // The model must be this part's package: same size, and over its pads.
        .filter(|(path, transform)| {
            let Ok(ki) = ki_footprint.as_ref() else { return true };
            match library_model_fits(path, transform, ki, ipc_package.as_ref()) {
                Ok(()) => true,
                Err(why) => {
                    notes.push(format!(
                        "3D: {} from your 3D library is not used ({why}); EasyEDA's model is used instead",
                        path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                    ));
                    false
                }
            }
        });

    // Without a library model, EasyEDA's model may already be in the library from
    // an earlier export; the local copy is used instead of downloading it again.
    let local_model = if library_model.is_none() {
        library_models
            .find_any(&[format!("{}.step", footprint_name.to_ascii_lowercase())])
            .map(Path::to_path_buf)
    } else {
        None
    };

    Ok(PreparedPart {
        lcsc_id,
        component,
        title,
        part_name,
        footprint_name,
        class,
        symbol,
        labels,
        style,
        olb,
        ki_footprint,
        easyeda_footprint,
        ipc_alignment,
        land_pattern,
        ipc_lands,
        library_model,
        local_model,
        notes,
    })
}

/// Allegro mapping of EasyEDA's model on the exported footprint: EasyEDA's
/// placement on its own footprint, turned and shifted with the footprint when it
/// was redrawn as an IPC-7351B pattern.
pub(crate) fn easyeda_model_on_footprint(
    component: &ComponentData,
    easyeda_footprint: &KiFootprint,
    ipc_alignment: Option<(f64, (f64, f64))>,
    data: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> StepTransform {
    let Some((turn, (sx, sy))) = ipc_alignment else {
        return easyeda_model_transform(component, easyeda_footprint, data, notes);
    };
    // The IPC-7351B pattern is centred on the package, so the model's outline is
    // centred on the origin; EasyEDA only decides how it is turned and its height.
    // EasyEDA's notes about where it put the model do not apply here.
    let mut easyeda_notes = Vec::new();
    let points = data.and_then(model_points);
    let transform = easyeda_model_transform_with(
        component,
        easyeda_footprint,
        points.as_deref(),
        &mut easyeda_notes,
    );
    if transform.rotation[0] == 0.0 && transform.rotation[1] == 0.0 {
        let rz = (transform.rotation[2] + turn).rem_euclid(360.0);
        if let Some((min, max)) = points.as_deref().and_then(|p| bounds_of(p, [0.0, 0.0, rz])) {
            let round = |v: f64| (v * 10_000.0).round() / 10_000.0 + 0.0;
            return StepTransform {
                rotation: [0.0, 0.0, rz],
                offset: [
                    round(-(min[0] + max[0]) / 2.0),
                    round(-(min[1] + max[1]) / 2.0),
                    transform.offset[2],
                ],
            };
        }
    }
    notes.extend(easyeda_notes);
    if transform.rotation[0] != 0.0 || transform.rotation[1] != 0.0 {
        notes.push("3D: EasyEDA tilts this model; check it in the 3D view".to_string());
    }
    let (sin, cos) = turn.to_radians().sin_cos();
    let [ox, oy, oz] = transform.offset;
    let round = |v: f64| (v * 10_000.0).round() / 10_000.0 + 0.0;
    StepTransform {
        rotation: [
            transform.rotation[0],
            transform.rotation[1],
            (transform.rotation[2] + turn).rem_euclid(360.0),
        ],
        offset: [
            round(ox * cos - oy * sin + sx),
            round(ox * sin + oy * cos + sy),
            oz,
        ],
    }
}

/// Lead pitch of a footprint (mm): the smallest distance between two pads in one
/// row or column. `None` with fewer than two pads in a line.
fn lead_pitch_mm(footprint: &KiFootprint) -> Option<f64> {
    let pads = pad_positions_mm(footprint);
    let mut best: Option<f64> = None;
    for (i, a) in pads.iter().enumerate() {
        for b in &pads[i + 1..] {
            let (dx, dy) = ((a.1 - b.1).abs(), (a.2 - b.2).abs());
            let d = if dx < 0.05 {
                dy
            } else if dy < 0.05 {
                dx
            } else {
                continue;
            };
            if d > 0.05 && best.is_none_or(|b| d < b) {
                best = Some(d);
            }
        }
    }
    best.map(|d| (d * 100.0).round() / 100.0)
}

/// Whether a model from the 3D library fits the part: placed as `transform`
/// says, its outline must cover every pad, and for an IPC-7351B pattern its size
/// must be the package's (lead span along the pins, body across them).
fn library_model_fits(
    path: &Path,
    transform: &StepTransform,
    footprint: &KiFootprint,
    package: Option<&ipc7351::Package>,
) -> std::result::Result<(), String> {
    let Some((min, max)) = fs::read(path).ok().as_deref().and_then(step_bounds) else {
        return Ok(());
    };
    // Model outline in footprint coordinates (quarter turns only).
    let (sin, cos) = transform.rotation[2].to_radians().sin_cos();
    let corners = [
        (min[0], min[1]),
        (max[0], min[1]),
        (max[0], max[1]),
        (min[0], max[1]),
    ];
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in corners {
        let (wx, wy) = (
            x * cos - y * sin + transform.offset[0],
            x * sin + y * cos + transform.offset[1],
        );
        x0 = x0.min(wx);
        y0 = y0.min(wy);
        x1 = x1.max(wx);
        y1 = y1.max(wy);
    }
    const MARGIN: f64 = 0.3;
    for (number, x, y) in pad_positions_mm(footprint) {
        if x < x0 - MARGIN || x > x1 + MARGIN || y < y0 - MARGIN || y > y1 + MARGIN {
            return Err(format!("pad {number} lies outside the model"));
        }
    }
    let Some(package) = package else {
        return Ok(());
    };
    let (along, across) = (x1 - x0, y1 - y0);
    let span = package.span;
    let body = (
        package.body.0.min(package.body.1),
        package.body.0.max(package.body.1),
    );
    let size = format!("{along:.2} x {across:.2} mm");
    match package.layout {
        ipc7351::Layout::Quad { .. } => {
            for extent in [along, across] {
                if extent < span.min - MARGIN || extent > span.max + MARGIN {
                    return Err(format!(
                        "it is {size}, the package {:.2}-{:.2} mm square",
                        span.min, span.max
                    ));
                }
            }
        }
        _ => {
            if along < span.min - MARGIN || along > span.max + MARGIN {
                return Err(format!(
                    "it is {along:.2} mm along the pins, the package's lead span {:.2}-{:.2} mm",
                    span.min, span.max
                ));
            }
            if across > body.1 + MARGIN + 0.2 || across < body.0 - MARGIN {
                return Err(format!(
                    "it is {across:.2} mm across the pins, the package body {:.2} x {:.2} mm",
                    body.1, body.0
                ));
            }
        }
    }
    Ok(())
}

/// Allegro mapping for EasyEDA's own model (`data` is the STEP file the export
/// writes), with the same corrections the export applies.
pub(crate) fn easyeda_model_transform(
    component: &ComponentData,
    ki_footprint: &KiFootprint,
    data: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> StepTransform {
    let points = data.and_then(model_points);
    easyeda_model_transform_with(component, ki_footprint, points.as_deref(), notes)
}

/// [`easyeda_model_transform`] for a model whose outline points are known.
fn easyeda_model_transform_with(
    component: &ComponentData,
    ki_footprint: &KiFootprint,
    points: Option<&[[f64; 3]]>,
    notes: &mut Vec<String>,
) -> StepTransform {
    if points.is_none() {
        notes.push("3D: could not read the model outline; placed at the origin".to_string());
    }
    let package_origin = (component.package_bbox_x, component.package_bbox_y);
    let mut placement = component.model_3d.as_ref().and_then(|m| m.placement);
    // EasyEDA data sometimes puts a model far beside its pads (seen 1.1 m off):
    // a model that does not even reach its pads is plainly misplaced, so it
    // starts from the pad centre. A model that overlaps them stays where EasyEDA
    // put it, however far its centre is: bodies are often not centred on their
    // pads (a battery holder, a right-angle BNC whose barrel runs 24 mm past
    // its pins, C709676), and the model's own leads are checked below.
    if let (Some(p), Some(pads)) = (placement.as_mut(), pad_centre_mm(ki_footprint)) {
        let centre = model_centre_mm(p, package_origin);
        let off = ((centre.0 - pads.0).powi(2) + (centre.1 - pads.1).powi(2)).sqrt();
        let extent = pad_extent_mm(ki_footprint);
        let half = points
            .and_then(|points| bounds_of(points, p.rotation))
            .map(|(lo, hi)| ((hi[0] - lo[0]) / 2.0, (hi[1] - lo[1]) / 2.0));
        let misplaced = match (extent, half) {
            (Some((x0, y0, x1, y1)), Some((hx, hy))) => {
                let margin = 1.0;
                centre.0 + hx < x0 - margin
                    || centre.0 - hx > x1 + margin
                    || centre.1 + hy < y0 - margin
                    || centre.1 - hy > y1 + margin
            }
            _ => {
                let reach = extent
                    .map(|(x0, y0, x1, y1)| ((x1 - x0).hypot(y1 - y0)) / 2.0 + 3.0)
                    .unwrap_or(5.0);
                off > reach
            }
        };
        if misplaced {
            p.origin_x = package_origin.0 + pads.0 / 0.254;
            p.origin_y = package_origin.1 - pads.1 / 0.254;
            notes.push(format!(
                "3D: EasyEDA puts the model {off:.2} mm away from its pads, beyond the part; centred it on the pads"
            ));
        }
    }
    let mut transform = allegro_transform(placement.as_ref(), package_origin, points);
    if let Some(points) = points {
        settle_on_footprint(&mut transform, points, ki_footprint, notes);
    }
    transform
}

/// Checks EasyEDA's placement against the model itself and the pads:
///
/// * a model left wholly under the board (EasyEDA's height for C18188954 sinks a
///   TO-92 12 mm) gets its body set on the board;
/// * a through-hole model's leads must sit in their holes: when most holes see
///   their lead off by the same amount (C141882's D-sub pins by 0.16 mm) the
///   model is moved by it; a placement whose leads are already in the holes is
///   left alone even if some other part pokes out (C7095263's shield tabs);
/// * a surface-mount model's contacts (its bottom layer: balls, lands, leads)
///   must sit on the pads. When they span the pads but leave them (C253882's
///   balls by 1.2 mm, C3224283's terminals by 2.7 mm), the model is moved onto
///   the pads.
fn settle_on_footprint(
    transform: &mut StepTransform,
    points: &[[f64; 3]],
    footprint: &KiFootprint,
    notes: &mut Vec<String>,
) {
    let place = |t: &StepTransform| -> Vec<[f64; 3]> {
        points
            .iter()
            .map(|&p| {
                let q = crate::cadence::step_place::rotate(p, t.rotation);
                [q[0] + t.offset[0], q[1] + t.offset[1], q[2] + t.offset[2]]
            })
            .collect()
    };
    let round = |v: f64| (v * 10_000.0).round() / 10_000.0 + 0.0;
    let mut placed = place(transform);
    let Some((min, max)) = bounds_of(&placed, [0.0; 3]) else {
        return;
    };
    // A model whose top barely clears the board has its body in or under it
    // (EasyEDA's height for C5632434 puts a leaded MLCC 5 mm down): its body is
    // set on the board too.
    let sunk = max[2] < 1.0 && max[2] < 0.2 * (max[2] - min[2]);
    if max[2] < 0.05 || sunk {
        let seat = seat_height(&placed).unwrap_or(max[2]);
        transform.offset[2] = round(transform.offset[2] - seat);
        notes.push(if max[2] < 0.05 {
            format!(
                "3D: EasyEDA puts the whole model {:.2} mm under the board; its body was set on the board",
                -max[2]
            )
        } else {
            format!(
                "3D: EasyEDA puts the model's body {:.2} mm into the board; it was set on the board",
                -seat
            )
        });
        placed = place(transform);
    }

    // Pad centres, and the pads' outline (centres plus their rotated sizes).
    let Some(centres) = pad_extent_mm(footprint) else {
        return;
    };
    let mut outline = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for pad in &footprint.pads {
        let (x, y) = (pad.pos_x * 0.254, -pad.pos_y * 0.254);
        let (sin, cos) = pad.rotation.to_radians().sin_cos();
        let (w, h) = (pad.size_x * 0.254, pad.size_y * 0.254);
        let hw = (w * cos.abs() + h * sin.abs()) / 2.0;
        let hh = (w * sin.abs() + h * cos.abs()) / 2.0;
        outline.0 = outline.0.min(x - hw);
        outline.1 = outline.1.min(y - hh);
        outline.2 = outline.2.max(x + hw);
        outline.3 = outline.3.max(y + hh);
    }
    let Some((zmin, zmax)) = bounds_of(&placed, [0.0; 3]).map(|(lo, hi)| (lo[2], hi[2])) else {
        return;
    };
    let through_hole = zmin < -0.1 && zmax > 0.1;
    if through_hole {
        if let Some(lift) = lift_out_of_holes(&placed, footprint) {
            transform.offset[2] = round(transform.offset[2] + lift);
            notes.push(format!(
                "3D: the model's lead bends sat in the board in EasyEDA's data; raised it {lift:.2} mm so the straight leads go through the holes"
            ));
            placed = place(transform);
        }
        let leads: Vec<[f64; 3]> = placed.iter().copied().filter(|p| p[2] < -0.05).collect();
        if let Some(shift) = leads_off_holes(&leads, footprint) {
            let distance = shift.0.hypot(shift.1);
            transform.offset[0] = round(transform.offset[0] + shift.0);
            transform.offset[1] = round(transform.offset[1] + shift.1);
            notes.push(format!(
                "3D: the model's leads were {distance:.2} mm off the holes in EasyEDA's data; moved into the holes"
            ));
        }
        return;
    }
    // Surface mount: what touches the board (a thin slab, so a body sitting
    // just above its terminals is not counted as a contact).
    let contacts: Vec<&[f64; 3]> = placed.iter().filter(|p| p[2] <= zmin + 0.02).collect();
    if contacts.is_empty() {
        return;
    }
    let (mut cx0, mut cy0, mut cx1, mut cy1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in &contacts {
        cx0 = cx0.min(p[0]);
        cy0 = cy0.min(p[1]);
        cx1 = cx1.max(p[0]);
        cy1 = cy1.max(p[1]);
    }
    // The contacts belong to these pads if, on each axis, they span at least
    // the pad centres and no more than the pads themselves.
    let fits =
        |contact: f64, centre: f64, pads: f64| contact >= centre - 0.3 && contact <= pads + 0.5;
    let matches = fits(cx1 - cx0, centres.2 - centres.0, outline.2 - outline.0)
        && fits(cy1 - cy0, centres.3 - centres.1, outline.3 - outline.1);
    if !matches {
        return;
    }
    // Only move a model whose contacts leave the pads; contacts that already
    // land on them stay where EasyEDA put them.
    let overhang = (outline.0 - cx0)
        .max(cx1 - outline.2)
        .max(outline.1 - cy0)
        .max(cy1 - outline.3);
    let snug = (cx1 - cx0 - (outline.2 - outline.0))
        .max(cy1 - cy0 - (outline.3 - outline.1))
        .max(0.0)
        / 2.0;
    if overhang - snug <= 0.05 {
        return;
    }
    let shift = (
        (outline.0 + outline.2) / 2.0 - (cx0 + cx1) / 2.0,
        (outline.1 + outline.3) / 2.0 - (cy0 + cy1) / 2.0,
    );
    let distance = shift.0.hypot(shift.1);
    if distance > 0.05 && distance <= 3.0 {
        transform.offset[0] = round(transform.offset[0] + shift.0);
        transform.offset[1] = round(transform.offset[1] + shift.1);
        notes.push(format!(
            "3D: the model's contacts were {distance:.2} mm off the pads in EasyEDA's data; moved onto the pads"
        ));
    }
}

/// Drilled pads as (x, y, hole radius, reach): reach is half the distance to
/// the next hole (at most 1.5 mm), the room a lead has around its hole.
fn drilled_holes(footprint: &KiFootprint) -> Vec<(f64, f64, f64, f64)> {
    let holes: Vec<(f64, f64, f64)> = footprint
        .pads
        .iter()
        .filter_map(|pad| {
            let drill = pad.drill.as_ref()?;
            let radius = drill.diameter.max(drill.width.unwrap_or(0.0)) * 0.254 / 2.0;
            (radius > 0.0).then(|| (pad.pos_x * 0.254, -pad.pos_y * 0.254, radius))
        })
        .collect();
    holes
        .iter()
        .enumerate()
        .map(|(index, &(x, y, radius))| {
            let next = holes
                .iter()
                .enumerate()
                .filter(|&(other, _)| other != index)
                .map(|(_, &(ox, oy, _))| (ox - x).hypot(oy - y))
                .fold(f64::MAX, f64::min);
            (x, y, radius, (next / 2.0).min(1.5).max(radius))
        })
        .collect()
}

/// How far to raise a through-hole model whose lead bends (the kinks that hold
/// a disc thermistor or varistor off the board) EasyEDA put in the board, so
/// that where the leads cross the board they are inside their holes
/// (C49241632's kinks were 1.3 mm down in the board). The leads' ends must be
/// in the holes and the body clear of the board; models whose leads already
/// cross the board in their holes, or whose body sits on it, are left alone.
fn lift_out_of_holes(placed: &[[f64; 3]], footprint: &KiFootprint) -> Option<f64> {
    let holes = drilled_holes(footprint);
    if holes.is_empty() {
        return None;
    }
    let lowest = placed.iter().map(|p| p[2]).fold(f64::MAX, f64::min);
    // The body (the first wide level) must be off the board.
    let seat = seat_height(placed)?;
    if seat <= 0.2 {
        return None;
    }
    let near = |p: &[f64; 3], &(x, y, _, reach): &(f64, f64, f64, f64)| {
        (p[0] - x).hypot(p[1] - y) <= reach
    };
    // Every hole must hold the end of a lead.
    for hole in &holes {
        let ends: Vec<&[f64; 3]> = placed
            .iter()
            .filter(|p| p[2] <= lowest + 0.5 && near(p, hole))
            .collect();
        if ends.is_empty() {
            return None;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in &ends {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        if ((x0 + x1) / 2.0 - hole.0).hypot((y0 + y1) / 2.0 - hole.1) > hole.2 {
            return None;
        }
    }
    // Below the board, the leads must be inside their holes: the lowest point
    // around a hole but outside it is where the bends start, and it has to
    // come up to the board.
    let bends = placed
        .iter()
        .filter(|p| {
            holes
                .iter()
                .any(|hole| near(p, hole) && (p[0] - hole.0).hypot(p[1] - hole.1) > hole.2)
        })
        .map(|p| p[2])
        .fold(f64::MAX, f64::min);
    if bends >= -0.05 {
        return None;
    }
    let lift = ((-bends + 0.05) * 100.0).round() / 100.0;
    // Still through the board, by no more than a bend's height.
    (lift <= 3.0 && lowest + lift <= -0.5).then_some(lift)
}

/// How far a through-hole model's leads sit from its holes, as the shift that
/// puts them in: for every drilled pad, the middle of the lead points around it
/// (within half the distance to the next hole) compared with the hole. Only a
/// shift most holes agree on counts, so a lead that is off-centre by design (a
/// shield tab in a slot, a split board lock) neither causes nor blocks one.
fn leads_off_holes(leads: &[[f64; 3]], footprint: &KiFootprint) -> Option<(f64, f64)> {
    let holes = drilled_holes(footprint);
    let mut offsets = Vec::new();
    for &(x, y, _, reach) in &holes {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in leads.iter().filter(|p| (p[0] - x).hypot(p[1] - y) <= reach) {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        if x1 >= x0 {
            offsets.push(((x0 + x1) / 2.0 - x, (y0 + y1) / 2.0 - y));
        }
    }
    if offsets.is_empty() {
        return None;
    }
    let median = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        let mid = values.len() / 2;
        if values.len() % 2 == 0 {
            (values[mid - 1] + values[mid]) / 2.0
        } else {
            values[mid]
        }
    };
    let mx = median(offsets.iter().map(|o| o.0).collect());
    let my = median(offsets.iter().map(|o| o.1).collect());
    let agree = offsets
        .iter()
        .filter(|o| (o.0 - mx).hypot(o.1 - my) <= 0.1)
        .count();
    let needed = (0.6 * holes.len() as f64).max(2.0);
    (agree as f64 >= needed && mx.hypot(my) > 0.05).then_some((-mx, -my))
}

/// Height of a model's seating plane: the lowest level whose cross-section is
/// at least 40% of the widest one (leads are narrow, the body is not).
fn seat_height(points: &[[f64; 3]]) -> Option<f64> {
    let (min, max) = bounds_of(points, [0.0; 3])?;
    const SLICES: usize = 40;
    let step = (max[2] - min[2]) / SLICES as f64;
    if step <= 0.0 {
        return Some(min[2]);
    }
    let areas: Vec<f64> = (0..SLICES)
        .map(|i| {
            let (z0, z1) = (min[2] + step * i as f64, min[2] + step * (i + 1) as f64);
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in points.iter().filter(|p| p[2] >= z0 && p[2] <= z1) {
                x0 = x0.min(p[0]);
                y0 = y0.min(p[1]);
                x1 = x1.max(p[0]);
                y1 = y1.max(p[1]);
            }
            if x1 < x0 { 0.0 } else { (x1 - x0) * (y1 - y0) }
        })
        .collect();
    let widest = areas.iter().copied().fold(0.0, f64::max);
    let first = areas.iter().position(|&a| a >= 0.4 * widest)?;
    Some(min[2] + step * first as f64)
}

async fn generate_component(
    api: &EasyedaApi,
    lcsc_client: Option<&LcscClient>,
    catalog: &LcscClient,
    options: &CadenceExportOptions,
    layout: &CadenceLayout,
    claims: &Mutex<HashSet<String>>,
    library_models: &LibraryModels,
    lcsc_id: &str,
    custom: &CustomSchParams,
) -> Result<GeneratedComponent> {
    let prepared = prepare_part(
        api,
        lcsc_client,
        catalog,
        layout,
        library_models,
        lcsc_id,
        custom,
    )
    .await?;
    let (model_dir, model_file) = prepared.model_location(layout);
    let refdes = prepared.refdes();
    let PreparedPart {
        lcsc_id,
        component,
        title,
        part_name,
        footprint_name,
        class,
        symbol,
        labels,
        style,
        olb,
        ki_footprint,
        easyeda_footprint,
        ipc_alignment,
        land_pattern: _,
        ipc_lands,
        library_model,
        local_model: _,
        mut notes,
    } = prepared;
    let owner = claims
        .lock()
        .map(|mut claimed| claimed.insert(footprint_name.clone()))
        .unwrap_or(true);

    let mut part_xml = None;
    if options.targets_symbol() {
        let symbol = symbol
            .as_ref()
            .map_err(|err| AppError::Other(err.to_string()))?;
        // Checked against the footprint's pins, so the part netlists and loads.
        let footprint_pins = ki_footprint.as_ref().ok().map(footprint_pin_numbers);
        let part = build_capture_part_for(
            symbol,
            &part_name,
            &footprint_name,
            labels,
            footprint_pins.as_deref(),
            style,
        );
        notes.extend(part.warnings.iter().map(|w| format!("symbol: {w}")));
        part_xml = Some(part.xml);
    }

    // 3D first, so the footprint can be mapped to it.
    let model_path = model_dir.join(&model_file);
    let mut model = None;
    let mut logo_removed = false;
    if options.targets_model_3d() {
        model = Some(match &component.model_3d {
            _ if library_model.is_some() => ModelOutcome::Library,
            None => ModelOutcome::Missing,
            Some(_) if !owner => ModelOutcome::Shared,
            Some(_) if model_path.exists() && !options.force => ModelOutcome::Skipped,
            Some(info) => {
                let downloaded = api.download_3d_step(&info.uuid).await?;
                let plain = if options.keep_model_logo {
                    None
                } else {
                    plain_model(&downloaded).map(|(clean, _)| clean)
                };
                logo_removed = plain.is_some();
                if layout.routes_models() && !model_dir.exists() {
                    notes.push(format!(
                        "3D folder {} was created; add it to Allegro's STEPPATH",
                        model_dir.display()
                    ));
                }
                fs::create_dir_all(&model_dir)?;
                fs::write(&model_path, plain.as_deref().unwrap_or(&downloaded))?;
                ModelOutcome::Written
            }
        });
    }

    // Build the footprint once per package: not when another part of this export
    // builds it, and not when it is already in the library, unless its 3D model
    // was just written (the footprint is rebuilt so it maps the model).
    let psm_exists = layout
        .footprint_dir
        .join(format!("{footprint_name}.psm"))
        .exists();
    let model_new = matches!(model, Some(ModelOutcome::Written));
    let build_footprint =
        options.targets_footprint() && owner && (options.force || !psm_exists || model_new);
    let footprint_linked = options.targets_footprint() && !build_footprint;
    let mut footprint = None;
    if build_footprint {
        let ki_footprint = ki_footprint?;
        let step = if let Some((_, transform)) = &library_model {
            Some(StepModel {
                file: &model_file,
                dir: &model_dir,
                transform: *transform,
            })
        } else if model_path.exists() {
            let data = fs::read(&model_path).ok();
            let transform = easyeda_model_on_footprint(
                &component,
                easyeda_footprint.as_ref().unwrap_or(&ki_footprint),
                ipc_alignment,
                data.as_deref(),
                &mut notes,
            );
            Some(StepModel {
                file: &model_file,
                dir: &model_dir,
                transform,
            })
        } else {
            None
        };
        let allegro = build_allegro_footprint_with(&ki_footprint, &footprint_name, &refdes, step);
        notes.extend(allegro.warnings.iter().map(|w| format!("footprint: {w}")));
        footprint = Some((footprint_name.clone(), allegro.script));
    }

    let footprint_state = if !options.targets_footprint() {
        ""
    } else if build_footprint {
        " new"
    } else if owner {
        " already in the library"
    } else {
        " shared"
    };
    let model_state = match model {
        Some(ModelOutcome::Written) if logo_removed => {
            " new, plain body (EasyEDA logo and markings removed)"
        }
        Some(ModelOutcome::Written) => " new",
        Some(ModelOutcome::Skipped) => " already in the library",
        Some(ModelOutcome::Library) => " from your 3D library, not downloaded",
        Some(ModelOutcome::Shared) => " shared",
        Some(ModelOutcome::Missing) => " none on EasyEDA",
        None => "",
    };
    let standard = if ipc_lands {
        " (IPC-7351B)"
    } else {
        " (manufacturer lands, IPC-7351B rules)"
    };
    let placement = format!(
        "{lcsc_id} {} -> {} ({}{}), footprint {footprint_name}{standard}{footprint_state}, 3D {}/{model_file}{model_state}",
        title,
        olb_file_name(&olb),
        class.category,
        if class.from_catalog { "" } else { ", guessed" },
        model_dir
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default(),
    );

    Ok(GeneratedComponent {
        lcsc_id,
        olb,
        placement,
        part_xml,
        footprint_name,
        footprint,
        footprint_linked,
        notes,
        model,
    })
}

/// `BAT54WS_C466657` -> `BAT54WS` for part C466657.
fn strip_lcsc_suffix(title: &str, lcsc_id: &str) -> String {
    let title = title.trim();
    for sep in ['_', '-', ' '] {
        let suffix = format!("{sep}{lcsc_id}");
        if title.len() > suffix.len()
            && title
                .to_ascii_uppercase()
                .ends_with(&suffix.to_ascii_uppercase())
        {
            return title[..title.len() - suffix.len()].to_string();
        }
    }
    title.to_string()
}

/// Reference prefix from EasyEDA's designator (`R?` -> `R`, `U1` -> `U`).
fn designator_prefix(designator: &str) -> Option<String> {
    let prefix: String = designator
        .trim()
        .trim_end_matches(|c: char| c == '?' || c.is_ascii_digit())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!prefix.is_empty()).then_some(prefix)
}

/// The library's standard symbol for a plain two-pin resistor, non-polarised
/// capacitor or LED, judged by the part's class and by what its catalogue category
/// and description say; `AsDrawn` for everything else (thermistors, varistors,
/// trimmers, fuses, electrolytics, photodiodes, networks, ...).
fn standard_style(
    class: &PartClass,
    component: &ComponentData,
    lcsc_category: Option<&str>,
    pin_count: usize,
) -> SymbolStyle {
    if pin_count != 2 {
        return SymbolStyle::AsDrawn;
    }
    // Not the part name: a manufacturer's number can contain any of these letters.
    let text = format!(
        "{} {}",
        lcsc_category.unwrap_or_default(),
        component.description
    )
    .to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    match (class.category, class.prefix.as_str()) {
        ("Passive_R", "R")
            if !says(&[
                "thermistor",
                "varistor",
                "potentiometer",
                "trimmer",
                "variable",
                "photo",
                "fuse",
                "ntc",
                "ptc",
                "ldr",
                "network",
                "array",
            ]) =>
        {
            SymbolStyle::Resistor
        }
        // A polarised capacitor must not lose its mark: without the catalogue
        // category there is no telling, so the drawing stays.
        ("Passive_C", "C")
            if lcsc_category.is_some()
                && !says(&[
                    "electrolytic",
                    "tantalum",
                    "polar",
                    "polymer",
                    "aluminum",
                    "aluminium",
                    "super",
                    "variable",
                    "trimmer",
                    "network",
                    "array",
                ]) =>
        {
            SymbolStyle::Capacitor
        }
        ("Opto_Display", "LED")
            if !says(&[
                "photo", "receiver", "sensor", "laser", "coupler", "display", "segment",
            ]) =>
        {
            SymbolStyle::Led
        }
        _ => SymbolStyle::AsDrawn,
    }
}

/// Show pin names / numbers only if EasyEDA shows them on at least one pin
/// (resistors, capacitors and the like hide both).
fn pin_labels(component: &crate::easyeda::ComponentData) -> PinLabels {
    let lines = component.data_str.iter().chain(
        component
            .symbol_parts
            .iter()
            .flat_map(|part| part.data_str.iter()),
    );
    let shown = |segment: Option<&str>| {
        segment
            .and_then(|segment| segment.split('~').next())
            .is_some_and(|flag| !matches!(flag.trim(), "" | "0" | "none"))
    };
    let mut any_pin = false;
    let mut labels = PinLabels {
        names: false,
        numbers: false,
    };
    for line in lines.filter(|line| line.starts_with("P~")) {
        any_pin = true;
        let segments: Vec<&str> = line.split("^^").collect();
        labels.names |= shown(segments.get(3).copied());
        labels.numbers |= shown(segments.get(4).copied());
    }
    if any_pin {
        labels
    } else {
        PinLabels::default()
    }
}

fn record_failure(
    summary: &mut CadenceBatchSummary,
    first_error: &mut Option<AppError>,
    id: &str,
    err: AppError,
) {
    summary.failed += 1;
    summary.failed_ids.push(id.to_string());
    summary.failure_details.push(format!("{id}: {err}"));
    if first_error.is_none() {
        *first_error = Some(err);
    }
}

fn report(options: &CadenceBatchOptions, summary: &CadenceBatchSummary, message: &str) {
    if let Some(progress) = &options.progress {
        progress(
            (summary.success + summary.failed + summary.skipped).min(summary.total),
            summary.total,
            message,
        );
    }
}

fn final_outputs(library: &CadenceLayout) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if !library.routes_symbols() && !library.sorts_symbols() && library.olb.exists() {
        files.push(library.olb.clone());
    }
    let model_dir = if library.routes_models() {
        library
            .model_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    } else {
        library.model_dir.clone()
    };
    for dir in [&library.footprint_dir, &library.padstack_dir, &model_dir] {
        if !files.contains(dir)
            && fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
        {
            files.push(dir.clone());
        }
    }
    files
}

/// Capture keeps `<NAME>.OLBlck` next to a library while it is open; writing the
/// library then would be lost or clash with Capture's own save.
fn ensure_not_open_in_capture(olb: &Path) -> Result<()> {
    let (Some(dir), Some(file)) = (olb.parent(), olb.file_name()) else {
        return Ok(());
    };
    let lock = format!("{}lck", file.to_string_lossy());
    let found = fs::read_dir(dir).ok().and_then(|entries| {
        entries.filter_map(|entry| entry.ok()).find_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            name.eq_ignore_ascii_case(&lock).then_some(name)
        })
    });
    if let Some(lock) = found {
        return Err(AppError::Other(format!(
            "{} is open in OrCAD Capture; close it there and export again (if Capture is not running, delete the stale {lock})",
            olb.display()
        )));
    }
    Ok(())
}

fn normalize_id(id: &str) -> String {
    id.trim().to_ascii_uppercase()
}

fn validate_options(options: &CadenceBatchOptions) -> Result<()> {
    if options.ids.is_empty() {
        return Err(AppError::Other(
            "no valid LCSC IDs found for Cadence export".to_string(),
        ));
    }
    if options.parallel == 0 {
        return Err(AppError::Other("--parallel must be at least 1".to_string()));
    }
    let export = &options.export;
    if !export.symbol && !export.footprint && !export.model_3d && !export.full {
        return Err(AppError::Other(
            "at least one Cadence export target must be selected (symbol, footprint, 3D or full)"
                .to_string(),
        ));
    }
    if options.library_name.trim().is_empty() {
        return Err(AppError::Other(
            "--library-name must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// Part name in the library: reference prefix, manufacturer part number and LCSC
/// number (`R_0402WGF1002TCE_C25744`, `U_NY8A050ES6_C55204842`), so one library
/// sorts parts by type.
///
/// Capture refuses names longer than [`MAX_PART_NAME`] characters (ORDBDLL-1099),
/// so a long part number is cut short; the prefix and the LCSC number stay whole.
pub fn library_part_name(prefix: &str, mpn: &str, lcsc_id: &str) -> String {
    let prefix = prefix
        .trim()
        .trim_end_matches(|c: char| c == '?' || c.is_ascii_digit());
    let join = |mpn: &str| {
        if prefix.is_empty() {
            capture_identifier(&format!("{mpn}_{lcsc_id}"))
        } else {
            capture_identifier(&format!("{prefix}_{mpn}_{lcsc_id}"))
        }
    };
    let name = join(mpn);
    if name.len() <= MAX_PART_NAME {
        return name;
    }
    // Identifier characters are ASCII, so bytes are characters here.
    let mpn = capture_identifier(mpn);
    let keep = mpn.len().saturating_sub(name.len() - MAX_PART_NAME);
    let short = join(mpn[..keep].trim_end_matches(['_', '-']));
    if short.len() <= MAX_PART_NAME {
        short
    } else {
        short[..MAX_PART_NAME]
            .trim_end_matches(['_', '-'])
            .to_string()
    }
}

/// Longest part name Capture's library converter accepts.
const MAX_PART_NAME: usize = 31;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_part_names_lead_with_the_reference_prefix() {
        assert_eq!(
            library_part_name("U?", "NY8A050ES6", "C55204842"),
            "U_NY8A050ES6_C55204842"
        );
        assert_eq!(
            library_part_name("R", "0402WGF1002TCE", "C25744"),
            "R_0402WGF1002TCE_C25744"
        );
        assert_eq!(
            library_part_name("D", "ESD5Z5.0", "C475685"),
            "D_ESD5Z5_0_C475685"
        );
        assert_eq!(library_part_name("", "KT-0603R", "C2286"), "KT-0603R_C2286");
    }

    #[test]
    fn long_library_part_names_are_cut_to_what_capture_accepts() {
        // 32 characters uncut: Capture stops at 31.
        let name = library_part_name("SW?", "TS36CA-0.6 250GF 031", "C2906288");
        assert_eq!(name, "SW_TS36CA-0_6_250GF_03_C2906288");
        assert_eq!(name.len(), 31);
        let name = library_part_name(
            "U",
            "A-VERY-LONG-MANUFACTURER-PART-NUMBER-WITH-OPTIONS",
            "C12345678",
        );
        assert!(name.len() <= 31, "{name}");
        assert!(name.starts_with("U_A-VERY-LONG") && name.ends_with("_C12345678"));
        // Exactly 31 stays as it is.
        let name = library_part_name("R", "0123456789012345678901", "C25744");
        assert_eq!(name.len(), 31);
        assert_eq!(name, "R_0123456789012345678901_C25744");
    }

    #[test]
    fn seat_is_where_the_body_starts_above_the_leads() {
        // Two thin leads from z -5 to -2, a 4 x 2 mm body from -2 to 1.
        let mut points = Vec::new();
        for z in [-5.0, -4.0, -3.0, -2.5] {
            points.push([-1.27, 0.0, z]);
            points.push([-1.0, 0.3, z]);
            points.push([1.27, 0.0, z]);
            points.push([1.0, 0.3, z]);
        }
        for z in [-2.0, -1.0, 0.0, 1.0] {
            points.push([-2.0, -1.0, z]);
            points.push([2.0, 1.0, z]);
        }
        let seat = seat_height(&points).unwrap();
        assert!((seat + 2.0).abs() < 0.2, "seat {seat}");
    }

    fn hole_pads(holes: &[(f64, f64, f64)]) -> KiFootprint {
        let pads = holes
            .iter()
            .enumerate()
            .map(|(i, &(x, y, d))| crate::kicad::KiPad {
                number: (i + 1).to_string(),
                pad_type: crate::kicad::PadType::ThroughHole,
                shape: crate::kicad::PadShape::Circle,
                pos_x: x / 0.254,
                pos_y: -y / 0.254,
                size_x: (d + 0.5) / 0.254,
                size_y: (d + 0.5) / 0.254,
                rotation: 0.0,
                layers: vec!["*.Cu".into()],
                drill: Some(crate::kicad::Drill {
                    diameter: d / 0.254,
                    width: None,
                    offset_x: 0.0,
                    offset_y: 0.0,
                }),
                polygon: None,
            })
            .collect();
        KiFootprint {
            name: "t".into(),
            pads,
            tracks: vec![],
            circles: vec![],
            arcs: vec![],
            texts: vec![],
            lines: vec![],
            model_3d: None,
        }
    }

    /// A square lead's corners around (x, y), below the board.
    fn lead(points: &mut Vec<[f64; 3]>, x: f64, y: f64) {
        for (dx, dy) in [(-0.3, -0.3), (0.3, -0.3), (-0.3, 0.3), (0.3, 0.3)] {
            points.push([x + dx, y + dy, -1.0]);
            points.push([x + dx, y + dy, -3.0]);
        }
    }

    #[test]
    fn leads_off_their_holes_are_moved_in() {
        // Nine D-sub pins 0.16 mm off, and two board locks whose split legs sit
        // off-centre in their big holes.
        let mut holes: Vec<(f64, f64, f64)> = (0..5)
            .map(|i| (-1.42, -5.52 + 2.76 * i as f64, 1.1))
            .collect();
        holes.extend((0..4).map(|i| (1.42, -4.14 + 2.76 * i as f64, 1.1)));
        holes.extend([(0.0, -12.5, 3.2), (0.0, 12.5, 3.2)]);
        let mut points = Vec::new();
        for &(x, y, d) in &holes {
            if d < 2.0 {
                lead(&mut points, x - 0.16, y);
            } else {
                lead(&mut points, x - 0.16, y - 0.5);
            }
        }
        let shift = leads_off_holes(&points, &hole_pads(&holes)).expect("a shift");
        assert!(
            (shift.0 - 0.16).abs() < 1e-6 && shift.1.abs() < 1e-6,
            "{shift:?}"
        );
    }

    #[test]
    fn kinked_leads_are_raised_out_of_the_board() {
        // A disc thermistor: leads through holes 5 mm apart, kinked 1.75 mm
        // sideways from z -1.4 to 0, the disc from 0.4 up.
        let holes = [(-2.5, 0.0, 0.9), (2.5, 0.0, 0.9)];
        let mut points = Vec::new();
        for &(x, _, _) in &holes {
            for z in [-5.0, -3.0, -1.5] {
                for (dx, dy) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                    points.push([x + dx, dy, z]);
                }
            }
            for (z, y) in [
                (-1.4, 0.6),
                (-1.0, 1.0),
                (-0.6, 1.75),
                (-0.2, 1.0),
                (0.0, 0.3),
            ] {
                points.push([x - 0.25, y, z]);
                points.push([x + 0.25, y, z]);
            }
        }
        for z in [0.4, 2.0, 5.0, 8.0, 10.0] {
            for (x, y) in [(-4.5, -3.0), (4.5, -3.0), (-4.5, 3.0), (4.5, 3.0)] {
                points.push([x, y, z]);
            }
        }
        let lift = lift_out_of_holes(&points, &hole_pads(&holes)).expect("a lift");
        assert!(lift > 1.4 && lift < 1.8, "lift {lift}");
        // The same leads under a body that sits on the board stay as they are.
        for (x, y) in [(-4.5, -3.0), (4.5, -3.0), (-4.5, 3.0), (4.5, 3.0)] {
            points.push([x, y, 0.0]);
        }
        assert_eq!(lift_out_of_holes(&points, &hole_pads(&holes)), None);
    }

    #[test]
    fn leads_in_their_holes_stay_put() {
        // A USB-C receptacle: sixteen pins in their holes, four shield tabs off
        // the middle of their slots by design.
        let mut holes: Vec<(f64, f64, f64)> = Vec::new();
        for row in [0.83, 2.18] {
            holes.extend((0..8).map(|i| (-2.98 + 0.85 * i as f64, row, 0.4)));
        }
        holes.extend([
            (-4.33, 1.2, 0.6),
            (4.33, 1.2, 0.6),
            (-4.33, -2.18, 0.6),
            (4.33, -2.18, 0.6),
        ]);
        let mut points = Vec::new();
        for &(x, y, d) in &holes {
            let off = if d > 0.5 { 0.7 } else { 0.02 };
            for (dx, dy) in [(-0.1, -0.07), (0.1, -0.07), (-0.1, 0.07), (0.1, 0.07)] {
                points.push([x + dx, y + off + dy, -1.0]);
            }
        }
        assert_eq!(leads_off_holes(&points, &hole_pads(&holes)), None);
    }

    #[test]
    fn lead_pitch_comes_from_neighbouring_pads() {
        let pads = [-0.975, -0.325, 0.325, 0.975]
            .iter()
            .enumerate()
            .map(|(i, y)| crate::kicad::KiPad {
                number: (i + 1).to_string(),
                pad_type: crate::kicad::PadType::Smd,
                shape: crate::kicad::PadShape::Rect,
                pos_x: -1.4 / 0.254,
                pos_y: *y / 0.254,
                size_x: 0.3 / 0.254,
                size_y: 0.8 / 0.254,
                rotation: 0.0,
                layers: vec!["F.Cu".into()],
                drill: None,
                polygon: None,
            })
            .collect();
        let fp = KiFootprint {
            name: "t".into(),
            pads,
            tracks: vec![],
            circles: vec![],
            arcs: vec![],
            texts: vec![],
            lines: vec![],
            model_3d: None,
        };
        assert_eq!(lead_pitch_mm(&fp), Some(0.65));
    }

    #[test]
    fn models_go_to_the_category_folder_of_a_sorted_library() {
        let root = std::env::temp_dir().join(format!("seex_sorted_{}", std::process::id()));
        for folder in [
            "01_Resistors",
            "02_Capacitors",
            "04_Diodes",
            "05_LEDs_Optoelectronics",
            "06_Transistors_Discretes",
            "07_ICs",
            "08_Crystals_Oscillators",
            "09_Connectors",
            "10_Switches_Relays",
            "13_Mechanical_Misc",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for (category, folder) in [
            ("Resistor_SMD", "01_Resistors"),
            ("Capacitor_Tantalum_SMD", "02_Capacitors"),
            ("Diode_SMD", "04_Diodes"),
            ("OptoDevice", "05_LEDs_Optoelectronics"),
            ("Package_TO_SOT_SMD", "06_Transistors_Discretes"),
            ("Package_BGA", "07_ICs"),
            ("Package_DFN_QFN", "07_ICs"),
            ("Crystal", "08_Crystals_Oscillators"),
            ("Connector", "09_Connectors"),
            ("Button_Switch_SMD", "10_Switches_Relays"),
            ("MountingEquipment", "13_Mechanical_Misc"),
        ] {
            assert_eq!(
                sorted_folder(&root, category),
                Some(root.join(folder)),
                "{category}"
            );
        }
        let _ = fs::remove_dir_all(&root);
        assert_eq!(sorted_folder(&root, "Connector"), None);
    }

    #[test]
    fn parts_go_into_numbered_category_libraries() {
        let root = std::env::temp_dir().join(format!("seex_olb_sorted_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let symbols = root.join("symbols");
        let models = root.join("3D_Models");
        fs::create_dir_all(&symbols).unwrap();
        for folder in [
            "01_Resistors",
            "03_Inductors_Transformers",
            "07_ICs",
            "13_Mechanical_Misc",
        ] {
            fs::create_dir_all(models.join(folder)).unwrap();
        }
        for olb in [
            "symbols.olb",
            "00_Title_Blocks.olb",
            "01_Resistors.olb",
            "04_Diodes.olb",
            "06_Transistors_Discretes.olb",
            "07_ICs.olb",
            "10_Switches_Relays.olb",
            "12_Audio_Sensors.olb",
            "13_Mechanical_Misc.olb",
        ] {
            fs::write(symbols.join(olb), b"x").unwrap();
        }
        let paths = CadencePaths {
            olb: Some(symbols.join("symbols.olb").to_string_lossy().to_string()),
            footprints: Some(root.join("footprints").to_string_lossy().to_string()),
            padstacks: None,
            models: Some(models.to_string_lossy().to_string()),
        };
        let mut layout = CadenceLayout::resolve(Path::new("/out"), "Lib", &paths);
        assert!(layout.sorts_symbols());
        let class = |category: &'static str, group: &'static str| PartClass {
            category,
            model_category: "Package_TO_SOT_SMD",
            group,
            prefix: "U".to_string(),
            from_catalog: true,
        };
        let goes_to = |layout: &CadenceLayout, category, group| {
            layout
                .olb_for(&class(category, group))
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string()
        };
        assert_eq!(
            goes_to(&layout, "Passive_R", "resistor"),
            "01_Resistors.olb"
        );
        assert_eq!(goes_to(&layout, "Discrete", "diode"), "04_Diodes.olb");
        assert_eq!(
            goes_to(&layout, "Discrete", "transistor"),
            "06_Transistors_Discretes.olb"
        );
        assert_eq!(goes_to(&layout, "IC_Power", "ic"), "07_ICs.olb");
        assert_eq!(
            goes_to(&layout, "Connector", "switch"),
            "10_Switches_Relays.olb"
        );
        assert_eq!(
            goes_to(&layout, "IC_Analog", "audio"),
            "12_Audio_Sensors.olb"
        );
        // No inductor library yet: a new one named after the 3D folder.
        assert_eq!(
            goes_to(&layout, "Passive_L", "inductor"),
            "03_Inductors_Transformers.olb"
        );
        // Neither a library nor a 3D folder of its kind: the misc library.
        assert_eq!(
            goes_to(&layout, "Frequency", "crystal"),
            "13_Mechanical_Misc.olb"
        );
        // Already-present parts are looked for in every library, the old one too.
        let candidates = layout.candidate_olbs();
        assert_eq!(candidates.len(), 9);
        assert!(candidates.contains(&symbols.join("symbols.olb")));
        assert!(candidates.contains(&symbols.join("07_ICs.olb")));
        // A category library picked on purpose takes every part.
        let mut picked = layout.clone();
        picked.olb = symbols.join("07_ICs.olb");
        assert!(!picked.sorts_symbols());
        assert_eq!(goes_to(&picked, "Passive_R", "resistor"), "07_ICs.olb");
        // So does a new library.
        layout.sort_symbols = false;
        assert_eq!(goes_to(&layout, "Passive_R", "resistor"), "symbols.olb");
        assert_eq!(layout.candidate_olbs(), vec![symbols.join("symbols.olb")]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn numbered_names_match_plural_words() {
        let names: Vec<(String, PathBuf)> = [
            "switches_relays",
            "power_fuses_batteries",
            "leds_optoelectronics",
            "crystals_oscillators",
        ]
        .iter()
        .map(|n| (n.to_string(), PathBuf::from(n)))
        .collect();
        let pick = |group| pick_numbered(&names, group).map(|p| p.to_string_lossy().to_string());
        assert_eq!(pick("switch").as_deref(), Some("switches_relays"));
        assert_eq!(pick("power").as_deref(), Some("power_fuses_batteries"));
        assert_eq!(pick("led").as_deref(), Some("leds_optoelectronics"));
        assert_eq!(pick("crystal").as_deref(), Some("crystals_oscillators"));
        assert_eq!(pick("ic"), None);
        assert_eq!(
            numbered_name(Path::new("07_ICs.olb")).as_deref(),
            Some("ics")
        );
        assert_eq!(numbered_name(Path::new("symbols.olb")), None);
        assert_eq!(numbered_name(Path::new("Cadence_User_Libs.olb")), None);
    }

    #[test]
    fn new_library_never_overwrites_an_existing_one() {
        let dir = std::env::temp_dir().join(format!("seex_fresh_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let olb = dir.join("symbols.olb");
        let _ = fs::remove_file(&olb);
        assert_eq!(fresh_library(&olb, "20261104_0710"), olb);
        fs::write(&olb, b"x").unwrap();
        let first = dir.join("symbols_20261104_0710.olb");
        assert_eq!(fresh_library(&olb, "20261104_0710"), first);
        fs::write(&first, b"x").unwrap();
        assert_eq!(
            fresh_library(&olb, "20261104_0710"),
            dir.join("symbols_20261104_0710_2.olb")
        );
        let routed = dir.join("{category}.olb");
        assert_eq!(fresh_library(&routed, "s"), dir.join("{category}_s.olb"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_name_and_export_dir_matter_only_when_paths_need_them() {
        let full = CadencePaths {
            olb: Some(r"E:\Libs\symbols\LIB_{category}\LIB_{category}.olb".into()),
            footprints: Some(r"E:\Libs\footprints".into()),
            padstacks: Some(r"E:\Libs\padstacks".into()),
            models: Some(r"E:\Libs\3D\{model_category}".into()),
        };
        assert!(!full.uses_library_name());
        assert!(!full.uses_export_dir());
        let empty_models = CadencePaths {
            models: None,
            ..full.clone()
        };
        assert!(empty_models.uses_library_name() && empty_models.uses_export_dir());
        let lib = CadencePaths {
            olb: Some(r"E:\Libs\{lib}.olb".into()),
            ..full.clone()
        };
        assert!(lib.uses_library_name() && !lib.uses_export_dir());
        let folder = CadencePaths {
            olb: Some(r"E:\Libs\symbols".into()),
            ..full.clone()
        };
        assert!(folder.uses_library_name());
        let relative = CadencePaths {
            footprints: Some("footprints".into()),
            ..full
        };
        assert!(relative.uses_export_dir() && !relative.uses_library_name());
    }

    #[test]
    fn default_layout_is_sanitized() {
        let layout = CadenceLayout::resolve(Path::new("out"), "My Lib!", &CadencePaths::default());
        assert_eq!(layout.name, "My_Lib");
        assert_eq!(layout.olb, Path::new("out/My_Lib_cadence/My_Lib.olb"));
        assert_eq!(
            layout.footprint_dir,
            Path::new("out/My_Lib_cadence/footprints")
        );
        assert_eq!(layout.padstack_dir, layout.footprint_dir);
        assert_eq!(layout.model_dir, Path::new("out/My_Lib_cadence/3d"));
    }

    #[test]
    fn custom_layout_paths() {
        let paths = CadencePaths {
            olb: Some("/lib/sch/Company.OLB".to_string()),
            footprints: Some("pcb/{lib}_psm".to_string()),
            padstacks: Some("  \"/lib/pads\"  ".to_string()),
            models: Some(String::new()),
        };
        let layout = CadenceLayout::resolve(Path::new("/out"), "Lib", &paths);
        assert_eq!(layout.olb, Path::new("/lib/sch/Company.OLB"));
        assert_eq!(olb_file_name(&layout.olb), "Company.OLB");
        assert_eq!(layout.footprint_dir, Path::new("/out/pcb/Lib_psm"));
        assert_eq!(layout.padstack_dir, Path::new("/lib/pads"));
        assert_eq!(layout.model_dir, Path::new("/out/Lib_cadence/3d"));

        // A folder for the symbol library gets <lib>.olb inside it.
        let folder = CadencePaths {
            olb: Some("/lib/sch".to_string()),
            ..CadencePaths::default()
        };
        let layout = CadenceLayout::resolve(Path::new("/out"), "Lib", &folder);
        assert_eq!(layout.olb, Path::new("/lib/sch/Lib.olb"));
        let symbol_only = CadenceExportOptions {
            symbol: true,
            ..CadenceExportOptions::default()
        };
        assert_eq!(
            layout.work_parent(&symbol_only, Path::new("/out")),
            Path::new("/lib/sch")
        );
    }

    #[test]
    fn category_routing_paths() {
        let paths = CadencePaths {
            olb: Some("/libs/symbols/LIB_{category}/LIB_{category}.olb".to_string()),
            footprints: Some("/libs/footprints".to_string()),
            padstacks: Some("/libs/padstacks".to_string()),
            models: Some("/libs/3D/{model_category}".to_string()),
        };
        let layout = CadenceLayout::resolve(Path::new("/out"), "Lib", &paths);
        assert!(layout.routes_symbols() && layout.routes_models());
        let class = PartClass {
            category: "IC_Power",
            model_category: "Package_TO_SOT_SMD",
            group: "ic",
            prefix: "U".to_string(),
            from_catalog: true,
        };
        assert_eq!(
            layout.olb_for(&class),
            Path::new("/libs/symbols/LIB_IC_Power/LIB_IC_Power.olb")
        );
        assert_eq!(
            layout.model_dir_for(&class),
            Path::new("/libs/3D/Package_TO_SOT_SMD")
        );
        assert_eq!(layout.candidate_olbs().len(), CATEGORIES.len());
        assert!(layout.candidate_olbs().contains(&PathBuf::from(
            "/libs/symbols/LIB_Passive_R/LIB_Passive_R.olb"
        )));
        let full = CadenceExportOptions {
            full: true,
            ..CadenceExportOptions::default()
        };
        assert_eq!(
            layout.work_parent(&full, Path::new("/out")),
            Path::new("/libs/footprints")
        );
        let symbols = CadenceExportOptions {
            symbol: true,
            ..CadenceExportOptions::default()
        };
        assert_eq!(
            layout.work_parent(&symbols, Path::new("/out")),
            Path::new("/out")
        );
    }

    #[test]
    fn refuses_library_open_in_capture() {
        let dir = std::env::temp_dir().join(format!("seex_lock_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let olb = dir.join("seexLib.olb");
        fs::write(&olb, "x").unwrap();
        assert!(ensure_not_open_in_capture(&olb).is_ok());
        fs::write(dir.join("SEEXLIB.OLBlck"), "x").unwrap();
        let err = ensure_not_open_in_capture(&olb).unwrap_err().to_string();
        assert!(err.contains("open in OrCAD Capture"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_part_number_from_titles() {
        assert_eq!(strip_lcsc_suffix("BAT54WS_C466657", "C466657"), "BAT54WS");
        assert_eq!(strip_lcsc_suffix("SI2301_c727151", "C727151"), "SI2301");
        assert_eq!(strip_lcsc_suffix("LTH7R/4054", "C2913899"), "LTH7R/4054");
        assert_eq!(strip_lcsc_suffix("C466657", "C466657"), "C466657");
    }

    #[test]
    fn designator_prefix_from_easyeda() {
        assert_eq!(designator_prefix("R?").as_deref(), Some("R"));
        assert_eq!(designator_prefix(" U1 ").as_deref(), Some("U"));
        assert_eq!(designator_prefix("LED?").as_deref(), Some("LED"));
        assert_eq!(designator_prefix(""), None);
        assert_eq!(designator_prefix("?"), None);
    }

    #[test]
    fn pin_labels_follow_easyeda() {
        let component = |pins: &[&str]| crate::easyeda::ComponentData {
            lcsc_id: "C1".into(),
            title: "x".into(),
            designator: "R?".into(),
            description: String::new(),
            data_str: pins.iter().map(|p| p.to_string()).collect(),
            bbox_x: 0.0,
            bbox_y: 0.0,
            symbol_parts: vec![],
            package_detail: vec![],
            package_bbox_x: 0.0,
            package_bbox_y: 0.0,
            model_3d: None,
            manufacturer: String::new(),
            datasheet: String::new(),
            jlc_id: String::new(),
            package: String::new(),
            value: String::new(),
        };
        // C25804 (resistor): names and numbers hidden.
        let resistor = component(&[
            "P~show~1~2~40~0~0~rep2~0^^40~0^^M 40 -0 h-10~#000000^^0~25~3~0~2~end~~~#000000^^0~35~-1~0~2~start~~~#000000^^0~33~0^^0~M 30 -3 L 27 0 L 30 3",
            "R~10~-4~~~20~8~#880000~1~0~none~rep4~0",
        ]);
        assert_eq!(
            pin_labels(&resistor),
            PinLabels {
                names: false,
                numbers: false
            }
        );
        // C8734 (MCU): both shown.
        let mcu = component(&[
            "P~show~0~1~315~185~180~gge41~0^^315~185^^M315,185h10~#880000^^1~328.7~189~0~VBAT~start~~~#0000FF^^1~324.5~184~0~1~end~~~#0000FF^^0~322~185^^0~M 325 188 L 328 185 L 325 182",
        ]);
        assert_eq!(pin_labels(&mcu), PinLabels::default());
        assert_eq!(pin_labels(&component(&[])), PinLabels::default());
    }

    #[test]
    fn rejects_empty_target_selection() {
        let options = CadenceBatchOptions {
            ids: vec!["C1".to_string()],
            output: PathBuf::from("out"),
            library_name: "Lib".to_string(),
            export: CadenceExportOptions::default(),
            english_metadata: false,
            parallel: 1,
            continue_on_error: false,
            progress: None,
            cadence_root: None,
            allegro_product: None,
            paths: CadencePaths::default(),
            custom: Default::default(),
        };
        let err = validate_options(&options).unwrap_err().to_string();
        assert!(err.contains("at least one Cadence export target"));
    }

    #[test]
    fn work_dir_is_removed_on_drop() {
        let root = std::env::temp_dir().join(format!("seex_work_test_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = {
            let work = WorkDir::create(&root).unwrap();
            fs::write(work.path().join("parts.xml"), "x").unwrap();
            fs::create_dir_all(work.path().join("footprints/a")).unwrap();
            fs::write(work.path().join("footprints/a/allegro.jrl"), "x").unwrap();
            work.path().to_path_buf()
        };
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_only_components_already_complete() {
        let mut existing = Existing::default();
        existing
            .parts
            .insert("C7950".to_string(), "soic8_4p9x3p9".to_string());
        existing.footprints.insert("soic8_4p9x3p9".to_string());
        let full = CadenceExportOptions {
            full: true,
            ..CadenceExportOptions::default()
        };
        let no_3d = CadenceExportOptions {
            symbol: true,
            footprint: true,
            ..CadenceExportOptions::default()
        };
        assert!(
            !is_complete(&existing, "C7950", &full),
            "3D model still missing"
        );
        assert!(is_complete(&existing, "C7950", &no_3d));
        assert!(!is_complete(&existing, "C25804", &no_3d));
        existing.models.insert("soic8_4p9x3p9".to_string());
        assert!(is_complete(&existing, "C7950", &full));
    }

    #[test]
    fn file_stems_are_lower_case() {
        let root = std::env::temp_dir().join(format!("seex_stems_test_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("R0402.psm"), "x").unwrap();
        fs::write(root.join("r0402.dra"), "x").unwrap();
        let stems = file_stems(&root, "psm");
        assert_eq!(stems.len(), 1);
        assert!(stems.contains("r0402"));
        let _ = fs::remove_dir_all(&root);
    }
}
