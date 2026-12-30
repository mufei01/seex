//! Altium Designer `.SchLib` 格式版本。
//!
//! 原理图库的 major 格式长期都是 "Version 5.0"，真正区分新旧的是文件头里的
//! `MinorVersion`，以及随之变化的文本记录和文件头字段。用真实库验证：
//!
//! * `MinorVersion = 1`：**Altium Designer 8 – 15**（2009、2011、2015 年写出的
//!   库都是它）。文件头没有顶层 `UNIQUEID`，文本记录只用 ANSI 文本、没有
//!   `%UTF8%` 伴随参数；记录里带 `INDEXINSHEET`、不带 `AllPinCount`。
//!   无 `MinorVersion` 的更早期库按这一档处理，其中极早期引脚记录原样保留。
//! * `MinorVersion = 2`：**Altium Designer 16 及以后**（AD16 的库已验证是
//!   `MINORVERSION=2` + `%UTF8%` 伴随参数 + 顶层 `UNIQUEID`）。AD18/21 的新版
//!   只在此基础上增加了少量可选参数（如 `AllPinCount`）和参数名大小写差异，
//!   两者能互相读取，所以同一个档位就能覆盖 AD16 和更新版本。
//!
//! 另外，所有 AD8 – AD17 时代真实文件的二进制引脚记录在偏移 13 都是 `1`
//! （altium-format 等第三方解析器把它记作未知字节；较新的 AD 才出现 `0`）。
//! seex 过去写的是 `0`；对旧版 AD 这可能是未知/非法值，因此导出与转换都会
//! 把它规范为 `1`。AD16 真实文件还使用大写参数名、不带 `SystemFont`，
//! 本模块写出的新旧两档也遵循这些约定，以最大限度贴近目标版本原生产物。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use cfb::CompoundFile;

use super::merge::{self};
use crate::error::{AppError, Result};

/// `FileHeader` 流里 `HEADER` 参数的值（所有受支持的 SchLib 都相同）。
pub const SCHLIB_HEADER: &str =
    "Protel for Windows - Schematic Library Editor Binary File Version 5.0";

/// 导出的 `.SchLib` 应使用的 Altium 格式代际。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum AdLibVersion {
    /// Altium Designer 8 – 15：SchLib 5.0, MinorVersion 1（无 UTF-8 参数）。
    Legacy,
    /// Altium Designer 16 及以后：SchLib 5.0, MinorVersion 2（带 `%UTF8%` 参数）。
    #[default]
    Modern,
}

impl AdLibVersion {
    /// 按界面/配置中的写法列出：旧版在前，保持按钮顺序稳定。
    pub const ALL: [Self; 2] = [Self::Legacy, Self::Modern];

    /// 配置里保存的稳定标识。
    pub fn id(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Modern => "modern",
        }
    }

    /// 解析配置里的标识；未知值回落到当前默认（新版），与旧配置的行为一致。
    pub fn from_id(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "legacy" | "old" | "ad8" | "ad9" | "ad10" | "ad11" | "ad12" | "ad13" | "ad14"
            | "ad15" | "minor1" | "v1" => Self::Legacy,
            "modern" | "new" | "ad16" | "ad17" | "ad18" | "ad19" | "ad20" | "ad21" | "ad22"
            | "ad23" | "ad24" | "ad25" | "minor2" | "v2" | "" => Self::Modern,
            _ => Self::Modern,
        }
    }

    /// 文件头里的 `MinorVersion` 值。
    pub fn minor_version(self) -> u32 {
        match self {
            Self::Legacy => 1,
            Self::Modern => 2,
        }
    }

    /// 输出文件名里用来区分版本的后缀。
    pub fn filename_tag(self) -> &'static str {
        match self {
            Self::Legacy => "AD8-15",
            Self::Modern => "AD16+",
        }
    }

    /// 英文提示文本；页面本身的按钮文字由 `locale` 提供。
    pub fn label(self) -> &'static str {
        match self {
            Self::Legacy => "AD 8 - 15 (legacy format)",
            Self::Modern => "AD 16+ (current format)",
        }
    }
}

/// 一个 `.SchLib` 的版本识别结果。
#[derive(Clone, Debug)]
pub struct SchlibVersionInfo {
    /// 用来判断兼容性的格式代际。
    pub version: AdLibVersion,
    /// `HEADER` 参数的完整值。
    pub header: String,
    /// 从 `HEADER` 里取出的格式版本，如 `5.0`。
    pub format_version: String,
    /// 文件头里的 `MinorVersion`；极早期文件可能没有这个参数。
    pub minor_version: Option<u32>,
    /// 文件头 `COMPCOUNT` 对应的元件数。
    pub component_count: usize,
    /// 记录里是否带有 `%UTF8%` 伴随参数（AD16+ 的写法）。
    pub has_utf8_parameters: bool,
    /// 是否遇到无法识别的引脚记录布局（这种文件不能做版本转换）。
    pub unknown_pin_layout: bool,
}

impl SchlibVersionInfo {
    /// 形如 `5.0 / MinorVersion 1` 的简短描述，供界面显示。
    pub fn format_summary(&self) -> String {
        match self.minor_version {
            Some(minor) => format!("{} / MinorVersion {minor}", self.format_version),
            None => format!("{} / MinorVersion 未标注", self.format_version),
        }
    }
}

/// 一次版本转换的结果。
#[derive(Clone, Debug)]
pub struct ConversionReport {
    pub source: AdLibVersion,
    pub source_minor_version: Option<u32>,
    pub target: AdLibVersion,
    pub components: usize,
    /// 记录内容实际发生变化（引脚重排/参数去 UTF-8）的元件数。
    pub changed_components: usize,
}

// ---------------------------------------------------------------------------
// 识别
// ---------------------------------------------------------------------------

/// 打开一个 `.SchLib`，读出它的格式版本以及判断所需的特征。
pub fn detect_schlib(path: &Path) -> Result<SchlibVersionInfo> {
    let file = File::open(path)
        .map_err(|error| AppError::Other(format!("无法打开 {}：{error}", path.display())))?;
    let mut compound = CompoundFile::open(file).map_err(|error| {
        AppError::Other(format!(
            "不是有效的 Altium 库文件（{}）：{error}",
            path.display()
        ))
    })?;
    if !compound.exists("/FileHeader") {
        if compound.exists("/Library/Header") {
            return Err(AppError::Other(format!(
                "{} 是 PcbLib 封装库。封装库格式在各 AD 版本间通用，版本转换只用于原理图库（.SchLib）。",
                path.display()
            )));
        }
        return Err(AppError::Other(format!(
            "{} 不是 Altium 原理图库：缺少 FileHeader",
            path.display()
        )));
    }
    let header_bytes = read_stream(&mut compound, "/FileHeader")?;
    // A PcbLib also has a FileHeader stream: its only content is the
    // length-prefixed "PCB 6.0 Binary Library File" version text.
    if let Ok((0, payload)) = read_block(&header_bytes, 0, "FileHeader")
        && payload
            .get(1..)
            .is_some_and(|text| text.starts_with(b"PCB "))
    {
        return Err(AppError::Other(format!(
            "{} 是 PcbLib 封装库。封装库格式在各 AD 版本间通用，版本转换只用于原理图库（.SchLib）。",
            path.display()
        )));
    }
    let (header, minor_version) = parse_file_header(&header_bytes)?;
    let format_version = header
        .split("Version ")
        .nth(1)
        .map(|value| value.trim().to_string())
        .unwrap_or_default();

    let records = merge::read_schlib_records(path)?;
    let mut has_utf8_parameters = false;
    for record in &records {
        has_utf8_parameters |= component_has_utf8_parameters(&record.data)?;
    }

    let version = match minor_version {
        Some(2..) => AdLibVersion::Modern,
        Some(1) => AdLibVersion::Legacy,
        _ => {
            if has_utf8_parameters {
                AdLibVersion::Modern
            } else {
                AdLibVersion::Legacy
            }
        }
    };
    // Only pin records that do not parse in the layout implied by the minor
    // version block conversion. Extremely old (pre-MinorVersion) pin records
    // are readable by other AD versions and travel through untouched.
    let unknown_pin_layout = records
        .iter()
        .any(|record| !pins_compatible(&record.data, version));

    Ok(SchlibVersionInfo {
        version,
        header,
        format_version,
        minor_version,
        component_count: records.len(),
        has_utf8_parameters,
        unknown_pin_layout,
    })
}

/// 读完整个 `FileHeader` 流并解析出 `HEADER` 与 `MINORVERSION`。
fn parse_file_header(header: &[u8]) -> Result<(String, Option<u32>)> {
    let pairs = first_text_block_pairs(header, "SchLib file header")?;
    let mut header_value = None;
    let mut minor_version = None;
    for (key, value) in pairs {
        if key.eq_ignore_ascii_case("HEADER") {
            header_value = Some(value);
        } else if key.eq_ignore_ascii_case("MINORVERSION") {
            minor_version = value.trim().parse::<u32>().ok();
        }
    }
    let header_value = header_value
        .ok_or_else(|| AppError::Other("不是 Altium 原理图库：HEADER 参数缺失".to_string()))?;
    if !header_value.contains("Schematic Library Editor Binary File") {
        return Err(AppError::Other(format!(
            "不是受支持的 Altium 原理图库（HEADER={header_value}）"
        )));
    }
    Ok((header_value, minor_version))
}

/// 读 `.SchLib` 的 `FileHeader` 里第一个文本块；参数值按单字节编码解释。
fn first_text_block_pairs(data: &[u8], label: &str) -> Result<Vec<(String, String)>> {
    let (flags, payload) = read_block(data, 0, label)?;
    if flags != 0 {
        return Err(AppError::Other(format!("{label} 的起始块不是文本参数块")));
    }
    let end = payload
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(payload.len());
    let text: String = payload[..end]
        .iter()
        .map(|byte| char::from(*byte))
        .collect();
    let mut pairs = Vec::new();
    for segment in text.split('|').filter(|segment| !segment.is_empty()) {
        let Some((key, value)) = segment.split_once('=') else {
            continue;
        };
        pairs.push((key.to_string(), value.to_string()));
    }
    Ok(pairs)
}

fn read_stream(compound: &mut CompoundFile<File>, path: &str) -> Result<Vec<u8>> {
    let mut stream = compound.open_stream(path)?;
    let mut data = Vec::new();
    stream.read_to_end(&mut data)?;
    Ok(data)
}

// ---------------------------------------------------------------------------
// 转换
// ---------------------------------------------------------------------------

/// 把一个 `.SchLib` 转换到目标版本，写出到 `output`。
///
/// 元件名称、图形、参数、模型链接全部保留；变化的是文件头、文本记录里的
/// `%UTF8%` 伴随参数，以及二进制引脚记录的布局。
pub fn convert_schlib_file(
    input: &Path,
    output: &Path,
    target: AdLibVersion,
) -> Result<ConversionReport> {
    let info = detect_schlib(input)?;
    if info.unknown_pin_layout {
        return Err(AppError::Other(format!(
            "{} 含有无法识别的引脚记录（可能是极早期的 SchLib 格式），不能安全转换。",
            input.display()
        )));
    }
    let mut records = merge::read_schlib_records(input)?;
    let mut changed_components = 0usize;
    for record in &mut records {
        // The layout of a record follows the library's own MinorVersion; it is
        // carried on the record by `read_schlib_records`.
        let (data, changed) = reencode_component_data(&record.data, record.data_version, target)?;
        if changed {
            changed_components += 1;
            record.data = data;
        }
        record.data_version = target;
    }
    merge::write_schlib_records_with_version(&records, output, target)?;
    Ok(ConversionReport {
        source: info.version,
        source_minor_version: info.minor_version,
        target,
        components: records.len(),
        changed_components,
    })
}

/// 一个元件里是否有 `%UTF8%` 伴随参数。
fn component_has_utf8_parameters(data: &[u8]) -> Result<bool> {
    let mut offset = 0usize;
    while offset < data.len() {
        let (flags, payload) = read_block(data, offset, "SchLib component data")?;
        offset += 4 + payload.len();
        if flags == 0 {
            let text = &payload[..payload
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(payload.len())];
            if contains_utf8_companion(text) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// 元件里的所有引脚记录是否都能按 `version` 的布局解析。
///
/// 旧版文件里还可能夹着更早期（没有 `MinorVersion` 时代）的引脚记录；
/// 它们能被新旧 AD 直接读取，转换时原样保留，所以不算“无法识别”。
fn pins_compatible(data: &[u8], version: AdLibVersion) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let Ok((flags, payload)) = read_block(data, offset, "SchLib component data") else {
            return false;
        };
        offset += 4 + payload.len();
        if flags != 1 {
            continue;
        }
        let _ = version;
        let ok = pin_strings(payload).is_some();
        if !ok && !ancient_pin_ok(payload) {
            return false;
        }
    }
    true
}

/// 把元件的 `Data` 流规范化到 `to` 版本。
///
/// 返回 `(新数据, 是否有内容变化)`。无论目标版本是否与来源相同都会处理：
///
/// - 引脚记录偏移 13 的未知标志统一写 `1`；
/// - 实现/模型记录（44–48）补全 `OWNERINDEX`（0 起始的 Data 记录下标），
///   删除旧版 seex 写出的无主 `RECORD=47` 映射，并把
///   `MODELDATAFILEKINDn` / `MODELDATAFILEENTITYn` 重新编号为从 0 开始；
/// - `RECORD=1` 补 `INDEXINSHEET=-1`、去掉更新版本才有的 `AllPinCount`；
/// - 设计器/参数记录把误写在 `_FRAC` 字段里的坐标迁回整数坐标并补
///   `INDEXINSHEET`；
/// - 目标为旧版时去掉 `%UTF8%` 伴随参数。
///
/// 更早期的引脚记录不匹配任何一种已知布局，原样保留。
pub(crate) fn reencode_component_data(
    data: &[u8],
    from: AdLibVersion,
    to: AdLibVersion,
) -> Result<(Vec<u8>, bool)> {
    let mut blocks: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let header = read_u32(data, offset)
            .ok_or_else(|| AppError::Other("SchLib 元件数据被截断（块头不完整）".to_string()))?;
        let flags = (header >> 24) as u8;
        let len = (header & 0x00FF_FFFF) as usize;
        offset += 4;
        if offset + len > data.len() {
            return Err(AppError::Other(
                "SchLib 元件数据被截断（块内容不完整）".to_string(),
            ));
        }
        blocks.push((flags, data[offset..offset + len].to_vec()));
        offset += len;
    }

    let mut out = Vec::with_capacity(data.len());
    // OWNERINDEX values are 0-based record positions inside the component
    // Data stream, counted after the bogus records have been dropped.
    let mut output_index = 0usize;
    let mut implementation_list_index: Option<usize> = None;
    let mut implementation_index: Option<usize> = None;

    for (flags, payload) in blocks {
        let new_payload = match flags {
            0 => {
                let mut segments = parse_text_segments(&payload);
                let record = record_number(&segments);
                if record == Some(47) && !has_segment(&segments, b"OWNERINDEX") {
                    // The old seex writer emitted ownerless RECORD=47 pin
                    // mappings for every footprint model. AD 16 dereferences
                    // their owner while opening the symbol; authentic files
                    // never contain them without OWNERINDEX.
                    continue;
                }
                convert_text_encoding(&mut segments, from, to);
                match record {
                    Some(1) => {
                        remove_segment(&mut segments, b"ALLPINCOUNT");
                        ensure_segment(&mut segments, b"INDEXINSHEET", b"-1");
                    }
                    Some(34) => {
                        ensure_segment(&mut segments, b"INDEXINSHEET", b"-1");
                        promote_fraction_only_location(&mut segments);
                    }
                    Some(41) => {
                        if segment_named(&segments, b"NAME", b"Comment") {
                            ensure_segment(&mut segments, b"INDEXINSHEET", b"-1");
                        }
                        promote_fraction_only_location(&mut segments);
                    }
                    Some(44) => {
                        implementation_list_index = Some(output_index);
                    }
                    Some(45) => {
                        if let Some(index) = implementation_list_index {
                            let index = index.to_string();
                            ensure_segment(&mut segments, b"OWNERINDEX", index.as_bytes());
                        }
                        ensure_segment(&mut segments, b"INDEXINSHEET", b"-1");
                        renumber_model_data_files(&mut segments);
                        implementation_index = Some(output_index);
                    }
                    Some(46) | Some(48) => {
                        if let Some(index) = implementation_index {
                            let index = index.to_string();
                            ensure_segment(&mut segments, b"OWNERINDEX", index.as_bytes());
                        }
                    }
                    _ => {}
                }
                output_index += 1;
                serialize_text_segments(&segments)
            }
            1 => {
                output_index += 1;
                convert_pin_block(&payload, from, to).unwrap_or(payload)
            }
            _ => {
                output_index += 1;
                payload
            }
        };
        let word = ((flags as u32) << 24) | new_payload.len() as u32;
        out.extend_from_slice(&word.to_le_bytes());
        out.extend_from_slice(&new_payload);
    }
    let changed = out != data;
    Ok((out, changed))
}

fn parse_text_segments(payload: &[u8]) -> Vec<Vec<u8>> {
    let end = payload
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(payload.len());
    payload[..end]
        .split(|byte| *byte == b'|')
        .filter(|segment| !segment.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

fn serialize_text_segments(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for segment in segments {
        out.push(b'|');
        out.extend_from_slice(segment);
    }
    out.push(0);
    out
}

/// Convert the text encoding of a record between the two library generations.
///
/// * MinorVersion 1 libraries (AD 8 - 15 on Chinese Windows) store text in the
///   ANSI code page — GBK for Chinese. seex used to escape every non-Latin-1
///   character as `&#NNNN;`, which old AD displays literally, so modern values
///   are transcoded to GBK when writing a legacy library.
/// * MinorVersion 2 libraries (AD 16+) store the real text in `%UTF8%KEY=…`
///   companions. When a legacy library is converted to the newer generation,
///   the GBK / entity-escaped values are decoded and the UTF-8 companion is
///   created, so converting also fixes the mojibake seen after the conversion.
fn convert_text_encoding(segments: &mut Vec<Vec<u8>>, from: AdLibVersion, to: AdLibVersion) {
    match (from, to) {
        (AdLibVersion::Modern, AdLibVersion::Modern) => {
            // Older converters produced MinorVersion 2 files that kept the
            // entity-escaped ANSI text but no `%UTF8%` companion, so AD16+ had
            // nothing readable to show. Repair those records here so running
            // the converter again also fixes such a file.
            let companion_keys: Vec<Vec<u8>> = segments
                .iter()
                .filter_map(|segment| segment_key(segment.as_slice()))
                .filter(|key| is_utf8_companion_key(key))
                .map(ascii_upper)
                .filter_map(|key| key.strip_prefix(b"%UTF8%").map(<[u8]>::to_vec))
                .collect();
            let mut out = Vec::with_capacity(segments.len());
            for segment in segments.drain(..) {
                if segment_key(&segment).is_some_and(is_utf8_companion_key) {
                    out.push(segment);
                    continue;
                }
                let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                    out.push(segment);
                    continue;
                };
                let key = &segment[..equals];
                let value = &segment[equals + 1..];
                let has_companion = companion_keys
                    .iter()
                    .any(|companion_key| *companion_key == ascii_upper(key));
                if has_companion || !value.windows(2).any(|pair| pair == b"&#") {
                    out.push(segment);
                    continue;
                }
                let text = decode_ansi_value(value);
                let (ansi, needs_companion) = encode_windows1252_entities(&text);
                if needs_companion {
                    let mut companion = b"%UTF8%".to_vec();
                    companion.extend_from_slice(key);
                    companion.push(b'=');
                    companion.extend_from_slice(text.as_bytes());
                    out.push(companion);
                }
                let mut replacement = key.to_vec();
                replacement.push(b'=');
                replacement.extend_from_slice(&ansi);
                out.push(replacement);
            }
            *segments = out;
        }
        (AdLibVersion::Legacy, AdLibVersion::Legacy) => {
            // A legacy file already holds its text in the target encoding.
            // Only values left entity-escaped by older seex builds are
            // rewritten as GBK; GBK / Windows-1252 bytes travel untouched.
            segments.retain(|segment| !segment_key(segment).is_some_and(is_utf8_companion_key));
            for segment in segments.iter_mut() {
                let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                    continue;
                };
                let value = &segment[equals + 1..];
                if !value.windows(2).any(|pair| pair == b"&#") {
                    continue;
                }
                let decoded = decode_ansi_value(value);
                let encoded = encode_gbk_entities(&decoded);
                let mut replacement = segment[..equals + 1].to_vec();
                replacement.extend_from_slice(&encoded);
                *segment = replacement;
            }
        }
        (AdLibVersion::Modern, AdLibVersion::Legacy) => {
            let mut companions: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut primaries: Vec<Vec<u8>> = Vec::new();
            for segment in segments.drain(..) {
                if segment_key(&segment).is_some_and(is_utf8_companion_key) {
                    let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                        continue;
                    };
                    let key = ascii_upper(&segment[b"%UTF8%".len()..equals]);
                    companions.push((key, segment[equals + 1..].to_vec()));
                } else {
                    primaries.push(segment);
                }
            }
            for segment in primaries {
                let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                    segments.push(segment);
                    continue;
                };
                let key = &segment[..equals];
                let value = &segment[equals + 1..];
                let text = match take_companion(&mut companions, key) {
                    Some(utf8) => String::from_utf8_lossy(&utf8).into_owned(),
                    None => decode_ansi_value(value),
                };
                let mut replacement = key.to_vec();
                replacement.push(b'=');
                replacement.extend_from_slice(&encode_gbk_entities(&text));
                segments.push(replacement);
            }
        }
        (AdLibVersion::Legacy, AdLibVersion::Modern) => {
            let mut primaries: Vec<Vec<u8>> = Vec::new();
            for segment in segments.drain(..) {
                if segment_key(&segment).is_some_and(is_utf8_companion_key) {
                    continue;
                }
                primaries.push(segment);
            }
            for segment in primaries {
                let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                    segments.push(segment);
                    continue;
                };
                let key = &segment[..equals];
                let text = decode_ansi_value(&segment[equals + 1..]);
                let (ansi, needs_companion) = encode_windows1252_entities(&text);
                if needs_companion {
                    let mut companion = b"%UTF8%".to_vec();
                    companion.extend_from_slice(key);
                    companion.push(b'=');
                    companion.extend_from_slice(text.as_bytes());
                    segments.push(companion);
                }
                let mut replacement = key.to_vec();
                replacement.push(b'=');
                replacement.extend_from_slice(&ansi);
                segments.push(replacement);
            }
        }
    }
}

fn ascii_upper(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(u8::to_ascii_uppercase).collect()
}

fn take_companion(companions: &mut Vec<(Vec<u8>, Vec<u8>)>, key: &[u8]) -> Option<Vec<u8>> {
    let upper = ascii_upper(key);
    let index = companions
        .iter()
        .position(|(companion_key, _)| *companion_key == upper)?;
    Some(companions.remove(index).1)
}

/// Decode an ANSI text value from a library: Windows-1252, GBK bytes from
/// Chinese Windows (repaired from their Windows-1252 mis-decoding), and the
/// decimal `&#NNNN;` entities older tools use for unmappable characters.
pub(crate) fn decode_ansi_value(bytes: &[u8]) -> String {
    let (text, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
    let repaired = crate::util::repair_misdecoded_gbk_text(&text);
    decode_numeric_entities(&repaired)
}

/// Decode decimal (`&#12345;`) and hexadecimal (`&#x1F600;`) character
/// references. Anything that is not a valid reference is kept as it was.
pub(crate) fn decode_numeric_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find("&#") {
        out.push_str(&rest[..position]);
        let after = &rest[position + 2..];
        let (radix, digits) =
            if let Some(hex) = after.strip_prefix('x').or_else(|| after.strip_prefix('X')) {
                (16, hex)
            } else {
                (10, after)
            };
        let end = digits
            .find(|character: char| !character.is_digit(radix))
            .unwrap_or(digits.len());
        let parsed = if end > 0 {
            u32::from_str_radix(&digits[..end], radix)
                .ok()
                .and_then(char::from_u32)
                .filter(|_| digits[end..].starts_with(';'))
        } else {
            None
        };
        if let Some(character) = parsed {
            out.push(character);
            rest = &digits[end + 1..];
        } else {
            out.push('&');
            rest = &rest[position + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Encode a value for a MinorVersion 1 library: GBK (the ANSI code page of
/// Chinese Windows), with numeric entities only for characters GBK cannot
/// represent.
pub(crate) fn encode_gbk_entities(text: &str) -> Vec<u8> {
    let sanitized = text.replace('\0', "?");
    let (bytes, _, _) = encoding_rs::GBK.encode(&sanitized);
    bytes.into_owned()
}

/// Encode a value as Windows-1252 with numeric entities for anything outside
/// it, which is how Altium writes the ANSI fallback of newer records. Returns
/// whether a `%UTF8%` companion is needed.
fn encode_windows1252_entities(text: &str) -> (Vec<u8>, bool) {
    let sanitized = text.replace('\0', "?");
    let (bytes, _, had_errors) = encoding_rs::WINDOWS_1252.encode(&sanitized);
    (bytes.into_owned(), had_errors)
}

fn has_segment(segments: &[Vec<u8>], key: &[u8]) -> bool {
    segments
        .iter()
        .any(|segment| segment_key(segment).is_some_and(|name| name.eq_ignore_ascii_case(key)))
}

fn record_number(segments: &[Vec<u8>]) -> Option<u32> {
    let value = segments
        .iter()
        .find_map(|segment| segment_value(segment, b"RECORD"))?;
    std::str::from_utf8(value).ok()?.trim().parse().ok()
}

fn remove_segment(segments: &mut Vec<Vec<u8>>, key: &[u8]) {
    segments
        .retain(|segment| !segment_key(segment).is_some_and(|name| name.eq_ignore_ascii_case(key)));
}

fn ensure_segment(segments: &mut Vec<Vec<u8>>, key: &[u8], value: &[u8]) {
    if !has_segment(segments, key) {
        let mut segment = key.to_vec();
        segment.push(b'=');
        segment.extend_from_slice(value);
        segments.push(segment);
    }
}

fn segment_named(segments: &[Vec<u8>], key: &[u8], value: &[u8]) -> bool {
    segments.iter().any(|segment| {
        segment_value(segment, key).is_some_and(|found| found.eq_ignore_ascii_case(value))
    })
}

/// seex 以前把定位文本的坐标值写进了 `_FRAC` 字段（例如 `LOCATION.X_FRAC=-5`），
/// 真实 AD 库写的是整数部分 `LOCATION.X=-5`。只在整数部分缺失时迁移。
fn promote_fraction_only_location(segments: &mut [Vec<u8>]) {
    for (fractional, integer) in [
        (b"LOCATION.X_FRAC".as_slice(), b"LOCATION.X".as_slice()),
        (b"LOCATION.Y_FRAC".as_slice(), b"LOCATION.Y".as_slice()),
    ] {
        if has_segment(segments, integer) {
            continue;
        }
        for segment in segments.iter_mut() {
            let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                continue;
            };
            if segment[..equals].eq_ignore_ascii_case(fractional) {
                let value = segment[equals + 1..].to_vec();
                let mut replacement = integer.to_vec();
                replacement.push(b'=');
                replacement.extend_from_slice(&value);
                *segment = replacement;
                break;
            }
        }
    }
}

/// 把 `MODELDATAFILEKINDn` / `MODELDATAFILEENTITYn` 重新编号为 0, 1, …。
/// 真实 AD 库从 0 开始，旧 seex 写的是 1 开始。
fn renumber_model_data_files(segments: &mut [Vec<u8>]) {
    for prefix in [
        b"MODELDATAFILEKIND".as_slice(),
        b"MODELDATAFILEENTITY".as_slice(),
    ] {
        let mut next = 0usize;
        for segment in segments.iter_mut() {
            let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                continue;
            };
            let key = &segment[..equals];
            let matches_prefix = key.len() > prefix.len()
                && key[..prefix.len()].eq_ignore_ascii_case(prefix)
                && key[prefix.len()..].iter().all(u8::is_ascii_digit);
            if !matches_prefix {
                continue;
            }
            let value = segment[equals + 1..].to_vec();
            let mut replacement = prefix.to_vec();
            replacement.extend_from_slice(next.to_string().as_bytes());
            replacement.push(b'=');
            replacement.extend_from_slice(&value);
            *segment = replacement;
            next += 1;
        }
    }
}

fn segment_key(segment: &[u8]) -> Option<&[u8]> {
    let equals = segment.iter().position(|byte| *byte == b'=')?;
    Some(&segment[..equals])
}

fn segment_value<'a>(segment: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let equals = segment.iter().position(|byte| *byte == b'=')?;
    segment[..equals]
        .eq_ignore_ascii_case(key)
        .then_some(&segment[equals + 1..])
}

fn is_utf8_companion_key(key: &[u8]) -> bool {
    key.len() >= b"%UTF8%".len() && key[..b"%UTF8%".len()].eq_ignore_ascii_case(b"%UTF8%")
}

/// 文本块里是否有 `%UTF8%` 键。
fn contains_utf8_companion(text: &[u8]) -> bool {
    text.split(|byte| *byte == b'|')
        .any(|segment| segment_key(segment).is_some_and(is_utf8_companion_key))
}

/// 常规二进制引脚记录（MinorVersion 1 与 2 相同）：26 字节固定头之后是
/// Pascal 字符串，依次是 `名称 / 编号 / SwapIdGroup / Part|&|Sequence / 默认值`。
///
/// 固定头来自 altium-format 的布局：i32(2)、u8、i16(owner part)、u8(display
/// mode)、4 个符号字节、Pascal 描述串、u8（偏移 13 的未知标志）、电气类型、
/// 引脚 conglomerate、i16 长度、i16 X、i16 Y、i32 颜色。
fn pin_strings(payload: &[u8]) -> Option<Vec<Vec<u8>>> {
    if payload.len() < 27 {
        return None;
    }
    let strings = parse_pascal_strings(payload, 26)?;
    (strings.len() >= 3).then_some(strings)
}

/// 更早期（没有 `MinorVersion` 时代）的引脚记录：名称和编号紧跟在 12 字节
/// 固定头之后，之后才是 conglomerate、长度、坐标、颜色和其余字符串。
fn ancient_pin_ok(payload: &[u8]) -> bool {
    let mut offset = 12usize;
    for _ in 0..2 {
        let Some(&len) = payload.get(offset) else {
            return false;
        };
        offset += 1 + len as usize;
        if offset > payload.len() {
            return false;
        }
    }
    // conglomerate(1) + 长度(2) + X(2) + Y(2) + 颜色(4)
    let Some(fields_end) = offset.checked_add(11) else {
        return false;
    };
    fields_end <= payload.len() && parse_pascal_strings(payload, fields_end).is_some()
}

fn parse_pascal_strings(payload: &[u8], start: usize) -> Option<Vec<Vec<u8>>> {
    let mut strings = Vec::new();
    let mut offset = start;
    while offset < payload.len() {
        let len = payload[offset] as usize;
        offset += 1;
        if offset + len > payload.len() {
            return None;
        }
        strings.push(payload[offset..offset + len].to_vec());
        offset += len;
    }
    Some(strings)
}

/// 把一条引脚记录改写为 `to` 版本，并把偏移 13 的未知标志规范为 `1`。
///
/// 真实 AD8 – AD17 库（以及多数更新版本）这里都是 `1`；seex 以前写的是 `0`。
/// 返回 `None` 表示这条记录不是常规引脚（例如旧版文件里夹着的更早期记录），
/// 应原样保留。
fn convert_pin_block(payload: &[u8], from: AdLibVersion, to: AdLibVersion) -> Option<Vec<u8>> {
    if payload.len() < 26 {
        return None;
    }
    let _ = from;
    let strings = pin_strings(payload)?;
    let mut out = Vec::with_capacity(payload.len() + 4);
    // The 26-byte fixed header is shared by both MinorVersions. Offset 13 is an
    // unknown flag that AD 8-17 files always set to 1; normalize it so older AD
    // never sees the 0 that some newer writers produce.
    let mut header = payload[..26].to_vec();
    header[13] = 1;
    out.extend_from_slice(&header);
    // Newer files always carry five strings, older ones four or five. Pad the
    // target to its minimum with empty strings; keep the source strings so a
    // round trip does not lose descriptions.
    let minimum = match to {
        AdLibVersion::Legacy => 4,
        AdLibVersion::Modern => 5,
    };
    for index in 0..strings.len().max(minimum) {
        let value = strings.get(index).map(Vec::as_slice).unwrap_or(&[]);
        push_pascal_string(&mut out, value);
    }
    Some(out)
}

fn push_pascal_string(out: &mut Vec<u8>, value: &[u8]) {
    let len = value.len().min(255);
    out.push(len as u8);
    out.extend_from_slice(&value[..len]);
}

/// 生成文件头顶层的 `UNIQUEID`（8 个大写字母，与 Altium 的写法一致）。
///
/// 真实的 MinorVersion 2 库都有这个字段，MinorVersion 1 的库没有。
pub(crate) fn stable_file_id(seed: &str) -> String {
    const ALPHABET: &[u8; 26] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut hash: u64 = 0xCBF29CE484222325;
    for byte in seed.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001B3);
    }
    let mut value = hash;
    let mut id = String::with_capacity(8);
    for _ in 0..8 {
        id.push(ALPHABET[(value % 26) as usize] as char);
        value /= 26;
    }
    id
}

/// 读一个 SchLib 块（4 字节头：高 8 位是标志，低 24 位是长度）。
fn read_block<'a>(data: &'a [u8], offset: usize, label: &str) -> Result<(u8, &'a [u8])> {
    let header = read_u32(data, offset)
        .ok_or_else(|| AppError::Other(format!("{label} 被截断（块头不完整）")))?;
    let flags = (header >> 24) as u8;
    let len = (header & 0x00FF_FFFF) as usize;
    let start = offset + 4;
    if start + len > data.len() {
        return Err(AppError::Other(format!("{label} 被截断（块内容不完整）")));
    }
    Ok((flags, &data[start..start + len]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// 供测试使用：检查一段元件 `Data` 里第一条二进制引脚记录的字节。
#[cfg(test)]
fn first_pin_block(data: &[u8]) -> Option<Vec<u8>> {
    let mut offset = 0usize;
    while offset < data.len() {
        let (flags, payload) = read_block(data, offset, "test").ok()?;
        offset += 4 + payload.len();
        if flags == 1 {
            return Some(payload.to_vec());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::altium::schlib::{
        SchlibMetadata, SchlibParameter, build_component_from_payload_with_metadata,
        write_schlib_library_with_version,
    };
    use serde_json::json;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture_payload() -> serde_json::Value {
        json!({"result": {"dataStr": r#"["DOCTYPE","SYMBOL","1.1"]
["PART","U.1",{"BBOX":[-10,-10,10,10]}]
["RECT","body",-10,-10,10,10,0,0,0,"st1",0]
["PIN","p1",1,null,-20,0,10,0,null,0,0,1]
["ATTR","p1n","p1","NAME","A",false,true,-5,0,0,"st3",0]
["ATTR","p1d","p1","NUMBER","1",false,true,-10,0,0,"st4",0]
["PIN","p2",1,null,20,0,10,180,null,0,0,1]
["ATTR","p2n","p2","NAME","B",false,true,5,0,0,"st3",0]
["ATTR","p2d","p2","NUMBER","2",false,true,10,0,0,"st4",0]"#}})
    }

    fn temp_path(prefix: &str) -> std::path::PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}_{timestamp}.SchLib"))
    }

    fn fixture_component() -> crate::altium::schlib::Component {
        let metadata = SchlibMetadata {
            parameters: vec![SchlibParameter {
                name: "Manufacturer".to_string(),
                value: "DORABO(地博电气)".to_string(),
            }],
            designator: Some("U?".to_string()),
            comment: Some("TEST".to_string()),
            ..SchlibMetadata::default()
        };
        build_component_from_payload_with_metadata(&fixture_payload(), "TEST", &metadata).unwrap()
    }

    fn component_data(path: &Path) -> Vec<u8> {
        let records = merge::read_schlib_records(path).unwrap();
        records[0].data.clone()
    }

    fn file_header_text(path: &Path) -> String {
        let file = std::fs::File::open(path).unwrap();
        let mut compound = cfb::CompoundFile::open(file).unwrap();
        let mut stream = compound.open_stream("/FileHeader").unwrap();
        let mut data = Vec::new();
        use std::io::Read;
        stream.read_to_end(&mut data).unwrap();
        String::from_utf8_lossy(&data).into_owned()
    }

    /// 把每条二进制引脚记录偏移 13 的字节改成 `value`，模拟旧 seex 的产物。
    fn with_pin_flag(data: &[u8], value: u8) -> Vec<u8> {
        let mut out = data.to_vec();
        let mut offset = 0usize;
        while offset + 4 <= out.len() {
            let header = u32::from_le_bytes(out[offset..offset + 4].try_into().unwrap());
            let flags = (header >> 24) as u8;
            let len = (header & 0x00FF_FFFF) as usize;
            let payload_start = offset + 4;
            if flags == 1 && len > 13 {
                out[payload_start + 13] = value;
            }
            offset = payload_start + len;
        }
        out
    }

    fn blocks(data: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        let mut offset = 0usize;
        while offset + 4 <= data.len() {
            let header = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            let flags = (header >> 24) as u8;
            let length = (header & 0x00FF_FFFF) as usize;
            offset += 4;
            out.push((flags, data[offset..offset + length].to_vec()));
            offset += length;
        }
        out
    }

    fn serialize_blocks(blocks: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (flags, payload) in blocks {
            let word = ((*flags as u32) << 24) | payload.len() as u32;
            out.extend_from_slice(&word.to_le_bytes());
            out.extend_from_slice(payload);
        }
        out
    }

    /// 模拟升级前 seex 写出的模型实现数据：没有 OWNERINDEX、坐标写在 `_FRAC`、
    /// 数据文件编号从 1 开始、引脚标志 0，并固定插入 9 条无主 RECORD=47。
    fn degrade_implementation_records(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (flags, payload) in blocks(data) {
            if flags == 1 {
                let mut payload = payload;
                payload[13] = 0;
                out.push((1, payload));
                continue;
            }
            if flags != 0 {
                out.push((flags, payload));
                continue;
            }
            let mut segments = parse_text_segments(&payload);
            let record = record_number(&segments);
            remove_segment(&mut segments, b"OWNERINDEX");
            match record {
                Some(1) => {
                    remove_segment(&mut segments, b"INDEXINSHEET");
                    segments.push(b"ALLPINCOUNT=2".to_vec());
                }
                Some(34) | Some(41) => {
                    remove_segment(&mut segments, b"INDEXINSHEET");
                    for segment in segments.iter_mut() {
                        let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                            continue;
                        };
                        let key = &segment[..equals];
                        if key.eq_ignore_ascii_case(b"LOCATION.X")
                            || key.eq_ignore_ascii_case(b"LOCATION.Y")
                        {
                            let value = segment[equals + 1..].to_vec();
                            let mut replacement = key.to_vec();
                            replacement.extend_from_slice(b"_FRAC=");
                            replacement.extend_from_slice(&value);
                            *segment = replacement;
                        }
                    }
                }
                Some(45) => {
                    remove_segment(&mut segments, b"INDEXINSHEET");
                    for segment in segments.iter_mut() {
                        let Some(equals) = segment.iter().position(|byte| *byte == b'=') else {
                            continue;
                        };
                        let key = &segment[..equals];
                        let new_key = if key.eq_ignore_ascii_case(b"MODELDATAFILEKIND0") {
                            Some(b"MODELDATAFILEKIND1".as_slice())
                        } else if key.eq_ignore_ascii_case(b"MODELDATAFILEENTITY0") {
                            Some(b"MODELDATAFILEENTITY1".as_slice())
                        } else {
                            None
                        };
                        if let Some(new_key) = new_key {
                            let value = segment[equals + 1..].to_vec();
                            let mut replacement = new_key.to_vec();
                            replacement.push(b'=');
                            replacement.extend_from_slice(&value);
                            *segment = replacement;
                        }
                    }
                }
                _ => {}
            }
            out.push((0, serialize_text_segments(&segments)));
            if record == Some(46) {
                for number in 1..=9 {
                    out.push((
                        0,
                        format!(
                            "|RECORD=47|DESINTF={number}|DESIMPCOUNT=1|DESIMP0={number}|ISTRIVIAL=T|UNIQUEID=ABCDEFGH"
                        )
                        .into_bytes(),
                    ));
                }
            }
        }
        serialize_blocks(&out)
    }

    /// 去掉所有 `%UTF8%` 伴随参数，模拟旧转换器写出的“只有实体文本”的现代库。
    fn strip_utf8_companions(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (flags, payload) in blocks(data) {
            let payload = if flags == 0 {
                let mut segments = parse_text_segments(&payload);
                segments.retain(|segment| !segment_key(segment).is_some_and(is_utf8_companion_key));
                serialize_text_segments(&segments)
            } else {
                payload
            };
            let word = ((flags as u32) << 24) | payload.len() as u32;
            out.extend_from_slice(&word.to_le_bytes());
            out.extend_from_slice(&payload);
        }
        out
    }

    #[test]
    fn modern_conversion_repairs_entity_only_records() {
        let component = fixture_component();
        let canonical = component.schlib_data_bytes();
        assert!(contains_utf8_companion(&canonical));
        let stripped = strip_utf8_companions(&canonical);
        assert!(!contains_utf8_companion(&stripped));
        assert!(
            stripped
                .windows(b"&#22320;".len())
                .any(|window| window == "&#22320;".as_bytes())
        );

        let (fixed, changed) =
            reencode_component_data(&stripped, AdLibVersion::Modern, AdLibVersion::Modern).unwrap();
        assert!(changed);
        assert!(contains_utf8_companion(&fixed));
        assert!(
            fixed
                .windows("地博电气".len())
                .any(|window| window == "地博电气".as_bytes()),
            "the repaired companion should carry readable UTF-8"
        );
        // The repaired output is stable under another conversion.
        let (again, changed_again) =
            reencode_component_data(&fixed, AdLibVersion::Modern, AdLibVersion::Modern).unwrap();
        assert!(!changed_again);
        assert_eq!(again, fixed);
    }

    #[test]
    fn conversion_repairs_old_seex_implementation_records() {
        let metadata = SchlibMetadata {
            footprint_model_name: Some("MYFP".to_string()),
            footprint_library_file: Some("Lib.PcbLib".to_string()),
            ..SchlibMetadata::default()
        };
        let component =
            build_component_from_payload_with_metadata(&fixture_payload(), "TEST", &metadata)
                .unwrap();
        let canonical = component.schlib_data_bytes();
        let old = degrade_implementation_records(&canonical);
        assert_ne!(old, canonical);

        let (fixed, changed) =
            reencode_component_data(&old, AdLibVersion::Modern, AdLibVersion::Modern).unwrap();
        assert!(changed);
        let mut list_index = None;
        let mut implementation_index = None;
        for (index, (flags, payload)) in blocks(&fixed).iter().enumerate() {
            if *flags == 1 {
                assert_eq!(payload[13], 1, "pin flag must be normalized");
                continue;
            }
            if *flags != 0 {
                continue;
            }
            let segments = parse_text_segments(payload);
            match record_number(&segments) {
                Some(47) => panic!("ownerless RECORD=47 must be removed"),
                Some(44) => list_index = Some(index),
                Some(45) => {
                    assert!(has_segment(&segments, b"MODELDATAFILEKIND0"));
                    assert!(has_segment(&segments, b"MODELDATAFILEENTITY0"));
                    assert!(!has_segment(&segments, b"MODELDATAFILEKIND1"));
                    assert!(has_segment(&segments, b"INDEXINSHEET"));
                    let owner = segments
                        .iter()
                        .find_map(|segment| segment_value(segment, b"OWNERINDEX"))
                        .expect("45 needs OWNERINDEX");
                    assert_eq!(
                        std::str::from_utf8(owner).unwrap(),
                        list_index.expect("44 must come first").to_string()
                    );
                    implementation_index = Some(index);
                }
                Some(46) | Some(48) => {
                    let owner = segments
                        .iter()
                        .find_map(|segment| segment_value(segment, b"OWNERINDEX"))
                        .expect("46/48 need OWNERINDEX");
                    assert_eq!(
                        std::str::from_utf8(owner).unwrap(),
                        implementation_index
                            .expect("45 must come first")
                            .to_string()
                    );
                }
                Some(1) => {
                    assert!(has_segment(&segments, b"INDEXINSHEET"));
                    assert!(!has_segment(&segments, b"ALLPINCOUNT"));
                }
                Some(34) | Some(41) => {
                    assert!(has_segment(&segments, b"LOCATION.X"));
                    assert!(!has_segment(&segments, b"LOCATION.X_FRAC"));
                }
                _ => {}
            }
        }
        assert!(list_index.is_some(), "RECORD=44 must exist");
        assert!(implementation_index.is_some(), "RECORD=45 must exist");

        // Normalizing an already-normalized library changes nothing.
        let (again, changed_again) =
            reencode_component_data(&fixed, AdLibVersion::Modern, AdLibVersion::Modern).unwrap();
        assert!(!changed_again);
        assert_eq!(again, fixed);
    }

    #[test]
    fn version_ids_round_trip() {
        for version in AdLibVersion::ALL {
            assert_eq!(AdLibVersion::from_id(version.id()), version);
        }
        // The formats split at AD 16: AD 8 - 15 is MinorVersion 1, AD 16+ is 2.
        assert_eq!(AdLibVersion::from_id("AD15"), AdLibVersion::Legacy);
        assert_eq!(AdLibVersion::from_id("AD16"), AdLibVersion::Modern);
        assert_eq!(AdLibVersion::from_id("AD17"), AdLibVersion::Modern);
        assert_eq!(AdLibVersion::from_id("ad8"), AdLibVersion::Legacy);
        assert_eq!(
            AdLibVersion::from_id("everything-else"),
            AdLibVersion::Modern
        );
        assert_eq!(AdLibVersion::default(), AdLibVersion::Modern);
        assert_eq!(AdLibVersion::Legacy.filename_tag(), "AD8-15");
        assert_eq!(AdLibVersion::Modern.filename_tag(), "AD16+");
    }

    #[test]
    fn legacy_export_uses_minor_one_and_old_pin_layout() {
        let path = temp_path("seex_version_legacy");
        let component = fixture_component();
        write_schlib_library_with_version(
            std::slice::from_ref(&component),
            &path,
            AdLibVersion::Legacy,
        )
        .unwrap();

        let info = detect_schlib(&path).unwrap();
        assert_eq!(info.version, AdLibVersion::Legacy);
        assert_eq!(info.minor_version, Some(1));
        assert_eq!(info.format_version, "5.0");
        assert_eq!(info.component_count, 1);
        let header = file_header_text(&path);
        assert!(header.contains("MINORVERSION=1"));
        // MinorVersion 1 files (AD 8 - 15) have no file-level UNIQUEID.
        assert!(!header.contains("UNIQUEID"));

        let data = component_data(&path);
        let pin = first_pin_block(&data).expect("legacy library keeps binary pins");
        assert_eq!(pin[13], 1);
        let strings = pin_strings(&pin).unwrap();
        assert_eq!(strings[0], b"A");
        assert_eq!(strings[1], b"1");
        assert!(strings.len() >= 4);

        // RECORD=1 matches what an authentic library carries.
        let text = String::from_utf8_lossy(&data);
        assert!(text.contains("INDEXINSHEET=-1"));
        assert!(!text.contains("ALLPINCOUNT"));

        // 旧版不写 %UTF8% 伴随参数，中文直接以 GBK 字节写入正文，旧版 AD
        // 才能正常显示，不再出现字面的 &#NNNN; 实体。
        assert!(!contains_utf8_companion(&data));
        let (expected, _, _) = encoding_rs::GBK.encode("DORABO(地博电气)");
        assert!(
            data.windows(expected.len())
                .any(|window| window == expected.as_ref()),
            "legacy data should carry GBK bytes for Chinese"
        );
        assert!(
            !data
                .windows(b"&#22320;".len())
                .any(|window| window == "&#22320;".as_bytes()),
            "legacy data should not carry numeric entity text"
        );

        fs::remove_file(path).ok();
    }

    #[test]
    fn modern_export_uses_minor_two_and_utf8_companions() {
        let path = temp_path("seex_version_modern");
        let component = fixture_component();
        write_schlib_library_with_version(
            std::slice::from_ref(&component),
            &path,
            AdLibVersion::Modern,
        )
        .unwrap();

        let info = detect_schlib(&path).unwrap();
        assert_eq!(info.version, AdLibVersion::Modern);
        assert_eq!(info.minor_version, Some(2));
        assert!(info.has_utf8_parameters);
        let header = file_header_text(&path);
        assert!(header.contains("MINORVERSION=2"));
        // AD 16 and later libraries carry a file-level UNIQUEID.
        assert!(header.contains("UNIQUEID="));

        let data = component_data(&path);
        let pin = first_pin_block(&data).unwrap();
        assert_eq!(pin[13], 1);
        let strings = pin_strings(&pin).unwrap();
        assert_eq!(strings[0], b"A");
        assert_eq!(strings[1], b"1");
        assert_eq!(strings.len(), 5);
        let text = String::from_utf8_lossy(&data);
        assert!(text.contains("INDEXINSHEET=-1"));
        assert!(!text.contains("ALLPINCOUNT"));

        fs::remove_file(path).ok();
    }

    #[test]
    fn conversion_normalizes_the_pin_flag_byte() {
        let path = temp_path("seex_version_pinflag");
        let component = fixture_component();
        write_schlib_library_with_version(
            std::slice::from_ref(&component),
            &path,
            AdLibVersion::Modern,
        )
        .unwrap();
        let raw = component_data(&path);
        let zeroed = with_pin_flag(&raw, 0);
        assert_ne!(raw, zeroed);
        for target in AdLibVersion::ALL {
            let (fixed, changed) =
                reencode_component_data(&zeroed, AdLibVersion::Modern, target).unwrap();
            assert!(changed, "{target:?}");
            let pin = first_pin_block(&fixed).unwrap();
            assert_eq!(pin[13], 1, "{target:?}");
        }
        fs::remove_file(path).ok();
    }

    #[test]
    fn conversion_round_trips_between_versions_and_preserves_pins() {
        let modern = temp_path("seex_convert_modern");
        let legacy = temp_path("seex_convert_legacy");
        let back = temp_path("seex_convert_back");
        let component = fixture_component();
        write_schlib_library_with_version(
            std::slice::from_ref(&component),
            &modern,
            AdLibVersion::Modern,
        )
        .unwrap();

        let report = convert_schlib_file(&modern, &legacy, AdLibVersion::Legacy).unwrap();
        assert_eq!(report.source, AdLibVersion::Modern);
        assert_eq!(report.target, AdLibVersion::Legacy);
        assert_eq!(report.components, 1);
        assert_eq!(report.changed_components, 1);

        let legacy_info = detect_schlib(&legacy).unwrap();
        assert_eq!(legacy_info.version, AdLibVersion::Legacy);
        assert_eq!(legacy_info.minor_version, Some(1));
        let legacy_data = component_data(&legacy);
        let legacy_pin = first_pin_block(&legacy_data).unwrap();
        assert_eq!(legacy_pin[13], 1);
        let old_strings = pin_strings(&legacy_pin).unwrap();
        assert_eq!(old_strings[0], b"A");
        assert_eq!(old_strings[1], b"1");
        assert!(old_strings.len() >= 4);

        convert_schlib_file(&legacy, &back, AdLibVersion::Modern).unwrap();
        let back_info = detect_schlib(&back).unwrap();
        assert_eq!(back_info.version, AdLibVersion::Modern);
        let back_data = component_data(&back);
        let back_pin = first_pin_block(&back_data).unwrap();
        assert_eq!(back_pin[13], 1);
        let new_strings = pin_strings(&back_pin).unwrap();
        assert_eq!(new_strings[0], b"A");
        assert_eq!(new_strings[1], b"1");
        // Legacy data carries GBK bytes and no companion; converting it back to
        // modern recreates the UTF-8 companion with the readable Chinese text.
        let (gbk, _, _) = encoding_rs::GBK.encode("DORABO(地博电气)");
        assert!(
            legacy_data
                .windows(gbk.len())
                .any(|window| window == gbk.as_ref()),
            "legacy data should carry GBK bytes for Chinese"
        );
        assert!(!contains_utf8_companion(&legacy_data));
        assert!(
            contains_utf8_companion(&back_data),
            "modern data should regain the %UTF8% companion"
        );
        assert!(
            back_data
                .windows("地博电气".len())
                .any(|window| window == "地博电气".as_bytes()),
            "the converted companion should hold the readable UTF-8 text"
        );
        // 图形、参数和设计器记录的数量不因版本转换而改变。
        let modern_blocks = count_blocks(&component_data(&modern));
        assert_eq!(modern_blocks, count_blocks(&legacy_data));
        assert_eq!(modern_blocks, count_blocks(&back_data));

        for path in [modern, legacy, back] {
            fs::remove_file(path).ok();
        }
    }

    fn count_blocks(data: &[u8]) -> usize {
        let mut offset = 0usize;
        let mut count = 0usize;
        while offset < data.len() {
            let (_, payload) = read_block(data, offset, "test").unwrap();
            offset += 4 + payload.len();
            count += 1;
        }
        count
    }

    #[test]
    #[ignore]
    fn real_world_samples_convert() {
        let samples = [
            (r"E:\WorkTools\Altium\MySchlib.SchLib", AdLibVersion::Modern),
            (
                r"E:\WorkTools\Altium\AD21_Document\Examples\SpiritLevel-SL1\Libraries\SpiritLevel_2E.SchLib",
                AdLibVersion::Legacy,
            ),
            // Committed in 2018 but written by an AD 16/17-era editor: MinorVersion 2.
            (
                r"E:\MyDesktop\Desktop\AD_Projects\WS2812B\8Bit WS2812B RGB Line.SCHLIB",
                AdLibVersion::Modern,
            ),
            // 2015 (AD 15 era), MinorVersion 1. Kept in the temp dir by the
            // research scripts; skipped when not present.
            (
                r"C:\Users\mufei\AppData\Local\Temp\adhist\chili\HotSwap.SchLib",
                AdLibVersion::Legacy,
            ),
            // 2025 (newer AD), MinorVersion 2 with a mix of pin flag values.
            (
                r"E:\MyDesktop\Desktop\ESP_PROJECT\EspFile\2.8inch_IPS_ESP32-S3_ILI9341V_ES3C28P_ES3N28P_V1.0\5-原理图_Schematic\2.8inch_IPS_ESP32-S3_Display_AD封装库\2.8inch_IPS_ESP32-S3_Display.SCHLIB",
                AdLibVersion::Modern,
            ),
            // A library in the recycle bin written by a third-party exporter:
            // MinorVersion 2 but every pin has the non-AD flag byte 0.
            (
                r"E:\$RECYCLE.BIN\S-1-5-21-3506580605-2032628475-967268222-1001\$R45EGRI.SchLib",
                AdLibVersion::Modern,
            ),
            // The export the user reported as crashing AD 16 (seex 7.4.x):
            // ownerless RECORD=47 mappings and missing OWNERINDEX links.
            (
                r"E:\MyDesktop\Desktop\21140102_A.SchLib",
                AdLibVersion::Modern,
            ),
        ];
        for (source, expected) in samples {
            let source = Path::new(source);
            if !source.exists() {
                continue;
            }
            let info = detect_schlib(source).unwrap();
            eprintln!("{source:?}: {:?}", info);
            assert_eq!(info.version, expected, "{source:?}");
            assert!(!info.unknown_pin_layout, "{source:?}");
            let records = merge::read_schlib_records(source).unwrap();
            for target in [AdLibVersion::Legacy, AdLibVersion::Modern] {
                let out = temp_path("seex_realworld");
                convert_schlib_file(source, &out, target).unwrap();
                let converted = detect_schlib(&out).unwrap();
                assert_eq!(converted.version, target, "{source:?}");
                assert_eq!(converted.minor_version, Some(target.minor_version()));
                let header = file_header_text(&out);
                assert!(header.contains(&format!("MINORVERSION={}", target.minor_version())));
                assert!(!header.contains("SYSTEMFONT"));
                match target {
                    AdLibVersion::Legacy => assert!(!header.contains("UNIQUEID")),
                    AdLibVersion::Modern => assert!(header.contains("UNIQUEID=")),
                }
                let after = merge::read_schlib_records(&out).unwrap();
                assert_eq!(after.len(), records.len());
                for record in &after {
                    assert_eq!(
                        record.data_version, target,
                        "record version in {}",
                        record.name
                    );
                    assert!(
                        pins_normalized(&record.data),
                        "pin flag byte not normalized in {}",
                        record.name
                    );
                    assert!(
                        implementation_records_valid(&record.data),
                        "implementation ownership invalid in {}",
                        record.name
                    );
                    // Every pin the converter rewrites must parse in the
                    // target layout; pre-MinorVersion pins may stay as they are.
                    assert!(
                        pins_are_target_or_ancient(&record.data),
                        "unconverted pin in {} ({target:?})",
                        record.name
                    );
                }
                fs::remove_file(&out).ok();
            }
        }
        // A footprint library is told apart and refused with a clear message.
        let pcblib = Path::new(
            r"E:\WorkTools\Altium\AD21_Document\Examples\SpiritLevel-SL1\Libraries\Spirit_Level_Project.PcbLib",
        );
        if pcblib.exists() {
            let error = detect_schlib(pcblib).unwrap_err().to_string();
            assert!(error.contains("PcbLib"), "{error}");
        }
    }

    fn pins_are_target_or_ancient(data: &[u8]) -> bool {
        let mut offset = 0usize;
        while offset < data.len() {
            let Ok((flags, payload)) = read_block(data, offset, "test") else {
                return false;
            };
            offset += 4 + payload.len();
            if flags != 1 {
                continue;
            }
            let ok = pin_strings(payload).is_some();
            if !ok && !ancient_pin_ok(payload) {
                return false;
            }
        }
        true
    }

    /// 转换结果里，常规二进制引脚偏移 13 的标志字节应当统一为 1。
    fn pins_normalized(data: &[u8]) -> bool {
        let mut offset = 0usize;
        while offset < data.len() {
            let Ok((flags, payload)) = read_block(data, offset, "test") else {
                return false;
            };
            offset += 4 + payload.len();
            if flags == 1 && pin_strings(payload).is_some() && payload[13] != 1 {
                return false;
            }
        }
        true
    }

    /// 44 拥有 45；每个 45 拥有它的 46 与 48；不允许出现没有 OWNERINDEX 的 47。
    fn implementation_records_valid(data: &[u8]) -> bool {
        let mut list_index: Option<usize> = None;
        let mut implementation_index: Option<usize> = None;
        for (index, (flags, payload)) in blocks(data).iter().enumerate() {
            if *flags != 0 {
                continue;
            }
            let segments = parse_text_segments(payload);
            match record_number(&segments) {
                Some(44) => list_index = Some(index),
                Some(45) => {
                    let Some(owner) = segments
                        .iter()
                        .find_map(|s| segment_value(s, b"OWNERINDEX"))
                    else {
                        return false;
                    };
                    if std::str::from_utf8(owner).ok()
                        != list_index.map(|i| i.to_string()).as_deref()
                    {
                        return false;
                    }
                    implementation_index = Some(index);
                }
                Some(46) | Some(48) => {
                    let Some(owner) = segments
                        .iter()
                        .find_map(|s| segment_value(s, b"OWNERINDEX"))
                    else {
                        return false;
                    };
                    if std::str::from_utf8(owner).ok()
                        != implementation_index.map(|i| i.to_string()).as_deref()
                    {
                        return false;
                    }
                }
                Some(47) => {
                    if !segments
                        .iter()
                        .any(|s| segment_value(s, b"OWNERINDEX").is_some())
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }

    #[test]
    fn convert_to_same_version_rewrites_cleanly() {
        let modern = temp_path("seex_convert_same_in");
        let out = temp_path("seex_convert_same_out");
        let component = fixture_component();
        write_schlib_library_with_version(
            std::slice::from_ref(&component),
            &modern,
            AdLibVersion::Modern,
        )
        .unwrap();
        let report = convert_schlib_file(&modern, &out, AdLibVersion::Modern).unwrap();
        assert_eq!(report.changed_components, 0);
        assert_eq!(detect_schlib(&out).unwrap().version, AdLibVersion::Modern);
        fs::remove_file(modern).ok();
        fs::remove_file(out).ok();
    }
}
