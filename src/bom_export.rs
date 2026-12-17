//! BOM export mode.
//!
//! A BOM workbook supplies several parts in one go. Each row names a hierarchy,
//! a LiChuang (LCSC) part number, and a custom name split as
//! `料号,具体参数`. For every row we fetch the catalogue record, write the five
//! fixed schematic parameters. Every export first creates a new batch folder
//! under the chosen output directory, then puts three folders inside it:
//! schematic libraries, footprint libraries and datasheets. All three
//! artefacts share the `<料号>_A` stem.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use calamine::{Data, Reader, open_workbook_auto};
use rust_xlsxwriter::{Color, Format, FormatAlign, Workbook};

use crate::altium::pcblib::write_pcblib;
use crate::altium::schlib::write_schlib;
use crate::altium::workflow::{
    build_pcblib_library_from_detail, build_schlib_component_from_detail_with_color,
};
use crate::cli::KicadVersion;
use crate::custom_params::{CustomParameter, CustomSchParams};
use crate::easyeda::EasyedaApi;
use crate::kicad::{
    FootprintExporter, KicadLibraryOptions, LibraryManager, SymbolExporter, build_ki_footprint,
    build_ki_symbol, symbol_converter::apply_custom_parameters,
};
use crate::lceda::LcedaClient;
use crate::lcsc::{LcscBomProduct, LcscClient};
use crate::step_model::ModelCleanup;
use crate::util::sanitize_filename;

pub const SCHEMATIC_FOLDER: &str = "原理图库";
pub const FOOTPRINT_FOLDER: &str = "封装库";
pub const DATASHEET_FOLDER: &str = "规格书";
pub const REFERENCE_TEMPLATE_PATH: &str = r"E:\MyDesktop\Desktop\BOM参考表.xlsx";

/// The five parameter names written into every exported symbol. Their order is
/// the order shown in the BOM page and in the generated library.
pub const CUSTOM_PARAMETER_NAMES: [&str; 5] = ["层次", "尺寸规格", "料号", "物料描述", "重量"];
pub const REFERENCE_PROMPT: &str = "提示（请保留第一行）：第一行是提示，第二行是实例，第三行起填写真实数据。四列依次为：A=层次，B=嘉立创编号，C=管脚号命名（输入英文字母，软件自动在末尾加 ?），D=自定义名称（料号,具体参数）。";

const EXAMPLE_HIERARCHY: &str = "主板";
const EXAMPLE_LCSC_ID: &str = "C2040";
const EXAMPLE_ROW: [&str; 4] = [
    EXAMPLE_HIERARCHY,
    EXAMPLE_LCSC_ID,
    "U",
    "RP2040,ARM Cortex-M0+ 32 Bit 133MHz LQFP-56(7x7)",
];

/// One data row of the BOM workbook. `excel_row` is 1-based, so the first real
/// input row is row 3; row 1 is the prompt and row 2 is the example, both are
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
}

impl BomImportRow {
    /// The shared file stem: `<料号>_A`. A trailing `_A` is not doubled.
    pub fn library_name(&self) -> String {
        library_name_for_part_number(&self.part_number)
    }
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
    let ascii = text.find(',');
    let wide = text.find('，');
    let index = match (ascii, wide) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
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

/// Reads the first worksheet. Row 1 is the prompt and row 2 is the example;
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
        });
    }
    if rows.is_empty() {
        return Err(
            "BOM Excel 没有可导入的数据：第一行是提示、第二行是实例，请从第三行开始填写"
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

/// Path of the bundled/user-editable reference workbook. It is also the file
/// opened by the `打开BOM参考表` button.
pub fn reference_workbook_path() -> PathBuf {
    PathBuf::from(REFERENCE_TEMPLATE_PATH)
}

/// Returns the fixed reference template. It is only generated when missing;
/// an existing document (including one the user edited) is never overwritten.
pub fn ensure_reference_workbook() -> Result<PathBuf, String> {
    let path = reference_workbook_path();
    ensure_reference_workbook_at(&path)?;
    Ok(path)
}

fn ensure_reference_workbook_at(path: &Path) -> Result<(), String> {
    if !path.exists() {
        create_reference_workbook(path)?;
    }
    Ok(())
}

/// Copies the immutable reference template to a fresh, editable workbook on
/// the user's Desktop. The template itself is never opened for writing here.
pub fn create_reference_working_copy() -> Result<PathBuf, String> {
    let template = ensure_reference_workbook()?;
    let desktop = directories::UserDirs::new()
        .and_then(|dirs| dirs.desktop_dir().map(Path::to_path_buf))
        .or_else(|| template.parent().map(Path::to_path_buf))
        .ok_or_else(|| "无法确定用户桌面文件夹".to_string())?;
    working_copy_in(&template, &desktop)
}

/// Test helper: puts the copy beside the supplied template.
fn working_copy_beside(template: &Path) -> Result<PathBuf, String> {
    let parent = template
        .parent()
        .ok_or_else(|| format!("参考表没有可用的上级目录：{}", template.display()))?;
    working_copy_in(template, parent)
}

fn working_copy_in(template: &Path, destination: &Path) -> Result<PathBuf, String> {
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
        fs::copy(template, &candidate).map_err(|error| {
            format!(
                "无法从参考表创建可编辑副本「{}」：{error}",
                candidate.display()
            )
        })?;
        if let Err(error) = upgrade_legacy_reference_copy(&candidate) {
            let _ = fs::remove_file(&candidate);
            return Err(error);
        }
        return Ok(candidate);
    }
    Err("无法创建参考表副本：同名文件过多".to_string())
}

/// Older reference workbooks had no 管脚号命名 column. The canonical template
/// is never edited; when such a template is copied, the copy gets the new
/// column inserted at C (old custom-name column moves to D, notes to E).
fn upgrade_legacy_reference_copy(path: &Path) -> Result<(), String> {
    let rows = read_sheet_text_rows(path)?;
    if text_rows_have_pin_column(&rows) {
        return Ok(());
    }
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
    let body_format = Format::new().set_text_wrap();

    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet
        .set_name("BOM导入")
        .map_err(|error| error.to_string())?;
    for (column, width) in [(0u16, 20.0), (1, 22.0), (2, 26.0), (3, 78.0), (4, 20.0)] {
        sheet
            .set_column_width(column, width)
            .map_err(|error| error.to_string())?;
    }
    for (row_index, old) in rows.iter().enumerate() {
        let mut upgraded = vec![
            old.first().cloned().unwrap_or_default(),
            old.get(1).cloned().unwrap_or_default(),
            if row_index == 0 {
                "管脚号命名(例如端子为：J)".to_string()
            } else if row_index == 1 {
                "U".to_string()
            } else {
                String::new()
            },
            old.get(2).cloned().unwrap_or_default(),
        ];
        upgraded.extend(old.iter().skip(3).cloned());
        for (column, value) in upgraded.iter().enumerate() {
            if value.is_empty() {
                continue;
            }
            let format = if row_index == 0 {
                &header_format
            } else if row_index == 1 {
                &example_format
            } else {
                &body_format
            };
            sheet
                .write_string_with_format(row_index as u32, column as u16, value, format)
                .map_err(|error| error.to_string())?;
        }
    }
    workbook
        .save(path)
        .map(|_| ())
        .map_err(|error| format!("无法升级参考表副本「{}」：{error}", path.display()))
}

pub fn create_reference_workbook(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建参考表目录「{}」：{error}", parent.display()))?;
    }
    let mut workbook = Workbook::new();
    let prompt_format = Format::new()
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
    sheet
        .set_column_width(0, 20)
        .map_err(|error| error.to_string())?;
    sheet
        .set_column_width(1, 22)
        .map_err(|error| error.to_string())?;
    sheet
        .set_column_width(2, 26)
        .map_err(|error| error.to_string())?;
    sheet
        .set_column_width(3, 78)
        .map_err(|error| error.to_string())?;
    sheet
        .set_row_height(0, 42)
        .map_err(|error| error.to_string())?;
    // Row 1: prompt. It is merged over the four data columns so the full
    // instruction is readable and must be kept by the user.
    sheet
        .merge_range(0, 0, 0, 3, REFERENCE_PROMPT, &prompt_format)
        .map_err(|error| error.to_string())?;
    // Row 2: a complete example of a real input row. Import skips this row.
    for (column, text) in EXAMPLE_ROW.iter().enumerate() {
        sheet
            .write_string_with_format(1, column as u16, *text, &example_format)
            .map_err(|error| error.to_string())?;
    }
    sheet
        .set_row_height(1, 30)
        .map_err(|error| error.to_string())?;
    // Row 3 onward is real input. Leave the first editable row blank so the
    // template only contains the prompt and the example.
    for column in 0..4u16 {
        sheet
            .write_blank(2, column, &input_format)
            .map_err(|error| error.to_string())?;
    }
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
        row.detail.trim().to_string()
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
    /// Rows already exported successfully, keyed by `bom_status_key`.
    pub exported_rows: HashSet<String>,
}

#[derive(Clone)]
pub struct BomExportRequest {
    pub rows: Vec<BomImportRow>,
    pub workbook_path: String,
    pub target: String,
    pub output_dir: PathBuf,
    pub schematic_stroke_color: [u8; 3],
    pub schematic_fill_color: Option<[u8; 3]>,
    pub remove_model_logo: bool,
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
    let mut succeeded = 0usize;
    let mut failed = Vec::new();
    let mut warnings = Vec::new();

    for (index, row) in request.rows.iter().enumerate() {
        let library = row.library_name();
        update_progress(
            state,
            index,
            format!(
                "{}/{}：正在查找 {}（{}）…",
                index + 1,
                total,
                row.lcsc_id,
                library
            ),
        );
        let result = export_bom_row(
            request,
            row,
            &library,
            &lceda,
            &lcsc,
            &easyeda,
            &models,
            schematic_dir,
            footprint_dir,
            datasheet_dir,
        )
        .await;
        match result {
            Ok(warning) => {
                succeeded += 1;
                let key = bom_status_key(
                    &request.workbook_path,
                    &request.target,
                    &request.output_dir.to_string_lossy(),
                    row,
                );
                if let Ok(mut run) = state.lock() {
                    run.exported_rows.insert(key);
                }
                if let Some(warning) = warning {
                    warnings.push(format!("{library}：{warning}"));
                }
            }
            Err(error) => {
                failed.push(format!(
                    "第 {} 行 {}（{}）：{error}",
                    row.excel_row, row.lcsc_id, library
                ));
            }
        }
        update_progress(state, index + 1, format!("已完成 {}/{}", index + 1, total));
    }

    if let Ok(mut state) = state.lock() {
        state.current = total;
        state.failed = failed.clone();
        state.warnings = warnings.clone();
    }

    let mut lines = vec![
        if failed.is_empty() {
            "Status: Success".to_string()
        } else {
            "Status: Completed with errors".to_string()
        },
        format!("BOM 行数: {total}"),
        format!("已导出: {succeeded} | 失败: {}", failed.len()),
        format!("耗时: {:.1}s", started.elapsed().as_secs_f32()),
        format!("本次导出文件夹: {}", batch_dir.display()),
        format!("EDA 目标: {}", target_label(&request.target)),
    ];
    for message in &failed {
        lines.push(format!("失败: {message}"));
    }
    for message in &warnings {
        lines.push(format!("规格书未保存: {message}"));
    }
    Ok(lines.join("\n"))
}

#[allow(clippy::too_many_arguments)]
async fn export_bom_row(
    request: &BomExportRequest,
    row: &BomImportRow,
    library: &str,
    lceda: &LcedaClient,
    lcsc: &LcscClient,
    easyeda: &EasyedaApi,
    models: &Arc<ModelCleanup>,
    schematic_dir: &Path,
    footprint_dir: &Path,
    datasheet_dir: &Path,
) -> Result<Option<String>, String> {
    let product = lcsc
        .bom_product(&row.lcsc_id)
        .await
        .map_err(|error| format!("查询嘉立创商品信息失败：{error}"))?;
    let custom = custom_params_for_row(row, &product);
    match request.target.trim().to_ascii_lowercase().as_str() {
        "kicad" => {
            export_kicad_bom_libraries(
                easyeda,
                row,
                &custom,
                library,
                schematic_dir,
                footprint_dir,
            )
            .await?;
        }
        "cadence" => {
            return Err("BOM 导出模式目前支持 Altium 和 KiCad；Cadence 请使用普通导出".to_string());
        }
        _ => {
            export_altium_bom_libraries(
                request,
                row,
                &custom,
                library,
                lceda,
                models,
                schematic_dir,
                footprint_dir,
            )
            .await?;
        }
    }

    let Some(url) = product.datasheet_url.as_deref() else {
        return Ok(Some("嘉立创未提供规格书下载地址".to_string()));
    };
    let url = if let Some(rest) = url.strip_prefix("//") {
        format!("https:{rest}")
    } else {
        url.to_string()
    };
    let path = datasheet_dir.join(format!("{library}.pdf"));
    match lcsc.download_datasheet(&url, &path).await {
        Ok(()) => Ok(None),
        Err(error) => Ok(Some(format!(
            "规格书下载失败（{}）：{error}",
            path.display()
        ))),
    }
}

async fn export_altium_bom_libraries(
    request: &BomExportRequest,
    row: &BomImportRow,
    custom: &CustomSchParams,
    library: &str,
    lceda: &LcedaClient,
    models: &Arc<ModelCleanup>,
    schematic_dir: &Path,
    footprint_dir: &Path,
) -> Result<(), String> {
    let item = lceda
        .select_item(&row.lcsc_id, 1)
        .await
        .map_err(|error| format!("定位物料失败：{error}"))?;
    let symbol_uuid = item
        .symbol_uuid()
        .ok_or_else(|| "该物料没有原理图符号".to_string())?;
    let footprint_uuid = item
        .footprint_uuid()
        .ok_or_else(|| "该物料没有 PCB 封装".to_string())?;
    let symbol_data = lceda
        .component_detail(&symbol_uuid)
        .await
        .map_err(|error| format!("获取原理图符号失败：{error}"))?;
    let footprint_data = lceda
        .component_detail(&footprint_uuid)
        .await
        .map_err(|error| format!("获取 PCB 封装失败：{error}"))?;

    let component = build_schlib_component_from_detail_with_color(
        &item,
        &symbol_data,
        library,
        Some(library),
        Some(&format!("{library}.PcbLib")),
        None,
        color_bgr(request.schematic_stroke_color),
        fill_bgr(request.schematic_fill_color),
        custom,
    )
    .map_err(|error| format!("生成原理图库失败：{error}"))?;
    let schematic_path = schematic_dir.join(format!("{library}.SchLib"));
    write_schlib(&component, &schematic_path)
        .map_err(|error| format!("写入 {} 失败：{error}", schematic_path.display()))?;

    let footprint_library =
        build_pcblib_library_from_detail(lceda, &item, &footprint_data, library, models)
            .await
            .map_err(|error| format!("生成封装库失败：{error}"))?;
    let footprint_path = footprint_dir.join(format!("{library}.PcbLib"));
    write_pcblib(&footprint_library, &footprint_path)
        .map_err(|error| format!("写入 {} 失败：{error}", footprint_path.display()))?;
    Ok(())
}

async fn export_kicad_bom_libraries(
    easyeda: &EasyedaApi,
    row: &BomImportRow,
    custom: &CustomSchParams,
    library: &str,
    schematic_dir: &Path,
    footprint_dir: &Path,
) -> Result<(), String> {
    let component_data = easyeda
        .get_component_data(&row.lcsc_id)
        .await
        .map_err(|error| format!("获取嘉立创元件数据失败：{error}"))?;

    let symbol_library = KicadLibraryOptions {
        output: schematic_dir.to_path_buf(),
        library_name: Some(library.to_string()),
        symbol_lib: None,
        footprint_lib: None,
        model_lib: None,
    };
    let manager =
        LibraryManager::from_options(&symbol_library).map_err(|error| error.to_string())?;
    let mut symbol = build_ki_symbol(&component_data, library, format!("{library}:{library}"))
        .map_err(|error| format!("生成 KiCad 符号失败：{error}"))?;
    apply_custom_parameters(&mut symbol, custom);
    let symbol_text = SymbolExporter::new(KicadVersion::V6)
        .export(&symbol)
        .map_err(|error| format!("生成 KiCad 符号库失败：{error}"))?;
    let symbol_path = schematic_dir.join(format!("{library}.kicad_sym"));
    manager
        .add_or_update_component(&symbol_path, library, &symbol_text, true)
        .map_err(|error| format!("写入 {} 失败：{error}", symbol_path.display()))?;

    let footprint = build_ki_footprint(&component_data, library)
        .map_err(|error| format!("生成 KiCad 封装失败：{error}"))?;
    let footprint_text = FootprintExporter::new()
        .export(&footprint)
        .map_err(|error| format!("生成 KiCad 封装库失败：{error}"))?;
    let pretty_dir = footprint_dir.join(format!("{library}.pretty"));
    fs::create_dir_all(&pretty_dir)
        .map_err(|error| format!("无法创建 {}：{error}", pretty_dir.display()))?;
    let footprint_path = pretty_dir.join(format!("{library}.kicad_mod"));
    fs::write(&footprint_path, footprint_text)
        .map_err(|error| format!("写入 {} 失败：{error}", footprint_path.display()))?;
    Ok(())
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
    fn reference_workbook_has_prompt_example_and_input_from_row_three() {
        let path = temp_path("reference");
        create_reference_workbook(&path).unwrap();
        let mut workbook = open_workbook_auto(&path).unwrap();
        let range = workbook.worksheet_range_at(0).unwrap().unwrap();
        let rows: Vec<_> = range.rows().collect();
        assert_eq!(cell_text(&rows[0][0]), REFERENCE_PROMPT);
        assert_eq!(cell_text(&rows[1][0]), EXAMPLE_HIERARCHY);
        assert_eq!(cell_text(&rows[1][1]), EXAMPLE_LCSC_ID);
        assert_eq!(cell_text(&rows[1][2]), EXAMPLE_ROW[2]);
        assert_eq!(cell_text(&rows[1][3]), EXAMPLE_ROW[3]);
        assert!(
            rows.get(2)
                .is_none_or(|row| row.iter().all(|cell| matches!(cell, Data::Empty)))
        );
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
        assert_eq!(fs::read(&copy).unwrap(), before);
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
        assert_eq!(fs::read(&second).unwrap(), before);
        assert_eq!(fs::read(&template).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn existing_reference_template_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!(
            "seex-bom-reference-existing-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let custom_template = dir.join("BOM参考表.xlsx");
        fs::write(&custom_template, b"custom-reference-content").unwrap();
        ensure_reference_workbook_at(&custom_template).unwrap();
        assert_eq!(
            fs::read(&custom_template).unwrap(),
            b"custom-reference-content"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_reference_copy_is_upgraded_to_four_columns_without_touching_template() {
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
        assert!(rows[0][2].contains("管脚号命名"));
        assert_eq!(rows[0][3], "\"料号,物料描述\"，从PLM复制");
        assert_eq!(rows[1][2], "U");
        assert_eq!(
            rows[1][3],
            "20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)"
        );
        assert_eq!(rows[1][4], "实例，保持不动");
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
        assert_eq!(rows[1].excel_row, 4);
        assert_eq!(rows[1].lcsc_id, "C25744");
        assert_eq!(rows[1].pin_prefix, "LED?");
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
        assert_eq!(split_custom_name("no comma"), None);
        assert_eq!(split_custom_name(",detail"), None);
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
        };
        let product = LcscBomProduct {
            sku: "C2040".into(),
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

    #[tokio::test]
    #[ignore = "requires live LCSC/LCEDA network access"]
    async fn live_altium_bom_export_creates_three_folders_for_every_row() {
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
                detail: "ARM Cortex-M0+ 32 Bit 133MHz".into(),
            },
            BomImportRow {
                excel_row: 3,
                hierarchy: "扩展板".into(),
                lcsc_id: "C2040".into(),
                pin_prefix: "IC?".into(),
                part_number: "RP2040_AUX".into(),
                detail: "第二颗，验证多器件".into(),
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
        };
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
        for name in ["RP2040_MAIN_A", "RP2040_AUX_A"] {
            let sch = batch_dir
                .join(SCHEMATIC_FOLDER)
                .join(format!("{name}.SchLib"));
            let pcb = batch_dir
                .join(FOOTPRINT_FOLDER)
                .join(format!("{name}.PcbLib"));
            let pdf = batch_dir.join(DATASHEET_FOLDER).join(format!("{name}.pdf"));
            assert!(sch.metadata().unwrap().len() > 1000, "small {sch:?}");
            assert!(pcb.metadata().unwrap().len() > 1000, "small {pcb:?}");
            assert!(pdf.metadata().unwrap().len() > 1000, "small {pdf:?}");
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
        for name in ["RP2040_MAIN_A", "RP2040_AUX_A"] {
            assert!(
                kicad_batch_dir
                    .join(SCHEMATIC_FOLDER)
                    .join(format!("{name}.kicad_sym"))
                    .is_file()
            );
            assert!(
                kicad_batch_dir
                    .join(FOOTPRINT_FOLDER)
                    .join(format!("{name}.pretty"))
                    .join(format!("{name}.kicad_mod"))
                    .is_file()
            );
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
