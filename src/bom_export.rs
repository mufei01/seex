//! BOM export mode.
//!
//! A BOM workbook supplies several parts in one go. Each row names a hierarchy,
//! a LiChuang (LCSC) part number, and a custom name split as
//! `料号,具体参数`. For every row we fetch the catalogue record, write the five
//! fixed schematic parameters. The complete fourth column becomes Altium's
//! Design Item ID and its second comma-separated field becomes Description;
//! the schematic carries no catalogue datasheet link. Every export first
//! creates a new batch folder under the chosen output directory, then puts
//! three folders inside it: schematic libraries, footprint libraries and
//! datasheets. Every artefact shares the `<料号>_A` stem and has its own export
//! status. 3D models are not written as separate files by BOM mode: Refresh
//! preview reports whether one exists (`存在`) or is missing (`缺失`), and
//! Altium PcbLib embeds available models.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use calamine::{Data, Reader, open_workbook_auto};
use futures_util::stream::{self, StreamExt};
use rust_xlsxwriter::{Color, Format, FormatAlign, Workbook};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::altium::pcblib::write_pcblib;
use crate::altium::schlib::write_schlib_with_version;
use crate::altium::version::AdLibVersion;
use crate::altium::workflow::{
    build_pcblib_library_from_detail, build_schlib_component_from_detail_with_color,
    step_model_candidates,
};
use crate::cli::KicadVersion;
use crate::custom_params::{CustomParameter, CustomSchParams};
use crate::easyeda::EasyedaApi;
use crate::kicad::{
    FootprintExporter, KicadLibraryOptions, LibraryManager, SymbolExporter, build_ki_footprint,
    build_ki_symbol, symbol_converter::apply_custom_parameters,
};
use crate::lceda::{LcedaClient, SearchItem};
use crate::lcsc::{LcscBomProduct, LcscClient};
use crate::step_model::ModelCleanup;
use crate::util::sanitize_filename;

pub const SCHEMATIC_FOLDER: &str = "原理图库";
pub const FOOTPRINT_FOLDER: &str = "封装库";
pub const DATASHEET_FOLDER: &str = "规格书";
/// Machine-readable per-artifact results written into each export batch. It
/// lets Refresh preview restore the real statuses after reopening the app.
pub const STATUS_MANIFEST_FILE: &str = ".seex-bom-status.json";

/// The five parameter names written into every exported symbol. Their order is
/// the order shown in the BOM page and in the generated library.
pub const CUSTOM_PARAMETER_NAMES: [&str; 5] = ["层次", "尺寸规格", "料号", "物料描述", "重量"];

/// The reference BOM shown in the in-app guide. This is the single source of
/// truth for both the displayed table and every generated reference workbook.
pub const REFERENCE_HEADER_ROW: [&str; 5] = [
    "层次(2：插件，3：贴片)",
    "嘉立创编号",
    "管脚号命名(例如端子为：J)",
    "\"料号,物料描述\"，从PLM复制",
    "备注",
];
pub const REFERENCE_EXAMPLE_ROW: [&str; 5] = [
    "3",
    "C236751",
    "U",
    "20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)",
    "示例，保持不动",
];
pub const REFERENCE_INPUT_ROW: [&str; 5] = ["", "", "", "", "<-从这里开始写"];

/// One data row of the BOM workbook. `excel_row` is 1-based, so the first real
/// input row is row 3; row 1 is the header and row 2 is the example, both are
/// skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BomImportRow {
    pub excel_row: usize,
    pub hierarchy: String,
    pub lcsc_id: String,
    /// Reference-designator prefix normalized with the trailing `?`, e.g. `J?`.
    pub pin_prefix: String,
    pub part_number: String,
    pub detail: String,
    /// The complete fourth-column text, copied verbatim to Altium's Design
    /// Item ID (the library component name).
    pub design_item_id: String,
    /// The second comma-separated field of the fourth column: the symbol's
    /// Description field.
    pub description: String,
}

impl BomImportRow {
    /// The shared file stem: `<料号>_A`. A trailing `_A` is not doubled.
    pub fn library_name(&self) -> String {
        library_name_for_part_number(&self.part_number)
    }

    /// The description written to the symbol: the second comma-separated field
    /// of the fourth column. An empty field gets the same local placeholder the
    /// other fixed BOM parameters use rather than a catalogue description.
    ///
    /// The fourth column is copied from PLM and often contains full-width
    /// commas; the generated library fields use ASCII commas so the text is
    /// consistent in Altium and KiCad.
    pub fn schematic_description(&self) -> String {
        let description = english_commas(self.description.trim());
        if description.trim().is_empty() {
            "未知".to_string()
        } else {
            description
        }
    }
}

/// The fourth workbook column (`料号,物料描述`) may carry Chinese commas
/// (`，`). Generated library fields use ASCII commas instead.
pub fn english_commas(text: &str) -> String {
    text.replace('，', ",")
}

/// Identity of one preview row's export result. Refreshing the preview keeps
/// the 已导出 state only when the workbook, output context and row content are
/// all unchanged; editing any field turns it back into 待导出.
pub fn bom_status_key(
    workbook_path: &str,
    target: &str,
    output_dir: &str,
    row: &BomImportRow,
) -> String {
    let context = |value: &str| value.trim().replace('\\', "/").to_ascii_lowercase();
    [
        context(workbook_path),
        context(target),
        context(output_dir),
        row.hierarchy.clone(),
        row.lcsc_id.clone(),
        row.pin_prefix.clone(),
        row.part_number.clone(),
        row.detail.clone(),
        row.design_item_id.clone(),
        row.description.clone(),
    ]
    .join("\u{1f}")
}

pub fn library_name_for_part_number(part_number: &str) -> String {
    let clean = sanitize_filename(part_number.trim());
    if clean.ends_with("_A") {
        clean
    } else {
        format!("{clean}_A")
    }
}

fn clean_text(text: &str) -> String {
    text.trim_matches(|ch: char| ch == '\u{feff}' || ch.is_whitespace())
        .to_string()
}

fn cell_text(cell: &Data) -> String {
    let raw = match cell {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        Data::Float(number) => {
            if number.fract() == 0.0 {
                format!("{number:.0}")
            } else {
                number.to_string()
            }
        }
        Data::Int(number) => number.to_string(),
        Data::Bool(flag) => flag.to_string(),
        Data::DateTime(number) => number.to_string(),
        Data::DateTimeIso(text) | Data::DurationIso(text) => text.clone(),
        Data::Error(error) => format!("#{error:?}"),
    };
    clean_text(&raw)
}

pub fn normalize_lcsc_id(value: &str) -> Option<String> {
    let text = clean_text(value).to_ascii_uppercase();
    let digits = text.strip_prefix('C')?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(text)
}

/// Normalizes the `管脚号命名` cell: the user types letters (an optional
/// trailing ASCII/full-width question mark is tolerated), and the software
/// appends the English `?` so `J` becomes `J?` and `LED?` becomes `LED?`.
pub fn normalize_pin_prefix(value: &str) -> Option<String> {
    let text = clean_text(value);
    let text = text.trim_end_matches(['?', '？']).trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    Some(format!("{}?", text.to_ascii_uppercase()))
}

/// Splits the third column at the first ASCII or full-width comma. Everything
/// after that separator is the detailed parameter text and may itself contain
/// commas.
pub fn split_custom_name(value: &str) -> Option<(String, String)> {
    let text = clean_text(value);
    let index = first_comma_index(&text)?;
    let (part_number, detail) = text.split_at(index);
    let detail = detail
        .strip_prefix(',')
        .or_else(|| detail.strip_prefix('，'))
        .unwrap_or(detail);
    let part_number = clean_text(part_number);
    if part_number.is_empty() {
        return None;
    }
    Some((part_number, clean_text(detail)))
}

/// Returns the text before the second comma of the fourth column. That is the
/// symbol's Description: for `20123923,贴片IC,电压检测芯片,...` it is
/// `贴片IC`. A cell with only one comma uses everything after that comma.
pub fn description_from_custom_name(value: &str) -> Option<String> {
    let text = clean_text(value);
    let index = first_comma_index(&text)?;
    let separator = text[index..].chars().next()?;
    let rest = &text[index + separator.len_utf8()..];
    let end = first_comma_index(rest).unwrap_or(rest.len());
    Some(clean_text(&rest[..end]))
}

fn first_comma_index(text: &str) -> Option<usize> {
    match (text.find(','), text.find('，')) {
        (Some(ascii), Some(wide)) => Some(ascii.min(wide)),
        (Some(ascii), None) => Some(ascii),
        (None, Some(wide)) => Some(wide),
        (None, None) => None,
    }
}

/// Reads the first worksheet. Row 1 is the header and row 2 is the example;
/// both are skipped, and rows from 3 onward are real input. Blank rows are
/// ignored, any other invalid row is reported with its Excel row number.
pub fn read_bom_excel(path: &Path) -> Result<Vec<BomImportRow>, String> {
    let text_rows = read_sheet_text_rows(path)?;
    // New workbooks have the dedicated 管脚号命名 column before the custom
    // name; older three-data-column copies remain readable so an existing
    // workbook is not invalidated by the migration.
    let has_pin_column = text_rows_have_pin_column(&text_rows);

    let mut rows = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for (index, cells) in text_rows.iter().enumerate() {
        let excel_row = index + 1;
        if excel_row <= 2 {
            continue;
        }
        let hierarchy = clean_text(cells.first().map(String::as_str).unwrap_or_default());
        let lcsc_raw = clean_text(cells.get(1).map(String::as_str).unwrap_or_default());
        let pin_raw = clean_text(cells.get(2).map(String::as_str).unwrap_or_default());
        let custom_column = if has_pin_column { 3 } else { 2 };
        let custom = clean_text(
            cells
                .get(custom_column)
                .map(String::as_str)
                .unwrap_or_default(),
        );
        if hierarchy.is_empty()
            && lcsc_raw.is_empty()
            && custom.is_empty()
            && (!has_pin_column || pin_raw.is_empty())
        {
            continue;
        }
        if hierarchy.is_empty() {
            return Err(format!("第 {excel_row} 行：第一列「层次」为空"));
        }
        let Some(lcsc_id) = normalize_lcsc_id(&lcsc_raw) else {
            return Err(format!(
                "第 {excel_row} 行：第二列「{lcsc_raw}」不是有效的嘉立创编号（应为 C 加数字）"
            ));
        };
        let pin_prefix = if has_pin_column {
            let Some(pin_prefix) = normalize_pin_prefix(&pin_raw) else {
                return Err(format!(
                    "第 {excel_row} 行：第三列「管脚号命名」只能填写英文字母（例如 J），软件会自动在末尾加上英文问号，变成 J?"
                ));
            };
            pin_prefix
        } else {
            String::new()
        };
        let Some((part_number, detail)) = split_custom_name(&custom) else {
            return Err(format!(
                "第 {excel_row} 行：{}应为「料号,具体参数」，中间用逗号分隔",
                if has_pin_column {
                    "第四列"
                } else {
                    "第三列"
                }
            ));
        };
        let description = description_from_custom_name(&custom).unwrap_or_default();
        let library_name = library_name_for_part_number(&part_number);
        if !seen_names.insert(library_name.to_lowercase()) {
            return Err(format!(
                "第 {excel_row} 行：料号「{part_number}」重复，会覆盖同一个 {}",
                library_name
            ));
        }
        rows.push(BomImportRow {
            excel_row,
            hierarchy,
            lcsc_id,
            pin_prefix,
            part_number,
            detail,
            design_item_id: custom,
            description,
        });
    }
    if rows.is_empty() {
        return Err(
            "BOM Excel 没有可导入的数据：第一行是表头、第二行是示例，请从第三行开始填写"
                .to_string(),
        );
    }
    Ok(rows)
}

fn read_sheet_text_rows(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let mut workbook = open_workbook_auto(path)
        .map_err(|error| format!("无法打开 BOM Excel「{}」：{error}", path.display()))?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| "BOM Excel 中没有工作表".to_string())?
        .map_err(|error| format!("无法读取 BOM Excel 的第一个工作表：{error}"))?;
    Ok(range
        .rows()
        .map(|cells| cells.iter().map(cell_text).collect())
        .collect())
}

fn text_rows_have_pin_column(rows: &[Vec<String>]) -> bool {
    rows.first()
        .is_some_and(|header| header.iter().any(|cell| cell.contains("管脚")))
        || rows.iter().skip(1).any(|cells| {
            cells.len() >= 4
                && normalize_pin_prefix(cells.get(2).map(String::as_str).unwrap_or_default())
                    .is_some()
                && !clean_text(cells.get(3).map(String::as_str).unwrap_or_default()).is_empty()
        })
}

/// Generates a fresh, editable workbook on the user's Desktop using the same
/// layout as the in-app guide. This creates exactly one file: the copy.
pub fn create_reference_working_copy() -> Result<PathBuf, String> {
    let desktop = directories::UserDirs::new()
        .and_then(|dirs| dirs.desktop_dir().map(Path::to_path_buf))
        .ok_or_else(|| "无法确定用户桌面文件夹".to_string())?;
    working_copy_in(&desktop)
}

/// Test helper: puts the copy beside the supplied template.
fn working_copy_beside(template: &Path) -> Result<PathBuf, String> {
    let parent = template
        .parent()
        .ok_or_else(|| format!("参考表没有可用的上级目录：{}", template.display()))?;
    working_copy_in(parent)
}

fn working_copy_in(destination: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(destination).map_err(|error| {
        format!(
            "无法创建参考表副本目录「{}」：{error}",
            destination.display()
        )
    })?;
    let base = format!(
        "BOM参考表_编辑副本_{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S")
    );
    for suffix in 1..=9999u32 {
        let name = if suffix == 1 {
            format!("{base}.xlsx")
        } else {
            format!("{base}_{suffix}.xlsx")
        };
        let candidate = destination.join(name);
        if candidate.exists() {
            continue;
        }
        // Always build the copy from the canonical in-app layout. This keeps
        // the first click correct even when an older template file exists.
        create_reference_workbook(&candidate)?;
        return Ok(candidate);
    }
    Err("无法创建参考表副本：同名文件过多".to_string())
}

pub fn create_reference_workbook(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建参考表目录「{}」：{error}", parent.display()))?;
    }
    let mut workbook = Workbook::new();
    let header_format = Format::new()
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_background_color(Color::RGB(0xFFD6E4))
        .set_font_color(Color::RGB(0x2A2230))
        .set_text_wrap();
    let example_format = Format::new()
        .set_text_wrap()
        .set_font_color(Color::RGB(0x6B6270))
        .set_background_color(Color::RGB(0xFFF6DA));
    let input_format = Format::new().set_text_wrap();
    let sheet = workbook.add_worksheet();
    sheet
        .set_name("BOM导入")
        .map_err(|error| error.to_string())?;
    for (column, width) in [(0u16, 24.0), (1, 22.0), (2, 30.0), (3, 82.0), (4, 20.0)] {
        sheet
            .set_column_width(column, width)
            .map_err(|error| error.to_string())?;
    }
    // Row 1: the exact header row shown in the in-app BOM guide.
    for (column, text) in REFERENCE_HEADER_ROW.iter().enumerate() {
        sheet
            .write_string_with_format(0, column as u16, *text, &header_format)
            .map_err(|error| error.to_string())?;
    }
    sheet
        .set_row_height(0, 42)
        .map_err(|error| error.to_string())?;
    // Row 2: the complete example row. Import always skips it.
    for (column, text) in REFERENCE_EXAMPLE_ROW.iter().enumerate() {
        sheet
            .write_string_with_format(1, column as u16, *text, &example_format)
            .map_err(|error| error.to_string())?;
    }
    sheet
        .set_row_height(1, 30)
        .map_err(|error| error.to_string())?;
    // Row 3 onward is real input. Leave the editable cells blank, with the
    // note in column E pointing the user to the first input row.
    for (column, text) in REFERENCE_INPUT_ROW.iter().enumerate() {
        if text.is_empty() {
            sheet
                .write_blank(2, column as u16, &input_format)
                .map_err(|error| error.to_string())?;
        } else {
            sheet
                .write_string_with_format(2, column as u16, *text, &input_format)
                .map_err(|error| error.to_string())?;
        }
    }
    sheet
        .set_row_height(2, 24)
        .map_err(|error| error.to_string())?;
    workbook
        .save(path)
        .map(|_| ())
        .map_err(|error| format!("无法保存 BOM 参考表「{}」：{error}", path.display()))
}

/// Builds the five fixed schematic parameters for one BOM row.
pub fn custom_params_for_row(row: &BomImportRow, product: &LcscBomProduct) -> CustomSchParams {
    let fallback = "未知";
    let package = if product.package.trim().is_empty() {
        fallback.to_string()
    } else {
        product.package.trim().to_string()
    };
    let weight = {
        let value = product.weight_text();
        if value.is_empty() {
            fallback.to_string()
        } else {
            value
        }
    };
    let detail = if row.detail.trim().is_empty() {
        fallback.to_string()
    } else {
        english_commas(row.detail.trim())
    };
    let values = [
        row.hierarchy.trim().to_string(),
        package,
        row.part_number.trim().to_string(),
        detail,
        weight,
    ];
    CustomSchParams {
        enabled: true,
        designator: row.pin_prefix.clone(),
        parameters: CUSTOM_PARAMETER_NAMES
            .iter()
            .zip(values)
            .map(|(name, value)| CustomParameter {
                name: (*name).to_string(),
                value,
            })
            .collect(),
    }
}

/// Result of one exported artifact. `Pending` only exists before an export
/// starts; once a row has run every artifact is either exported, absent at
/// the source, or failed while being fetched/written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BomArtifactState {
    Checking,
    #[default]
    Pending,
    Exported,
    /// The source has a 3D model for this row. This is an availability result
    /// only: BOM mode never writes a separate 3D file or exports 3D on its own.
    Present,
    Missing,
    Failed,
}

/// Per-artifact status shown in the BOM preview. Schematic, footprint and
/// datasheet are exported and can become `Exported`. `model_3d` is only an
/// availability check: after detection it is `Present` ("存在") when a model
/// exists, `Missing` ("缺失") when none exists, and is never exported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomArtifactStatuses {
    pub schematic: BomArtifactState,
    pub footprint: BomArtifactState,
    pub model_3d: BomArtifactState,
    pub datasheet: BomArtifactState,
}

impl BomArtifactStatuses {
    pub fn export_values(self) -> [BomArtifactState; 3] {
        [self.schematic, self.footprint, self.datasheet]
    }

    pub fn exported_count(self) -> usize {
        self.export_values()
            .into_iter()
            .filter(|state| *state == BomArtifactState::Exported)
            .count()
    }

    pub fn all_exported(self) -> bool {
        self.exported_count() == 3
    }
}

/// The preliminary downloadability result computed by Refresh preview. A 3D
/// model is checked here but never downloaded or written by BOM export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BomAvailability {
    pub schematic: bool,
    pub footprint: bool,
    pub model_3d: bool,
    pub datasheet: bool,
}

#[derive(Clone, Default)]
pub struct BomRunState {
    pub running: bool,
    pub current: usize,
    pub total: usize,
    pub message: String,
    pub result: Option<String>,
    /// Actual folder created for this export run.
    pub output_dir: String,
    pub failed: Vec<String>,
    pub warnings: Vec<String>,
    /// Rows whose three exported artifacts were all written, keyed by
    /// `bom_status_key`.
    pub exported_rows: HashSet<String>,
    /// Latest per-artifact state for every exported row context. Refreshing
    /// the preview reloads exported marks and then runs the availability check.
    pub row_statuses: HashMap<String, BomArtifactStatuses>,
    /// Whether the background Refresh-preview availability check is running.
    pub checking: bool,
    pub check_message: Option<String>,
    /// Bumped whenever a newer preview check starts or is cancelled; older
    /// background checks drop their results instead of overwriting the UI.
    pub check_generation: u64,
    /// Bumped when an export starts. A check that began before that export may
    /// still fill the 3D hint, but must not overwrite export results.
    pub export_epoch: u64,
}

#[derive(Clone)]
pub struct BomExportRequest {
    pub rows: Vec<BomImportRow>,
    pub workbook_path: String,
    pub target: String,
    pub output_dir: PathBuf,
    pub schematic_stroke_color: [u8; 3],
    pub schematic_fill_color: Option<[u8; 3]>,
    /// Remove the EasyEDA logo from 3D models embedded in Altium PcbLib.
    /// BOM mode never writes a separate 3D file.
    pub remove_model_logo: bool,
    /// Maximum number of BOM rows fetched and exported at the same time.
    pub parallel: usize,
    /// Altium `.SchLib` format version for the schematic libraries.
    pub ad_version: AdLibVersion,
}

#[derive(Clone, Copy, Debug)]
enum BomArtifact {
    Schematic,
    Footprint,
    Datasheet,
}

impl BomArtifact {
    const ALL: [Self; 3] = [Self::Schematic, Self::Footprint, Self::Datasheet];

    fn label(self) -> &'static str {
        match self {
            Self::Schematic => "原理图",
            Self::Footprint => "封装",
            Self::Datasheet => "规格书",
        }
    }

    fn slot(self, statuses: &mut BomArtifactStatuses) -> &mut BomArtifactState {
        match self {
            Self::Schematic => &mut statuses.schematic,
            Self::Footprint => &mut statuses.footprint,
            Self::Datasheet => &mut statuses.datasheet,
        }
    }
}

enum ArtifactOutcome {
    Exported,
    Missing(String),
    Failed(String),
}

impl ArtifactOutcome {
    fn exported() -> Self {
        Self::Exported
    }

    fn missing(message: impl Into<String>) -> Self {
        Self::Missing(message.into())
    }

    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

#[derive(Default)]
struct BomRowReport {
    statuses: BomArtifactStatuses,
    /// Missing/failed details as `(state, "<artifact>：<detail>")`.
    notices: Vec<(BomArtifactState, String)>,
}

impl BomRowReport {
    fn set(&mut self, artifact: BomArtifact, outcome: ArtifactOutcome) {
        let (state, detail) = match outcome {
            ArtifactOutcome::Exported => (BomArtifactState::Exported, None),
            ArtifactOutcome::Missing(detail) => (BomArtifactState::Missing, Some(detail)),
            ArtifactOutcome::Failed(detail) => (BomArtifactState::Failed, Some(detail)),
        };
        *artifact.slot(&mut self.statuses) = state;
        if let Some(detail) = detail {
            self.notices
                .push((state, format!("{}：{detail}", artifact.label())));
        }
    }

    fn fail(&mut self, artifacts: &[BomArtifact], message: &str) {
        for artifact in artifacts {
            self.set(*artifact, ArtifactOutcome::failed(message));
        }
    }

    fn fail_all(&mut self, message: &str) {
        self.fail(&BomArtifact::ALL, message);
    }
}

enum FootprintSource {
    Ready(Value),
    Missing,
    Failed(String),
}

#[derive(Serialize, Deserialize)]
struct BomStatusManifest {
    version: u32,
    target: String,
    workbook_path: String,
    output_dir: String,
    rows: Vec<BomManifestRow>,
}

#[derive(Serialize, Deserialize)]
struct BomManifestRow {
    key: String,
    library: String,
    statuses: BomArtifactStatuses,
}

struct BomArtifactFiles {
    schematic: PathBuf,
    footprint: PathBuf,
    datasheet: PathBuf,
}

impl BomArtifactFiles {
    fn for_row(batch_dir: &Path, target: &str, library: &str) -> Self {
        let kicad = target.trim().eq_ignore_ascii_case("kicad");
        Self {
            schematic: if kicad {
                batch_dir
                    .join(SCHEMATIC_FOLDER)
                    .join(format!("{library}.kicad_sym"))
            } else {
                batch_dir
                    .join(SCHEMATIC_FOLDER)
                    .join(format!("{library}.SchLib"))
            },
            footprint: if kicad {
                batch_dir
                    .join(FOOTPRINT_FOLDER)
                    .join(format!("{library}.pretty"))
                    .join(format!("{library}.kicad_mod"))
            } else {
                batch_dir
                    .join(FOOTPRINT_FOLDER)
                    .join(format!("{library}.PcbLib"))
            },
            datasheet: batch_dir
                .join(DATASHEET_FOLDER)
                .join(format!("{library}.pdf")),
        }
    }

    fn present(&self) -> [bool; 3] {
        [
            self.schematic.is_file(),
            self.footprint.is_file(),
            self.datasheet.is_file(),
        ]
    }
}

fn reconcile_status(recorded: BomArtifactState, present: bool) -> BomArtifactState {
    if present {
        BomArtifactState::Exported
    } else if recorded == BomArtifactState::Exported {
        // The manifest says it was exported, but the file has since been
        // removed or moved. Refreshing the preview must reveal the gap.
        BomArtifactState::Missing
    } else {
        recorded
    }
}

/// Loads the newest export results below `output_dir`. Each batch carries its
/// own manifest, so an edited workbook row (whose status key changes) cannot
/// inherit an old file's "exported" mark. Files are rechecked on every call.
pub fn load_saved_bom_statuses(output_dir: &str) -> HashMap<String, BomArtifactStatuses> {
    let root = Path::new(output_dir.trim());
    let Ok(entries) = fs::read_dir(root) else {
        return HashMap::new();
    };
    let mut batches: Vec<(String, PathBuf, SystemTime)> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            if !dir.is_dir() || !dir.join(STATUS_MANIFEST_FILE).is_file() {
                return None;
            }
            let modified = dir
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((
                entry.file_name().to_string_lossy().into_owned(),
                dir,
                modified,
            ))
        })
        .collect();
    // Newest batch first: a later failed attempt must not be hidden by an
    // older batch that happened to export the same row.
    batches.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));

    let mut statuses = HashMap::new();
    for (_, dir, _) in batches {
        let Ok(content) = fs::read_to_string(dir.join(STATUS_MANIFEST_FILE)) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<BomStatusManifest>(&content) else {
            continue;
        };
        // Version 1 also carried 3D export marks; those are ignored here and
        // replaced by the new availability check. The other three statuses
        // are compatible and still save a re-export after upgrading.
        if !matches!(manifest.version, 1 | 2) {
            continue;
        }
        for row in manifest.rows {
            if statuses.contains_key(&row.key) {
                continue;
            }
            let present = BomArtifactFiles::for_row(&dir, &manifest.target, &row.library).present();
            let recorded = row.statuses.export_values();
            let reconciled =
                std::array::from_fn(|index| reconcile_status(recorded[index], present[index]));
            let [schematic, footprint, datasheet] = reconciled;
            statuses.insert(
                row.key,
                BomArtifactStatuses {
                    schematic,
                    footprint,
                    // 3D is only an availability hint, never an exported
                    // artifact. Refresh preview runs the check again.
                    model_3d: BomArtifactState::Pending,
                    datasheet,
                },
            );
        }
    }
    statuses
}

fn write_status_manifest(
    batch_dir: &Path,
    request: &BomExportRequest,
    rows: Vec<BomManifestRow>,
) -> Result<(), String> {
    let manifest = BomStatusManifest {
        version: 2,
        target: request.target.clone(),
        workbook_path: request.workbook_path.clone(),
        output_dir: request.output_dir.to_string_lossy().into_owned(),
        rows,
    };
    let content = serde_json::to_string_pretty(&manifest)
        .map_err(|error| format!("序列化 BOM 导出状态失败：{error}"))?;
    fs::write(batch_dir.join(STATUS_MANIFEST_FILE), content)
        .map_err(|error| format!("写入 BOM 导出状态失败：{error}"))
}

fn color_bgr(color: [u8; 3]) -> i32 {
    color[0] as i32 | ((color[1] as i32) << 8) | ((color[2] as i32) << 16)
}

fn fill_bgr(color: Option<[u8; 3]>) -> i32 {
    match color {
        Some(color) => color_bgr(color),
        None => crate::altium::schlib::NO_FILL_BGR,
    }
}

/// Creates the three folders that every BOM export owns.
pub fn prepare_output_dirs(root: &Path) -> Result<[(&'static str, PathBuf); 3], String> {
    let schematic = root.join(SCHEMATIC_FOLDER);
    let footprint = root.join(FOOTPRINT_FOLDER);
    let datasheet = root.join(DATASHEET_FOLDER);
    for dir in [&schematic, &footprint, &datasheet] {
        fs::create_dir_all(dir)
            .map_err(|error| format!("无法创建导出目录「{}」：{error}", dir.display()))?;
    }
    Ok([
        (SCHEMATIC_FOLDER, schematic),
        (FOOTPRINT_FOLDER, footprint),
        (DATASHEET_FOLDER, datasheet),
    ])
}

/// Creates a new batch folder under the chosen export directory. Each run gets
/// its own folder (`BOM导出_YYYYMMDD_HHMMSS`, suffixed on collision), and the
/// three type folders are placed inside it.
pub fn create_export_batch_dir(root: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(root)
        .map_err(|error| format!("无法创建导出路径「{}」：{error}", root.display()))?;
    let base = format!("BOM导出_{}", chrono::Local::now().format("%Y%m%d_%H%M%S"));
    for suffix in 1..=9999u32 {
        let name = if suffix == 1 {
            base.clone()
        } else {
            format!("{base}_{suffix}")
        };
        let candidate = root.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "无法创建导出文件夹「{}」：{error}",
                    candidate.display()
                ));
            }
        }
    }
    Err("无法创建本次导出文件夹：同一秒内已有过多同名目录".to_string())
}

pub fn spawn_bom_export(state: Arc<Mutex<BomRunState>>, request: BomExportRequest) {
    let output_context = request.output_dir.to_string_lossy().into_owned();
    if let Ok(mut state) = state.lock() {
        if state.running {
            return;
        }
        state.running = true;
        state.current = 0;
        state.total = request.rows.len();
        state.message = "准备 BOM 导出…".to_string();
        state.result = None;
        state.output_dir.clear();
        state.failed.clear();
        state.warnings.clear();
        state.export_epoch = state.export_epoch.wrapping_add(1);
        // A new attempt starts every row in its input context as pending.
        // Completed rows are filled in as soon as their own work finishes.
        for row in &request.rows {
            let key = bom_status_key(
                &request.workbook_path,
                &request.target,
                &output_context,
                row,
            );
            state.exported_rows.remove(&key);
            let entry = state.row_statuses.entry(key).or_default();
            entry.schematic = BomArtifactState::Pending;
            entry.footprint = BomArtifactState::Pending;
            entry.datasheet = BomArtifactState::Pending;
            // 3D is never exported separately: keep the availability result
            // that Refresh preview produced (`Present` / `Missing`), or let a
            // still-running check finish. Only a legacy 3D export mark is
            // folded into the availability result.
            if entry.model_3d == BomArtifactState::Exported {
                entry.model_3d = BomArtifactState::Present;
            }
        }
    }
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build();
        let summary = match runtime {
            Ok(runtime) => runtime.block_on(run_bom_export(&request, &state)),
            Err(error) => Err(format!("无法启动 BOM 导出：{error}")),
        };
        if let Ok(mut state) = state.lock() {
            state.running = false;
            state.result = Some(match summary {
                Ok(summary) => summary,
                Err(error) => format!("Status: Failed\n{error}"),
            });
        }
    });
}

fn update_progress(state: &Arc<Mutex<BomRunState>>, current: usize, message: String) {
    if let Ok(mut state) = state.lock() {
        state.current = current;
        state.message = message;
    }
}

/// Invalidates an in-flight Refresh-preview check, for example when the
/// workbook path was cleared or could not be read.
pub fn cancel_bom_preflight(state: &Arc<Mutex<BomRunState>>) {
    if let Ok(mut run) = state.lock() {
        run.check_generation = run.check_generation.wrapping_add(1);
        run.checking = false;
        run.check_message = None;
    }
}

fn preflight_status(available: bool) -> BomArtifactState {
    if available {
        BomArtifactState::Pending
    } else {
        BomArtifactState::Missing
    }
}

fn preflight_model_status(available: bool) -> BomArtifactState {
    if available {
        BomArtifactState::Present
    } else {
        BomArtifactState::Missing
    }
}

fn apply_preflight(
    statuses: &mut BomArtifactStatuses,
    availability: BomAvailability,
    protect_export_results: bool,
) {
    if !protect_export_results {
        // An already written file stays "已导出". Every other item takes the
        // preliminary result: available -> "待导出", unavailable -> "缺失".
        if statuses.schematic != BomArtifactState::Exported {
            statuses.schematic = preflight_status(availability.schematic);
        }
        if statuses.footprint != BomArtifactState::Exported {
            statuses.footprint = preflight_status(availability.footprint);
        }
        if statuses.datasheet != BomArtifactState::Exported {
            statuses.datasheet = preflight_status(availability.datasheet);
        }
    }
    // 3D is never exported separately in BOM mode. Once detection finishes,
    // its column reports whether a model exists: "存在" or "缺失".
    statuses.model_3d = preflight_model_status(availability.model_3d);
}

async fn preflight_bom_row(
    row: &BomImportRow,
    target: &str,
    lceda: &LcedaClient,
    lcsc: &LcscClient,
    easyeda: &EasyedaApi,
) -> BomAvailability {
    if target.trim().eq_ignore_ascii_case("kicad") {
        let (product, component) = tokio::join!(
            lcsc.bom_product(&row.lcsc_id),
            easyeda.get_component_data(&row.lcsc_id)
        );
        let datasheet = product
            .ok()
            .and_then(|product| product.datasheet_url)
            .is_some_and(|url| !url.trim().is_empty());
        let Ok(data) = component else {
            return BomAvailability {
                datasheet,
                ..BomAvailability::default()
            };
        };
        return BomAvailability {
            schematic: build_ki_symbol(&data, "preview", "preview:preview".to_string()).is_ok(),
            footprint: build_ki_footprint(&data, "preview").is_ok(),
            model_3d: data
                .model_3d
                .as_ref()
                .is_some_and(|model| !model.uuid.trim().is_empty()),
            datasheet,
        };
    }

    // Altium: ask the search result which symbol/footprint/model records it
    // exposes, confirm the symbol/footprint documents answer, and use the
    // catalogue datasheet URL. This is a metadata-level availability probe;
    // no model or datasheet bytes are downloaded by preview.
    let (product, item) = tokio::join!(
        lcsc.bom_product(&row.lcsc_id),
        lceda.select_item(&row.lcsc_id, 1)
    );
    let datasheet = product
        .ok()
        .and_then(|product| product.datasheet_url)
        .is_some_and(|url| !url.trim().is_empty());
    let Ok(item) = item else {
        return BomAvailability {
            datasheet,
            ..BomAvailability::default()
        };
    };
    let symbol_uuid = item.symbol_uuid();
    let footprint_uuid = item.footprint_uuid();
    let symbol_detail = async {
        match symbol_uuid.as_deref() {
            Some(uuid) => lceda.component_detail(uuid).await.is_ok(),
            None => false,
        }
    };
    let footprint_detail = async {
        match footprint_uuid.as_deref() {
            Some(uuid) => lceda.component_detail(uuid).await.ok(),
            None => None,
        }
    };
    let (schematic, footprint_detail) = tokio::join!(symbol_detail, footprint_detail);
    let empty_footprint = Value::Null;
    let model_3d =
        !step_model_candidates(&item, footprint_detail.as_ref().unwrap_or(&empty_footprint))
            .is_empty();
    BomAvailability {
        schematic,
        footprint: footprint_detail.is_some(),
        model_3d,
        datasheet,
    }
}

/// Runs the preliminary downloadability check on a worker thread and fills the
/// per-row statuses as results arrive. Called by Refresh preview (and initial
/// import), never by the synchronous workbook parser itself.
pub fn spawn_bom_preflight(
    state: Arc<Mutex<BomRunState>>,
    rows: Vec<BomImportRow>,
    workbook_path: String,
    target: String,
    output_dir: String,
    parallel: usize,
) {
    let keys: Vec<String> = rows
        .iter()
        .map(|row| bom_status_key(&workbook_path, &target, &output_dir, row))
        .collect();
    let (generation, export_epoch, started_during_export) = {
        let Ok(mut run) = state.lock() else {
            return;
        };
        run.check_generation = run.check_generation.wrapping_add(1);
        let generation = run.check_generation;
        let export_epoch = run.export_epoch;
        let started_during_export = run.running;
        run.checking = true;
        run.check_message = Some("正在检测可下载性…".to_string());
        for key in &keys {
            let statuses = run.row_statuses.entry(key.clone()).or_default();
            statuses.model_3d = BomArtifactState::Checking;
            if !started_during_export {
                for slot in [
                    &mut statuses.schematic,
                    &mut statuses.footprint,
                    &mut statuses.datasheet,
                ] {
                    if *slot != BomArtifactState::Exported {
                        *slot = BomArtifactState::Checking;
                    }
                }
            }
        }
        (generation, export_epoch, started_during_export)
    };
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(_) => {
                if let Ok(mut run) = state.lock()
                    && run.check_generation == generation
                {
                    run.checking = false;
                    run.check_message = None;
                }
                return;
            }
        };
        runtime.block_on(async {
            let lceda = LcedaClient::new();
            let lcsc = LcscClient::new();
            let easyeda = EasyedaApi::new();
            let total = keys.len();
            let parallel = parallel.max(1).min(total.max(1));
            let (lceda_ref, lcsc_ref, easyeda_ref) = (&lceda, &lcsc, &easyeda);
            let (target_ref, keys_ref) = (&target, &keys);
            let jobs = stream::iter(rows.into_iter().enumerate().map(move |(index, row)| {
                let (lceda_ref, lcsc_ref, easyeda_ref) = (lceda_ref, lcsc_ref, easyeda_ref);
                let target_ref = target_ref;
                async move {
                    let availability =
                        preflight_bom_row(&row, target_ref, lceda_ref, lcsc_ref, easyeda_ref).await;
                    (index, availability)
                }
            }))
            .buffer_unordered(parallel);
            futures_util::pin_mut!(jobs);
            let mut completed = 0usize;
            while let Some((index, availability)) = jobs.next().await {
                let Ok(mut run) = state.lock() else {
                    break;
                };
                if run.check_generation != generation {
                    break;
                }
                let protect_export_results =
                    started_during_export || run.export_epoch != export_epoch;
                if let Some(statuses) = run.row_statuses.get_mut(&keys_ref[index]) {
                    apply_preflight(statuses, availability, protect_export_results);
                }
                completed += 1;
                run.check_message = Some(format!("正在检测可下载性 {completed}/{total}…"));
            }
            if let Ok(mut run) = state.lock()
                && run.check_generation == generation
            {
                run.checking = false;
                run.check_message = None;
            }
        });
    });
}

async fn run_bom_export(
    request: &BomExportRequest,
    state: &Arc<Mutex<BomRunState>>,
) -> Result<String, String> {
    let started = Instant::now();
    let batch_dir = create_export_batch_dir(&request.output_dir)?;
    let dirs = prepare_output_dirs(&batch_dir)?;
    if let Ok(mut run) = state.lock() {
        run.output_dir = batch_dir.display().to_string();
    }
    let schematic_dir = &dirs[0].1;
    let footprint_dir = &dirs[1].1;
    let datasheet_dir = &dirs[2].1;
    let lceda = LcedaClient::new();
    let lcsc = LcscClient::new();
    let easyeda = EasyedaApi::new();
    let models = Arc::new(ModelCleanup::new(request.remove_model_logo));
    let total = request.rows.len();
    let parallel = request.parallel.max(1).min(total.max(1));
    let output_context = request.output_dir.to_string_lossy().into_owned();

    // BOM rows are independent (their library stems are checked for duplicates
    // when the workbook is read), so fetch and export several at once. The
    // previous row-by-row loop waited for every network round trip in order.
    let (lceda_ref, lcsc_ref, easyeda_ref, models_ref) = (&lceda, &lcsc, &easyeda, &models);
    let jobs = stream::iter(request.rows.iter().enumerate().map(move |(index, row)| {
        let (lceda_ref, lcsc_ref, easyeda_ref, models_ref) =
            (lceda_ref, lcsc_ref, easyeda_ref, models_ref);
        async move {
            let result = export_bom_row(
                request,
                row,
                schematic_dir,
                footprint_dir,
                datasheet_dir,
                lceda_ref,
                lcsc_ref,
                easyeda_ref,
                models_ref,
            )
            .await;
            (index, result)
        }
    }))
    .buffer_unordered(parallel);
    futures_util::pin_mut!(jobs);
    let mut completed = 0usize;
    let mut ordered: Vec<(usize, BomRowReport)> = Vec::with_capacity(total);
    while let Some((index, mut report)) = jobs.next().await {
        let row = &request.rows[index];
        let key = bom_status_key(
            &request.workbook_path,
            &request.target,
            &output_context,
            row,
        );
        if let Ok(mut run) = state.lock() {
            // Export never writes a separate 3D file in BOM mode. Preserve the
            // availability result produced by Refresh preview (`Present` =
            // exists, `Missing` = does not exist, `Checking` = still probing).
            report.statuses.model_3d = run
                .row_statuses
                .get(&key)
                .map(|statuses| statuses.model_3d)
                .unwrap_or_default();
            if report.statuses.all_exported() {
                run.exported_rows.insert(key.clone());
            } else {
                run.exported_rows.remove(&key);
            }
            run.row_statuses.insert(key, report.statuses);
        }
        completed += 1;
        update_progress(
            state,
            completed,
            format!(
                "已完成 {completed}/{total}：{}（{}）",
                row.lcsc_id,
                row.library_name()
            ),
        );
        ordered.push((index, report));
    }
    ordered.sort_by_key(|(index, _)| *index);

    let mut failed = Vec::new();
    let mut warnings = Vec::new();
    let mut manifest_rows = Vec::with_capacity(total);
    let mut artifact_counts = [0usize; 3];
    let mut model_available = 0usize;
    let mut complete_rows = 0usize;
    for (index, report) in ordered {
        let row = &request.rows[index];
        let library = row.library_name();
        if report.statuses.all_exported() {
            complete_rows += 1;
        }
        for (count, state) in artifact_counts
            .iter_mut()
            .zip(report.statuses.export_values())
        {
            if state == BomArtifactState::Exported {
                *count += 1;
            }
        }
        if report.statuses.model_3d == BomArtifactState::Present {
            model_available += 1;
        }
        for (artifact_state, message) in report.notices {
            let line = format!(
                "第 {} 行 {}（{}）：{message}",
                row.excel_row, row.lcsc_id, library
            );
            if artifact_state == BomArtifactState::Failed {
                failed.push(line);
            } else {
                warnings.push(line);
            }
        }
        manifest_rows.push(BomManifestRow {
            key: bom_status_key(
                &request.workbook_path,
                &request.target,
                &output_context,
                row,
            ),
            library,
            statuses: report.statuses,
        });
    }

    if let Ok(mut state) = state.lock() {
        state.current = total;
        state.failed = failed.clone();
        state.warnings = warnings.clone();
    }
    let manifest_error = write_status_manifest(&batch_dir, request, manifest_rows).err();

    let mut lines = vec![
        if complete_rows == total && total > 0 {
            "Status: Success".to_string()
        } else {
            "Status: Completed with errors".to_string()
        },
        format!("BOM 行数: {total}"),
        format!("完整导出: {complete_rows}/{total} 行"),
        format!(
            "原理图: {}/{} | 封装: {}/{} | 规格书: {}/{} | 3D 存在: {}/{}",
            artifact_counts[0],
            total,
            artifact_counts[1],
            total,
            artifact_counts[2],
            total,
            model_available,
            total
        ),
        format!("耗时: {:.1}s", started.elapsed().as_secs_f32()),
        format!("本次导出文件夹: {}", batch_dir.display()),
        format!("EDA 目标: {}", target_label(&request.target)),
        format!("并行行数: {parallel}"),
    ];
    if let Some(error) = manifest_error {
        lines.push(format!("状态保存失败: {error}"));
    }
    for message in &failed {
        lines.push(format!("失败: {message}"));
    }
    for message in &warnings {
        lines.push(format!("缺失: {message}"));
    }
    Ok(lines.join("\n"))
}

async fn export_bom_datasheet(
    lcsc: &LcscClient,
    product: &LcscBomProduct,
    library: &str,
    datasheet_dir: &Path,
) -> ArtifactOutcome {
    let Some(url) = product.datasheet_url.as_deref() else {
        return ArtifactOutcome::missing("嘉立创未提供规格书下载地址");
    };
    let url = if let Some(rest) = url.strip_prefix("//") {
        format!("https:{rest}")
    } else {
        url.to_string()
    };
    let path = datasheet_dir.join(format!("{library}.pdf"));
    match lcsc.download_datasheet(&url, &path).await {
        Ok(()) => ArtifactOutcome::exported(),
        Err(error) => {
            ArtifactOutcome::failed(format!("规格书下载失败（{}）：{error}", path.display()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn export_bom_row(
    request: &BomExportRequest,
    row: &BomImportRow,
    schematic_dir: &Path,
    footprint_dir: &Path,
    datasheet_dir: &Path,
    lceda: &LcedaClient,
    lcsc: &LcscClient,
    easyeda: &EasyedaApi,
    models: &Arc<ModelCleanup>,
) -> BomRowReport {
    let library = row.library_name();
    let target = request.target.trim().to_ascii_lowercase();
    if target == "cadence" {
        let mut report = BomRowReport::default();
        report.fail_all("BOM 导出模式目前支持 Altium 和 KiCad；Cadence 请使用普通导出");
        return report;
    }
    let kicad = target == "kicad";

    // The catalogue metadata and the LCEDA item are independent; fetching them
    // together saves a full round trip for every Altium part.
    let item_future = async {
        if kicad {
            Ok(None)
        } else {
            lceda.select_item(&row.lcsc_id, 1).await.map(Some)
        }
    };
    let (product_result, item_result) = tokio::join!(lcsc.bom_product(&row.lcsc_id), item_future);
    let product = match product_result {
        Ok(product) => product,
        Err(error) => {
            let mut report = BomRowReport::default();
            report.fail_all(&format!("查询嘉立创商品信息失败：{error}"));
            return report;
        }
    };
    let custom = custom_params_for_row(row, &product);

    let datasheet = export_bom_datasheet(lcsc, &product, &library, datasheet_dir);
    let libraries = async {
        if kicad {
            export_kicad_bom_libraries(
                easyeda,
                row,
                &custom,
                &library,
                schematic_dir,
                footprint_dir,
            )
            .await
        } else {
            match item_result {
                Ok(Some(item)) => {
                    export_altium_bom_libraries(
                        request,
                        &custom,
                        row,
                        &library,
                        &item,
                        lceda,
                        models,
                        schematic_dir,
                        footprint_dir,
                    )
                    .await
                }
                Ok(None) => unreachable!("Altium item lookup always returns Some"),
                Err(error) => {
                    let mut report = BomRowReport::default();
                    report.fail_all(&format!("定位物料失败：{error}"));
                    report
                }
            }
        }
    };
    let (datasheet, mut report) = tokio::join!(datasheet, libraries);
    report.set(BomArtifact::Datasheet, datasheet);
    report
}

#[allow(clippy::too_many_arguments)]
async fn export_altium_bom_libraries(
    request: &BomExportRequest,
    custom: &CustomSchParams,
    row: &BomImportRow,
    library: &str,
    item: &SearchItem,
    lceda: &LcedaClient,
    models: &Arc<ModelCleanup>,
    schematic_dir: &Path,
    footprint_dir: &Path,
) -> BomRowReport {
    let mut report = BomRowReport::default();
    let symbol_uuid = item.symbol_uuid();
    let footprint_uuid = item.footprint_uuid();

    // Symbol and footprint documents are also independent; request both now
    // instead of waiting for the symbol before even asking for the footprint.
    let symbol_detail = async {
        match symbol_uuid.as_deref() {
            Some(uuid) => Some(lceda.component_detail(uuid).await),
            None => None,
        }
    };
    let footprint_detail = async {
        match footprint_uuid.as_deref() {
            Some(uuid) => Some(lceda.component_detail(uuid).await),
            None => None,
        }
    };
    let (symbol_detail, footprint_detail) = tokio::join!(symbol_detail, footprint_detail);

    match symbol_detail {
        None => report.set(
            BomArtifact::Schematic,
            ArtifactOutcome::missing("该物料没有原理图符号"),
        ),
        Some(Err(error)) => report.set(
            BomArtifact::Schematic,
            ArtifactOutcome::failed(format!("获取原理图符号失败：{error}")),
        ),
        Some(Ok(symbol_data)) => {
            // Altium shows the library component name as Design Item ID. BOM
            // export copies the whole fourth column there; the catalogue's
            // product model is no longer used. The output file stays named
            // after the user's PLM `<料号>_A` stem.
            let symbol_name = if row.design_item_id.trim().is_empty() {
                library.to_string()
            } else {
                english_commas(row.design_item_id.trim())
            };
            let description = row.schematic_description();
            let built = build_schlib_component_from_detail_with_color(
                item,
                &symbol_data,
                symbol_name.as_str(),
                Some(library),
                Some(&format!("{library}.PcbLib")),
                None,
                color_bgr(request.schematic_stroke_color),
                fill_bgr(request.schematic_fill_color),
                custom,
                Some(description.as_str()),
            );
            let outcome = match built {
                Err(error) => ArtifactOutcome::failed(format!("生成原理图库失败：{error}")),
                Ok(component) => {
                    let schematic_path = schematic_dir.join(format!("{library}.SchLib"));
                    match write_schlib_with_version(&component, &schematic_path, request.ad_version)
                    {
                        Ok(()) => ArtifactOutcome::exported(),
                        Err(error) => ArtifactOutcome::failed(format!(
                            "写入 {} 失败：{error}",
                            schematic_path.display()
                        )),
                    }
                }
            };
            report.set(BomArtifact::Schematic, outcome);
        }
    }

    let footprint_source = match footprint_uuid {
        None => FootprintSource::Missing,
        Some(_) => match footprint_detail {
            Some(Ok(data)) => FootprintSource::Ready(data),
            Some(Err(error)) => FootprintSource::Failed(format!("获取 PCB 封装失败：{error}")),
            None => FootprintSource::Missing,
        },
    };

    match footprint_source {
        FootprintSource::Ready(footprint_data) => {
            // Keep the 3D model inside Altium's PcbLib, where Altium Designer
            // needs it. BOM mode still does not write a separate 3D file.
            let generated =
                build_pcblib_library_from_detail(lceda, item, &footprint_data, library, models)
                    .await;
            let outcome = match generated {
                Err(error) => ArtifactOutcome::failed(format!("生成封装库失败：{error}")),
                Ok(footprint_library) => {
                    let footprint_path = footprint_dir.join(format!("{library}.PcbLib"));
                    match write_pcblib(&footprint_library, &footprint_path) {
                        Ok(()) => ArtifactOutcome::exported(),
                        Err(error) => ArtifactOutcome::failed(format!(
                            "写入 {} 失败：{error}",
                            footprint_path.display()
                        )),
                    }
                }
            };
            report.set(BomArtifact::Footprint, outcome);
        }
        FootprintSource::Missing => report.set(
            BomArtifact::Footprint,
            ArtifactOutcome::missing("该物料没有 PCB 封装"),
        ),
        FootprintSource::Failed(error) => {
            report.set(BomArtifact::Footprint, ArtifactOutcome::failed(error))
        }
    }
    report
}

#[allow(clippy::too_many_arguments)]
async fn export_kicad_bom_libraries(
    easyeda: &EasyedaApi,
    row: &BomImportRow,
    custom: &CustomSchParams,
    library: &str,
    schematic_dir: &Path,
    footprint_dir: &Path,
) -> BomRowReport {
    let mut report = BomRowReport::default();
    let component_data = match easyeda.get_component_data(&row.lcsc_id).await {
        Ok(data) => data,
        Err(error) => {
            report.fail_all(&format!("获取嘉立创元件数据失败：{error}"));
            return report;
        }
    };

    let symbol_outcome = async {
        let symbol_library = KicadLibraryOptions {
            output: schematic_dir.to_path_buf(),
            library_name: Some(library.to_string()),
            symbol_lib: None,
            footprint_lib: None,
            model_lib: None,
        };
        let manager = match LibraryManager::from_options(&symbol_library) {
            Ok(manager) => manager,
            Err(error) => return ArtifactOutcome::failed(error.to_string()),
        };
        let mut symbol =
            match build_ki_symbol(&component_data, library, format!("{library}:{library}")) {
                Ok(symbol) => symbol,
                Err(error) => {
                    return ArtifactOutcome::failed(format!("生成 KiCad 符号失败：{error}"));
                }
            };
        apply_custom_parameters(&mut symbol, custom);
        apply_bom_symbol_fields(&mut symbol, row);
        let symbol_text = match SymbolExporter::new(KicadVersion::V6).export(&symbol) {
            Ok(text) => text,
            Err(error) => {
                return ArtifactOutcome::failed(format!("生成 KiCad 符号库失败：{error}"));
            }
        };
        let symbol_path = schematic_dir.join(format!("{library}.kicad_sym"));
        match manager.add_or_update_component(&symbol_path, library, &symbol_text, true) {
            Ok(_) => ArtifactOutcome::exported(),
            Err(error) => {
                ArtifactOutcome::failed(format!("写入 {} 失败：{error}", symbol_path.display()))
            }
        }
    };
    let footprint_outcome = async {
        let footprint = match build_ki_footprint(&component_data, library) {
            Ok(footprint) => footprint,
            Err(error) => return ArtifactOutcome::failed(format!("生成 KiCad 封装失败：{error}")),
        };
        let footprint_text = match FootprintExporter::new().export(&footprint) {
            Ok(text) => text,
            Err(error) => {
                return ArtifactOutcome::failed(format!("生成 KiCad 封装库失败：{error}"));
            }
        };
        let pretty_dir = footprint_dir.join(format!("{library}.pretty"));
        if let Err(error) = fs::create_dir_all(&pretty_dir) {
            return ArtifactOutcome::failed(format!("无法创建 {}：{error}", pretty_dir.display()));
        }
        let footprint_path = pretty_dir.join(format!("{library}.kicad_mod"));
        match fs::write(&footprint_path, footprint_text) {
            Ok(()) => ArtifactOutcome::exported(),
            Err(error) => {
                ArtifactOutcome::failed(format!("写入 {} 失败：{error}", footprint_path.display()))
            }
        }
    };
    let (symbol_outcome, footprint_outcome) = tokio::join!(symbol_outcome, footprint_outcome);
    report.set(BomArtifact::Schematic, symbol_outcome);
    report.set(BomArtifact::Footprint, footprint_outcome);
    report
}

/// BOM symbols carry the workbook's five parameters and its Description only.
/// Drop the catalogue-only fields (notably the LCSC datasheet link) and set
/// Description from the second comma-separated field of the fourth column.
fn apply_bom_symbol_fields(symbol: &mut crate::kicad::KiSymbol, row: &BomImportRow) {
    symbol.description = row.schematic_description();
    symbol.datasheet.clear();
    symbol.manufacturer.clear();
    symbol.lcsc_id.clear();
    symbol.jlc_id.clear();
}

pub fn target_label(target: &str) -> &'static str {
    match target.trim().to_ascii_lowercase().as_str() {
        "kicad" => "KiCad",
        "altium" => "Altium",
        "cadence" => "Cadence",
        _ => "Altium",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "seex-bom-{name}-{}-{}.xlsx",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ))
    }

    #[test]
    fn reference_workbook_matches_the_in_app_guide_table() {
        let path = temp_path("reference");
        create_reference_workbook(&path).unwrap();
        let rows = read_sheet_text_rows(&path).unwrap();
        assert_eq!(rows.len(), 3);
        for (row_index, expected) in [
            REFERENCE_HEADER_ROW,
            REFERENCE_EXAMPLE_ROW,
            REFERENCE_INPUT_ROW,
        ]
        .iter()
        .enumerate()
        {
            let actual: Vec<&str> = rows[row_index].iter().map(String::as_str).collect();
            assert_eq!(actual, expected.as_slice(), "row {}", row_index + 1);
        }
        let error = read_bom_excel(&path).unwrap_err();
        assert!(error.contains("第三行"), "{error}");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reference_working_copy_keeps_the_template_untouched() {
        let dir = std::env::temp_dir().join(format!(
            "seex-bom-reference-copy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let template = dir.join("BOM参考表.xlsx");
        create_reference_workbook(&template).unwrap();
        let before = fs::read(&template).unwrap();
        let copy = working_copy_beside(&template).unwrap();
        assert_ne!(copy, template);
        assert_eq!(fs::read(&template).unwrap(), before);
        assert_eq!(
            read_sheet_text_rows(&copy).unwrap(),
            read_sheet_text_rows(&template).unwrap()
        );
        assert!(
            copy.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("编辑副本")
        );
        // A later generation must create another file and leave the earlier
        // editable copy exactly as the user left it.
        fs::write(&copy, b"user-edited-copy").unwrap();
        let second = working_copy_beside(&template).unwrap();
        assert_ne!(second, copy);
        assert_eq!(fs::read(&copy).unwrap(), b"user-edited-copy");
        assert_eq!(
            read_sheet_text_rows(&second).unwrap(),
            read_sheet_text_rows(&template).unwrap()
        );
        assert_eq!(fs::read(&template).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generating_a_reference_copy_creates_only_one_workbook() {
        let dir = std::env::temp_dir().join(format!(
            "seex-bom-reference-only-copy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let copy = working_copy_in(&dir).unwrap();
        let files: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(files, vec![copy.file_name().unwrap().to_os_string()]);
        let rows = read_sheet_text_rows(&copy).unwrap();
        assert_eq!(rows[0], REFERENCE_HEADER_ROW);
        assert_eq!(rows[1], REFERENCE_EXAMPLE_ROW);
        assert_eq!(rows[2], REFERENCE_INPUT_ROW);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn working_copy_uses_the_guide_layout_even_with_a_legacy_template() {
        let dir = std::env::temp_dir().join(format!(
            "seex-bom-reference-legacy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let template = dir.join("BOM参考表.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "层次(2：插件，3：贴片)").unwrap();
        sheet.write_string(0, 1, "嘉立创编号").unwrap();
        sheet
            .write_string(0, 2, "\"料号,物料描述\"，从PLM复制")
            .unwrap();
        sheet
            .write_string(
                1,
                2,
                "20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)",
            )
            .unwrap();
        sheet.write_string(1, 3, "实例，保持不动").unwrap();
        workbook.save(&template).unwrap();
        let before = fs::read(&template).unwrap();
        let copy = working_copy_beside(&template).unwrap();
        assert_eq!(fs::read(&template).unwrap(), before);
        let rows = read_sheet_text_rows(&copy).unwrap();
        for (row_index, expected) in [
            REFERENCE_HEADER_ROW,
            REFERENCE_EXAMPLE_ROW,
            REFERENCE_INPUT_ROW,
        ]
        .iter()
        .enumerate()
        {
            let actual: Vec<&str> = rows[row_index].iter().map(String::as_str).collect();
            assert_eq!(actual, expected.as_slice(), "row {}", row_index + 1);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_data_only_from_row_three_and_ignores_prompt_and_example() {
        let path = temp_path("row-three");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet
            .write_string(0, 0, "第一行提示：层次、嘉立创编号、管脚号命名、自定义名称")
            .unwrap();
        sheet.write_string(1, 0, "NOT-A-VALID-ID").unwrap();
        sheet.write_string(2, 0, "电源").unwrap();
        sheet.write_string(2, 1, "C2040").unwrap();
        sheet.write_string(2, 2, "u").unwrap();
        sheet
            .write_string(2, 3, "RP2040,具体参数,包含逗号")
            .unwrap();
        sheet.write_string(3, 0, "接口").unwrap();
        sheet.write_string(3, 1, "C25744").unwrap();
        sheet.write_string(3, 2, "LED?").unwrap();
        sheet.write_string(3, 3, "RES-1,10k").unwrap();
        workbook.save(&path).unwrap();
        let rows = read_bom_excel(&path).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].excel_row, 3);
        assert_eq!(rows[0].hierarchy, "电源");
        assert_eq!(rows[0].pin_prefix, "U?");
        assert_eq!(rows[0].part_number, "RP2040");
        assert_eq!(rows[0].detail, "具体参数,包含逗号");
        assert_eq!(rows[0].design_item_id, "RP2040,具体参数,包含逗号");
        assert_eq!(rows[0].description, "具体参数");
        assert_eq!(rows[1].excel_row, 4);
        assert_eq!(rows[1].lcsc_id, "C25744");
        assert_eq!(rows[1].pin_prefix, "LED?");
        assert_eq!(rows[1].design_item_id, "RES-1,10k");
        // One comma only: everything after it is the Description.
        assert_eq!(rows[1].description, "10k");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn old_three_column_workbook_still_reads_without_pin_override() {
        let path = temp_path("old-layout");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "层次").unwrap();
        sheet.write_string(0, 1, "嘉立创编号").unwrap();
        sheet.write_string(0, 2, "料号,物料描述").unwrap();
        sheet.write_string(1, 0, "示例").unwrap();
        sheet.write_string(2, 0, "电源").unwrap();
        sheet.write_string(2, 1, "C2040").unwrap();
        sheet.write_string(2, 2, "RP2040,具体参数").unwrap();
        workbook.save(&path).unwrap();
        let rows = read_bom_excel(&path).unwrap();
        assert_eq!(rows[0].pin_prefix, "");
        assert_eq!(rows[0].part_number, "RP2040");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn every_export_gets_its_own_batch_folder() {
        let root = std::env::temp_dir().join(format!(
            "seex-bom-batch-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let first = create_export_batch_dir(&root).unwrap();
        let second = create_export_batch_dir(&root).unwrap();
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(root.as_path()));
        assert_eq!(second.parent(), Some(root.as_path()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn library_names_append_a_without_doubling_it() {
        assert_eq!(library_name_for_part_number("RP2040"), "RP2040_A");
        assert_eq!(library_name_for_part_number("  SIM-001  "), "SIM-001_A");
        assert_eq!(library_name_for_part_number("SIM-001_A"), "SIM-001_A");
        assert_eq!(library_name_for_part_number("A/B"), "A_B_A");
    }

    #[test]
    fn splits_custom_name_at_first_ascii_or_wide_comma() {
        assert_eq!(
            split_custom_name("X1,8-bit MCU, 16KB flash"),
            Some(("X1".to_string(), "8-bit MCU, 16KB flash".to_string()))
        );
        assert_eq!(
            split_custom_name("X2，具体参数"),
            Some(("X2".to_string(), "具体参数".to_string()))
        );
        let full_description = "贴片IC,电压检测芯片,ME2808A22M3G,MICRONE(南京微盟)";
        assert_eq!(
            split_custom_name(&format!("20123923,{full_description}")),
            Some(("20123923".to_string(), full_description.to_string()))
        );
        assert_eq!(split_custom_name("no comma"), None);
        assert_eq!(split_custom_name(",detail"), None);
    }

    #[test]
    fn description_is_the_field_before_the_second_comma() {
        assert_eq!(
            description_from_custom_name(
                "20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)"
            )
            .as_deref(),
            Some("贴片IC")
        );
        assert_eq!(
            description_from_custom_name(" 20123923 ， 贴片IC ，电压检测芯片 ").as_deref(),
            Some("贴片IC")
        );
        assert_eq!(
            description_from_custom_name("RP2040,具体参数").as_deref(),
            Some("具体参数")
        );
        assert_eq!(description_from_custom_name("no comma"), None);
        assert_eq!(
            description_from_custom_name(",leading").as_deref(),
            Some("leading")
        );
    }

    #[test]
    fn bom_symbol_fields_turn_chinese_commas_into_english_ones() {
        let row = BomImportRow {
            excel_row: 3,
            hierarchy: "主板".into(),
            lcsc_id: "C12345".into(),
            pin_prefix: "U?".into(),
            part_number: "20123923".into(),
            detail: "贴片IC，电压检测芯片，ME2808A22M3G".into(),
            design_item_id: "20123923，贴片IC，电压检测芯片，ME2808A22M3G".into(),
            description: "贴片IC，电压检测芯片".into(),
        };
        assert_eq!(
            row.schematic_description(),
            "贴片IC,电压检测芯片".to_string()
        );
        assert_eq!(
            english_commas(&row.design_item_id),
            "20123923,贴片IC,电压检测芯片,ME2808A22M3G"
        );
        let custom = custom_params_for_row(&row, &example_bom_product());
        let material = custom
            .parameters
            .iter()
            .find(|parameter| parameter.name == "物料描述")
            .expect("物料描述 parameter");
        assert_eq!(material.value, "贴片IC,电压检测芯片,ME2808A22M3G");
    }

    #[test]
    fn pin_prefix_accepts_letters_and_appends_one_question_mark() {
        assert_eq!(normalize_pin_prefix("J").as_deref(), Some("J?"));
        assert_eq!(normalize_pin_prefix(" led ").as_deref(), Some("LED?"));
        assert_eq!(normalize_pin_prefix("U?").as_deref(), Some("U?"));
        assert_eq!(normalize_pin_prefix("tp？").as_deref(), Some("TP?"));
        assert_eq!(normalize_pin_prefix(""), None);
        assert_eq!(normalize_pin_prefix("J1"), None);
        assert_eq!(normalize_pin_prefix("端"), None);
    }

    #[test]
    fn status_key_changes_with_row_or_export_context() {
        let row = BomImportRow {
            excel_row: 3,
            hierarchy: "电源".into(),
            lcsc_id: "C2040".into(),
            pin_prefix: "U?".into(),
            part_number: "RP2040".into(),
            detail: "具体参数".into(),
            design_item_id: "RP2040,具体参数".into(),
            description: "具体参数".into(),
        };
        let key = bom_status_key("E:/bom.xlsx", "altium", "E:/out", &row);
        assert_eq!(
            key,
            bom_status_key("e:\\BOM.xlsx", "ALTIUM", "e:\\OUT", &row)
        );
        let mut edited = row.clone();
        edited.detail.push_str("2");
        assert_ne!(
            key,
            bom_status_key("E:/bom.xlsx", "altium", "E:/out", &edited)
        );
        assert_ne!(
            key,
            bom_status_key("E:/bom.xlsx", "altium", "E:/other", &row)
        );
    }

    #[test]
    fn fixed_custom_parameters_are_written_in_order() {
        let row = BomImportRow {
            excel_row: 2,
            hierarchy: "电源".into(),
            lcsc_id: "C2040".into(),
            pin_prefix: "J?".into(),
            part_number: "RP2040".into(),
            detail: "ARM Cortex-M0+".into(),
            design_item_id: "RP2040,ARM Cortex-M0+".into(),
            description: "ARM Cortex-M0+".into(),
        };
        let product = LcscBomProduct {
            sku: "C2040".into(),
            product_model: "RP2040".into(),
            package: "LQFN-56(7x7)".into(),
            weight_grams: 0.18,
            datasheet_url: None,
        };
        let custom = custom_params_for_row(&row, &product);
        assert!(custom.is_active());
        assert_eq!(custom.designator_override().as_deref(), Some("J?"));
        assert_eq!(
            custom.rows(),
            vec![
                ("层次".to_string(), "电源".to_string()),
                ("尺寸规格".to_string(), "LQFN-56(7x7)".to_string()),
                ("料号".to_string(), "RP2040".to_string()),
                ("物料描述".to_string(), "ARM Cortex-M0+".to_string()),
                ("重量".to_string(), "0.18".to_string()),
            ]
        );
    }

    fn example_bom_row() -> BomImportRow {
        BomImportRow {
            excel_row: 3,
            hierarchy: "3".into(),
            lcsc_id: "C12345".into(),
            pin_prefix: "U?".into(),
            part_number: "20123923".into(),
            detail: "贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)".into(),
            design_item_id: "20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)".into(),
            description: "贴片IC".into(),
        }
    }

    fn example_bom_product() -> LcscBomProduct {
        LcscBomProduct {
            sku: "C12345".into(),
            product_model: "ME2808A22M3G".into(),
            package: "SOT-23-3".into(),
            weight_grams: 0.05,
            datasheet_url: Some("https://www.lcsc.com/datasheet/C12345.pdf".into()),
        }
    }

    #[test]
    fn bom_altium_symbol_uses_workbook_design_item_id_and_description_only() {
        let row = example_bom_row();
        let custom = custom_params_for_row(&row, &example_bom_product());
        let item = SearchItem {
            index: 0,
            display_title: "ME2808A22M3G".into(),
            title: String::new(),
            manufacturer: "MICRONE".into(),
            model_uuid: None,
            raw: serde_json::json!({
                "product_code": "C12345",
                "description": "Catalogue description from LCSC",
                "attributes": {
                    "Manufacturer Part": "ME2808A22M3G",
                    "LCSC Part Name": "Catalogue description from LCSC",
                    "Voltage": "5V"
                }
            }),
        };
        let symbol_data = serde_json::json!({
            "result": {
                "description": "Catalogue description from LCSC",
                "dataStr": r#"["DOCTYPE","SYMBOL","1.1"]
["PART","U.1",{"BBOX":[-10,-10,10,10]}]
["RECT","body",-10,-10,10,10,0,0,0,"st1",0]
["ATTR","root1","","Symbol","TEST",false,false,null,null,0,"st3",0]
["ATTR","root2","","Designator","U?",false,false,null,null,0,"st3",0]
["PIN","p1",1,null,-20,0,10,0,null,0,0,1]
["ATTR","p1n","p1","NAME","A",false,true,-5,0,0,"st3",0]
["ATTR","p1d","p1","NUMBER","1",false,true,-10,0,0,"st4",0]"#
            }
        });

        let component = build_schlib_component_from_detail_with_color(
            &item,
            &symbol_data,
            &row.design_item_id,
            Some(&row.library_name()),
            Some("20123923_A.PcbLib"),
            None,
            0,
            0,
            &custom,
            Some(row.schematic_description().as_str()),
        )
        .unwrap();

        assert_eq!(component.schlib_name(), row.design_item_id);
        let data = component.schlib_data_bytes();
        let text = String::from_utf8_lossy(&data);
        assert!(
            text.contains(&format!("%UTF8%LIBREFERENCE={}", row.design_item_id)),
            "{text}"
        );
        assert!(
            text.contains(&format!("%UTF8%DESIGNITEMID={}", row.design_item_id)),
            "{text}"
        );
        assert!(text.contains("%UTF8%COMPONENTDESCRIPTION=贴片IC"), "{text}");
        for (name, value) in custom.rows() {
            assert!(text.contains(&name), "missing parameter {name}");
            assert!(text.contains(&value), "missing value {value}");
        }
        assert!(!text.contains("Catalogue description"));
        assert!(!text.contains("lcsc.com"));
        assert!(!text.contains("ComponentLink1"));
        assert!(!text.contains("Supplier 1"));
        assert!(!text.contains("Voltage"));

        // The Unicode component name and Description also survive a full
        // SchLib write/read round trip.
        let path = temp_path("unicode-schlib");
        write_schlib_with_version(&component, &path, AdLibVersion::Modern).unwrap();
        let records = crate::altium::merge::read_schlib_records(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, row.design_item_id);
        assert_eq!(records[0].description, "贴片IC");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn bom_kicad_symbol_drops_catalogue_link_and_uses_workbook_fields() {
        let row = example_bom_row();
        let custom = custom_params_for_row(&row, &example_bom_product());
        let mut symbol = crate::kicad::KiSymbol {
            name: "20123923_A".into(),
            reference: "U".into(),
            value: "ME2808A22M3G".into(),
            description: "Catalogue description from LCSC".into(),
            footprint: "20123923_A:20123923_A".into(),
            datasheet: "https://www.lcsc.com/product-detail/C12345.html".into(),
            manufacturer: "MICRONE".into(),
            lcsc_id: "C12345".into(),
            jlc_id: "C12345".into(),
            extra_properties: Vec::new(),
            units: Vec::new(),
            pins: Vec::new(),
            rectangles: Vec::new(),
            circles: Vec::new(),
            arcs: Vec::new(),
            polylines: Vec::new(),
            texts: Vec::new(),
        };
        apply_custom_parameters(&mut symbol, &custom);
        apply_bom_symbol_fields(&mut symbol, &row);

        assert_eq!(symbol.description, "贴片IC");
        assert!(symbol.datasheet.is_empty());
        assert!(symbol.manufacturer.is_empty());
        assert!(symbol.lcsc_id.is_empty());
        assert!(symbol.jlc_id.is_empty());
        assert_eq!(symbol.extra_properties.len(), CUSTOM_PARAMETER_NAMES.len());

        let text = SymbolExporter::new(KicadVersion::V6)
            .export(&symbol)
            .unwrap();
        assert!(text.contains("\"Description\"\n      \"贴片IC\""), "{text}");
        assert!(!text.contains("lcsc.com"), "{text}");
        assert!(!text.contains("\"Manufacturer\""), "{text}");
        assert!(!text.contains("\"LCSC Part\""), "{text}");
        assert!(!text.contains("\"JLC Part\""), "{text}");
        for (name, value) in custom.rows() {
            assert!(text.contains(&format!("\"{name}\"")), "{name}");
            assert!(text.contains(&format!("\"{value}\"")), "{value}");
        }
    }

    #[test]
    fn export_status_counts_only_the_three_exported_artifacts() {
        let mut report = BomRowReport::default();
        report.set(BomArtifact::Schematic, ArtifactOutcome::exported());
        report.set(BomArtifact::Footprint, ArtifactOutcome::exported());
        report.set(
            BomArtifact::Datasheet,
            ArtifactOutcome::failed("下载规格书失败"),
        );
        assert_eq!(report.statuses.exported_count(), 2);
        assert!(!report.statuses.all_exported());
        assert_eq!(report.statuses.datasheet, BomArtifactState::Failed);
        assert_eq!(report.notices.len(), 1);
        assert!(
            report
                .notices
                .iter()
                .any(|(_, text)| text.starts_with("规格书："))
        );
    }

    #[test]
    fn preflight_marks_export_artifacts_pending_and_3d_present_or_missing() {
        let mut statuses = BomArtifactStatuses {
            schematic: BomArtifactState::Checking,
            footprint: BomArtifactState::Checking,
            model_3d: BomArtifactState::Checking,
            datasheet: BomArtifactState::Checking,
        };
        apply_preflight(
            &mut statuses,
            BomAvailability {
                schematic: true,
                footprint: false,
                model_3d: true,
                datasheet: true,
            },
            false,
        );
        assert_eq!(statuses.schematic, BomArtifactState::Pending);
        assert_eq!(statuses.footprint, BomArtifactState::Missing);
        assert_eq!(statuses.model_3d, BomArtifactState::Present);
        assert_eq!(statuses.datasheet, BomArtifactState::Pending);
        // Availability of the 3D model is not a completed export: it must not
        // make the row look fully exported.
        assert_eq!(statuses.exported_count(), 0);
        assert!(!statuses.all_exported());

        // A file already exported stays 已导出 even when the source check says
        // unavailable later; the 3D result is still only 存在 / 缺失.
        statuses.schematic = BomArtifactState::Exported;
        apply_preflight(
            &mut statuses,
            BomAvailability {
                schematic: false,
                footprint: true,
                model_3d: false,
                datasheet: true,
            },
            false,
        );
        assert_eq!(statuses.schematic, BomArtifactState::Exported);
        assert_eq!(statuses.footprint, BomArtifactState::Pending);
        assert_eq!(statuses.model_3d, BomArtifactState::Missing);
        assert_eq!(statuses.datasheet, BomArtifactState::Pending);
        assert_eq!(statuses.exported_count(), 1);
        assert!(!statuses.all_exported());

        // A probe that finishes after an export started may fill only the 3D
        // result ("存在" here) and must leave the real export results alone.
        statuses.schematic = BomArtifactState::Pending;
        statuses.footprint = BomArtifactState::Failed;
        statuses.datasheet = BomArtifactState::Exported;
        apply_preflight(
            &mut statuses,
            BomAvailability {
                schematic: true,
                footprint: true,
                model_3d: true,
                datasheet: false,
            },
            true,
        );
        assert_eq!(statuses.schematic, BomArtifactState::Pending);
        assert_eq!(statuses.footprint, BomArtifactState::Failed);
        assert_eq!(statuses.datasheet, BomArtifactState::Exported);
        assert_eq!(statuses.model_3d, BomArtifactState::Present);
        // Even a successful 3D availability result never counts as exported.
        assert_eq!(statuses.exported_count(), 1);
        assert!(!statuses.all_exported());
    }

    #[test]
    fn refresh_reconciles_each_artifact_with_disk_and_uses_newest_batch() {
        let root = std::env::temp_dir().join(format!(
            "seex-bom-status-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        let row = BomImportRow {
            excel_row: 3,
            hierarchy: "电源".into(),
            lcsc_id: "C2040".into(),
            pin_prefix: "U?".into(),
            part_number: "RP2040".into(),
            detail: "ARM Cortex-M0+".into(),
            design_item_id: "RP2040,ARM Cortex-M0+".into(),
            description: "ARM Cortex-M0+".into(),
        };
        let library = row.library_name();
        let request = BomExportRequest {
            rows: vec![row.clone()],
            workbook_path: "E:/bom.xlsx".into(),
            target: "altium".into(),
            output_dir: root.clone(),
            schematic_stroke_color: [0, 0, 0],
            schematic_fill_color: None,
            remove_model_logo: true,
            parallel: 1,
            ad_version: AdLibVersion::Modern,
        };
        let key = bom_status_key(
            &request.workbook_path,
            &request.target,
            &root.to_string_lossy(),
            &row,
        );
        let first = create_export_batch_dir(&root).unwrap();
        let dirs = prepare_output_dirs(&first).unwrap();
        assert_eq!(dirs.len(), 3);
        // Two real files, and no datasheet yet.
        fs::write(dirs[0].1.join(format!("{library}.SchLib")), b"symbol").unwrap();
        fs::write(dirs[1].1.join(format!("{library}.PcbLib")), b"footprint").unwrap();
        let statuses = BomArtifactStatuses {
            schematic: BomArtifactState::Exported,
            footprint: BomArtifactState::Exported,
            model_3d: BomArtifactState::Pending,
            datasheet: BomArtifactState::Pending,
        };
        write_status_manifest(
            &first,
            &request,
            vec![BomManifestRow {
                key: key.clone(),
                library: library.clone(),
                statuses,
            }],
        )
        .unwrap();
        let saved = load_saved_bom_statuses(&root.to_string_lossy());
        let loaded = saved[&key];
        assert_eq!(loaded.schematic, BomArtifactState::Exported);
        assert_eq!(loaded.footprint, BomArtifactState::Exported);
        assert_eq!(loaded.model_3d, BomArtifactState::Pending);
        assert_eq!(loaded.datasheet, BomArtifactState::Pending);

        // Remove one artifact after the export: Refresh preview notices it.
        fs::remove_file(dirs[1].1.join(format!("{library}.PcbLib"))).unwrap();
        let saved = load_saved_bom_statuses(&root.to_string_lossy());
        assert_eq!(saved[&key].footprint, BomArtifactState::Missing);
        assert_eq!(saved[&key].schematic, BomArtifactState::Exported);

        // A newer batch is the latest attempt, even if an older batch had a
        // successful file for the same row key.
        let second = create_export_batch_dir(&root).unwrap();
        prepare_output_dirs(&second).unwrap();
        let newest = BomArtifactStatuses {
            schematic: BomArtifactState::Exported,
            footprint: BomArtifactState::Failed,
            model_3d: BomArtifactState::Pending,
            datasheet: BomArtifactState::Missing,
        };
        write_status_manifest(
            &second,
            &request,
            vec![BomManifestRow {
                key: key.clone(),
                library,
                statuses: newest,
            }],
        )
        .unwrap();
        let saved = load_saved_bom_statuses(&root.to_string_lossy());
        // The older schematic file is still in the older batch, but the
        // newest attempt did not produce one, so it must read Missing.
        assert_eq!(saved[&key].schematic, BomArtifactState::Missing);
        assert_eq!(saved[&key].footprint, BomArtifactState::Failed);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires live LCSC/LCEDA network access"]
    async fn live_preflight_and_bom_export_without_3d_files() {
        let root = std::env::temp_dir().join(format!(
            "seex-bom-live-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let rows = vec![
            BomImportRow {
                excel_row: 2,
                hierarchy: "主板".into(),
                lcsc_id: "C2040".into(),
                pin_prefix: "U?".into(),
                part_number: "RP2040_MAIN".into(),
                detail: "贴片IC,电压检测芯片,ME2808A22M3G,MICRONE(南京微盟)".into(),
                design_item_id: "RP2040_MAIN,贴片IC,电压检测芯片,ME2808A22M3G,MICRONE(南京微盟)"
                    .into(),
                description: "贴片IC".into(),
            },
            BomImportRow {
                excel_row: 3,
                hierarchy: "扩展板".into(),
                lcsc_id: "C2040".into(),
                pin_prefix: "IC?".into(),
                part_number: "RP2040_AUX".into(),
                detail: "第二颗，验证多器件".into(),
                design_item_id: "RP2040_AUX,第二颗，验证多器件".into(),
                description: "第二颗".into(),
            },
        ];
        let request = BomExportRequest {
            rows,
            workbook_path: String::new(),
            target: "altium".into(),
            output_dir: root.clone(),
            schematic_stroke_color: [11, 56, 104],
            schematic_fill_color: Some([255, 255, 224]),
            remove_model_logo: true,
            parallel: 2,
            ad_version: AdLibVersion::Modern,
        };
        let lceda = LcedaClient::new();
        let lcsc = LcscClient::new();
        let easyeda = EasyedaApi::new();
        for target in ["altium", "kicad"] {
            let availability =
                preflight_bom_row(&request.rows[0], target, &lceda, &lcsc, &easyeda).await;
            assert!(availability.schematic, "{target}: {availability:?}");
            assert!(availability.footprint, "{target}: {availability:?}");
            assert!(availability.model_3d, "{target}: {availability:?}");
            assert!(availability.datasheet, "{target}: {availability:?}");
        }
        let preflight_state = Arc::new(Mutex::new(BomRunState::default()));
        spawn_bom_preflight(
            Arc::clone(&preflight_state),
            request.rows.clone(),
            request.workbook_path.clone(),
            "altium".to_string(),
            root.to_string_lossy().into_owned(),
            2,
        );
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(45);
        while preflight_state.lock().unwrap().checking {
            assert!(
                tokio::time::Instant::now() < deadline,
                "background preflight did not finish"
            );
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        }
        for row in &request.rows {
            let key = bom_status_key(
                &request.workbook_path,
                "altium",
                &root.to_string_lossy(),
                row,
            );
            let statuses = preflight_state.lock().unwrap().row_statuses[&key];
            assert_eq!(statuses.schematic, BomArtifactState::Pending);
            assert_eq!(statuses.footprint, BomArtifactState::Pending);
            assert_eq!(statuses.model_3d, BomArtifactState::Present);
            assert_eq!(statuses.datasheet, BomArtifactState::Pending);
        }
        let state = Arc::new(Mutex::new(BomRunState::default()));
        let summary = run_bom_export(&request, &state).await.unwrap();
        assert!(summary.starts_with("Status: Success"), "{summary}");
        assert_eq!(state.lock().unwrap().exported_rows.len(), 2);
        let batch_dir = PathBuf::from(state.lock().unwrap().output_dir.clone());
        assert_eq!(batch_dir.parent(), Some(root.as_path()));
        assert!(batch_dir.is_dir());
        for folder in [SCHEMATIC_FOLDER, FOOTPRINT_FOLDER, DATASHEET_FOLDER] {
            assert!(batch_dir.join(folder).is_dir(), "missing folder {folder}");
        }
        assert!(!batch_dir.join("3D模型").exists());
        for (name, row) in ["RP2040_MAIN_A", "RP2040_AUX_A"]
            .into_iter()
            .zip(request.rows.iter())
        {
            let sch = batch_dir
                .join(SCHEMATIC_FOLDER)
                .join(format!("{name}.SchLib"));
            let pcb = batch_dir
                .join(FOOTPRINT_FOLDER)
                .join(format!("{name}.PcbLib"));
            let pdf = batch_dir.join(DATASHEET_FOLDER).join(format!("{name}.pdf"));
            assert!(sch.metadata().unwrap().len() > 1000, "small {sch:?}");
            assert!(pcb.metadata().unwrap().len() > 1000, "small {pcb:?}");
            let pcb_records = crate::altium::merge::read_pcblib_records(&pcb).unwrap();
            assert!(
                !pcb_records.models.is_empty(),
                "{pcb:?} must embed its 3D model inside the Altium footprint library"
            );
            assert!(pdf.metadata().unwrap().len() > 1000, "small {pdf:?}");
            let sch_data = fs::read(&sch).unwrap();
            let contains = |needle: &[u8]| {
                sch_data
                    .windows(needle.len())
                    .any(|window| window == needle)
            };
            assert!(contains(
                format!("%UTF8%LIBREFERENCE={}", row.design_item_id).as_bytes()
            ));
            assert!(contains(
                format!("%UTF8%DESIGNITEMID={}", row.design_item_id).as_bytes()
            ));
            assert!(contains(
                format!("%UTF8%COMPONENTDESCRIPTION={}", row.description).as_bytes()
            ));
            assert!(
                contains(row.detail.as_bytes()),
                "the complete text after 料号, must be written into the 物料描述 parameter"
            );
            assert!(!contains(format!("LIBREFERENCE={name}").as_bytes()));
            assert!(!contains(b"ComponentLink1"));
            let status_key = bom_status_key(
                &request.workbook_path,
                &request.target,
                &root.to_string_lossy(),
                row,
            );
            let status = state.lock().unwrap().row_statuses[&status_key];
            assert!(status.all_exported(), "{status:?}");
            let reloaded = load_saved_bom_statuses(&root.to_string_lossy());
            assert_eq!(reloaded.get(&status_key), Some(&status));
        }
        fs::remove_dir_all(root).unwrap();

        let kicad_root = std::env::temp_dir().join(format!(
            "seex-bom-live-kicad-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let kicad_request = BomExportRequest {
            target: "kicad".into(),
            output_dir: kicad_root.clone(),
            ..request
        };
        let summary = run_bom_export(&kicad_request, &state).await.unwrap();
        assert!(summary.starts_with("Status: Success"), "{summary}");
        let kicad_batch_dir = PathBuf::from(state.lock().unwrap().output_dir.clone());
        assert_eq!(kicad_batch_dir.parent(), Some(kicad_root.as_path()));
        for (name, row) in ["RP2040_MAIN_A", "RP2040_AUX_A"]
            .into_iter()
            .zip(kicad_request.rows.iter())
        {
            let symbol_path = kicad_batch_dir
                .join(SCHEMATIC_FOLDER)
                .join(format!("{name}.kicad_sym"));
            assert!(symbol_path.is_file());
            let symbol_text = fs::read_to_string(&symbol_path).unwrap();
            assert!(
                symbol_text.contains(&format!("\"Description\"\n      \"{}\"", row.description))
            );
            assert!(!symbol_text.contains("lcsc.com/product-detail"));
            assert!(!symbol_text.contains("\"Manufacturer\""));
            assert!(!symbol_text.contains("\"LCSC Part\""));
            assert!(
                kicad_batch_dir
                    .join(FOOTPRINT_FOLDER)
                    .join(format!("{name}.pretty"))
                    .join(format!("{name}.kicad_mod"))
                    .is_file()
            );
            assert!(!kicad_batch_dir.join("3D模型").exists());
            assert!(
                kicad_batch_dir
                    .join(DATASHEET_FOLDER)
                    .join(format!("{name}.pdf"))
                    .is_file()
            );
        }
        fs::remove_dir_all(kicad_root).unwrap();
    }
}
