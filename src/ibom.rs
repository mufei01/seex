//! Standalone Altium PCB → Interactive HTML BOM ("焊接图").
//!
//! This is a native migration of the exporter side of
//! `InteractiveHtmlBomForAD`: instead of opening Altium Designer and running its
//! script, seex reads the `.PcbDoc` compound file directly, extracts placed
//! components, pads, board outline and silkscreen, then writes the self-contained
//! InteractiveHtmlBom viewer with its data embedded.
//!
//! The viewer assets in `assets/ibom/` are copied from the web folder of
//! <https://github.com/lianlian33/InteractiveHtmlBomForAD> (itself based on
//! InteractiveHtmlBom). The binary record layouts follow KiCad's public Altium
//! importer documentation.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::util::sanitize_filename;

const MM_PER_UNIT: f64 = 2.54e-6;
const NONE: u16 = 0xFFFF;

const LAYER_TOP: u8 = 1;
const LAYER_BOTTOM: u8 = 32;
const LAYER_TOP_OVERLAY: u8 = 33;
const LAYER_BOTTOM_OVERLAY: u8 = 34;
const LAYER_KEEP_OUT: u8 = 56;
const LAYER_MECHANICAL_1: u8 = 57;
const LAYER_MULTI: u8 = 74;

/// Settings for the standalone soldering-map generator.
///
/// The fields mirror the General and HTML-defaults tabs of the
/// InteractiveHtmlBomForAD dialog. They are persisted in the application
/// config, so a generated map keeps the defaults picked here until the browser
/// user changes the view controls inside the HTML page itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveBomOptions {
    // General tab: additional PCB data.
    pub include_tracks_polygons: bool,
    pub include_vias: bool,
    pub include_nets: bool,
    // General tab: component blacklist.
    pub blacklist_dnp: bool,
    pub blacklist_one_pad: bool,
    pub blacklist_th: bool,
    // General tab: outline layer (`true` = Mechanical 1, `false` = Keep-Out).
    pub outline_mechanical1: bool,
    // HTML defaults tab.
    pub dark_mode: bool,
    pub show_pads: bool,
    pub show_fabrication: bool,
    pub show_silkscreen: bool,
    pub highlight_pin1: bool,
    pub redraw_on_drag: bool,
    /// Initial board rotation in degrees, -180..=180.
    pub board_rotation: i32,
    /// Comma-separated names of the BOM check-off columns.
    pub checkboxes: String,
    /// `bom-only`, `left-right` or `top-bottom`.
    pub bom_view: String,
    /// `F`, `FB` or `B`.
    pub layer_view: String,
    // What to launch after a successful export.
    pub open_browser: bool,
    pub open_explorer: bool,
}

impl Default for WaveBomOptions {
    fn default() -> Self {
        Self {
            // Keep the exporter's original output: tracks, zones, vias and net
            // names were always included before these options existed.
            include_tracks_polygons: true,
            include_vias: true,
            include_nets: true,
            blacklist_dnp: true,
            blacklist_one_pad: true,
            blacklist_th: false,
            outline_mechanical1: false,
            // The viewer defaults the exporter has always written.
            dark_mode: false,
            show_pads: true,
            show_fabrication: false,
            show_silkscreen: true,
            highlight_pin1: false,
            redraw_on_drag: true,
            board_rotation: 0,
            checkboxes: "Sourced,Placed".to_string(),
            bom_view: "left-right".to_string(),
            layer_view: "FB".to_string(),
            // Never launch an external application without the user opting in.
            open_browser: false,
            open_explorer: false,
        }
    }
}

impl WaveBomOptions {
    /// A copy with every value clamped or folded back to one the viewer
    /// understands. Config files are user-editable text, so bad stored values
    /// must never leak into the generated JavaScript.
    pub fn normalized(&self) -> Self {
        let mut options = self.clone();
        options.board_rotation = options.board_rotation.clamp(-180, 180);
        options.bom_view = options.normalized_bom_view().to_string();
        options.layer_view = options.normalized_layer_view().to_string();
        options.checkboxes = options.normalized_checkboxes();
        options
    }

    pub fn normalized_bom_view(&self) -> &'static str {
        match self.bom_view.trim().to_ascii_lowercase().as_str() {
            "bom-only" => "bom-only",
            "top-bottom" => "top-bottom",
            _ => "left-right",
        }
    }

    pub fn normalized_layer_view(&self) -> &'static str {
        match self.layer_view.trim().to_ascii_uppercase().as_str() {
            "F" => "F",
            "B" => "B",
            _ => "FB",
        }
    }

    pub fn normalized_checkboxes(&self) -> String {
        self.checkboxes
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn outline_layer(&self) -> u8 {
        if self.outline_mechanical1 {
            LAYER_MECHANICAL_1
        } else {
            LAYER_KEEP_OUT
        }
    }
}

const I18N_HTML: &str = include_str!("../assets/ibom/ibom.html");
const I18N_CSS: &str = include_str!("../assets/ibom/ibom.css");
const I18N_SPLIT_JS: &str = include_str!("../assets/ibom/split.js");
const I18N_LZ_JS: &str = include_str!("../assets/ibom/lz-string.js");
const I18N_PEP_JS: &str = include_str!("../assets/ibom/pep.js");
const I18N_UTIL_JS: &str = include_str!("../assets/ibom/util.js");
const I18N_RENDER_JS: &str = include_str!("../assets/ibom/render.js");
const I18N_IBOM_JS: &str = include_str!("../assets/ibom/ibom.js");
/// The upstream viewer draws silkscreen text from NewStroke glyph data, which
/// the standalone exporter does not carry. Draw the reference designator with
/// the browser font on top of each footprint instead, so the soldering map is
/// still easy to locate on screen.
const I18N_REFERENCE_JS: &str = r#"
window.clearSavedCheckboxStates = function () {
  if (!window.confirm("确定要清除所有勾选吗？")) return;
  if (typeof storage !== "undefined" && storage) {
    var keys = [];
    for (var i = 0; i < storage.length; i++) {
      var key = storage.key(i);
      if (key && key.indexOf(storagePrefix + "checkbox_") === 0) keys.push(key);
    }
    for (var j = 0; j < keys.length; j++) storage.removeItem(keys[j]);
  }
  if (typeof settings !== "undefined") settings.checkboxStoredRefs = {};
  if (typeof invalidateDarkenedFootprints === "function") invalidateDarkenedFootprints();
  if (typeof prepCheckboxes === "function") prepCheckboxes();
  if (typeof populateBomTable === "function") populateBomTable();
  if (typeof schedulePcbRedraw === "function") schedulePcbRedraw();
};
(function () {
  if (typeof drawBackground !== "function") return;
  var originalDrawBackground = drawBackground;
  drawBackground = function (canvasdict, clear) {
    if (clear === undefined) clear = true;
    originalDrawBackground(canvasdict, clear);
    if (!settings.renderReferences) return;
    var ctx = canvasdict.silk.getContext("2d");
    ctx.save();
    ctx.fillStyle = getComputedStyle(topmostdiv).getPropertyValue("--silkscreen-text-color");
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.font = "bold 0.95px sans-serif";
    for (var i = 0; i < pcbdata.footprints.length; i++) {
      var footprint = pcbdata.footprints[i];
      if (footprint.layer != canvasdict.layer || !footprint.ref) continue;
      ctx.fillText(footprint.ref, footprint.center[0], footprint.center[1]);
    }
    ctx.restore();
  };
})();
"#;

#[derive(Debug, Clone, Default)]
struct PcbComponent {
    refdes: String,
    pattern: String,
    comment: String,
    x_mm: f64,
    y_mm: f64,
    rotation: f64,
    bottom: bool,
}

#[derive(Debug, Clone)]
struct PcbPad {
    name: String,
    layer: u8,
    /// Altium net index into the `Nets6` list; `NONE` means unconnected.
    net: u16,
    component: u16,
    x_mm: f64,
    y_mm: f64,
    top_x: f64,
    top_y: f64,
    bottom_x: f64,
    bottom_y: f64,
    hole: f64,
    top_shape: u8,
    bottom_shape: u8,
    rotation: f64,
}

#[derive(Debug, Clone)]
struct PcbTrack {
    layer: u8,
    net: u16,
    component: u16,
    polygon: u16,
    start: [f64; 2],
    end: [f64; 2],
    width: f64,
}

#[derive(Debug, Clone)]
struct PcbFill {
    layer: u8,
    net: u16,
    x1_mm: f64,
    y1_mm: f64,
    x2_mm: f64,
    y2_mm: f64,
    rotation: f64,
}

/// A polygon pour definition from `Polygons6`. Its `NET` is what gives the
/// flooded copper pieces in `Regions6` (whose own net field is normally
/// unconnected) their net name.
#[derive(Debug, Clone)]
struct PcbPolygon {
    net: u16,
    layer: Option<u8>,
}

/// A flooded copper region from `Regions6`: the actual copper left after a
/// polygon pour is repoured. Coordinates are already in the viewer's screen
/// space (Y grows downwards, millimetres).
#[derive(Debug, Clone)]
struct PcbRegion {
    layer: u8,
    net: u16,
    polygon: u16,
    component: u16,
    kind: i32,
    is_cutout: bool,
    is_keepout: bool,
    outline: Vec<[f64; 2]>,
    holes: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone)]
struct PcbArc {
    layer: u8,
    polygon: u16,
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    end_angle: f64,
    width: f64,
}

#[derive(Debug, Clone)]
struct OutlineVertex {
    x_mm: f64,
    y_mm: f64,
}

#[derive(Debug, Clone, Default)]
struct ParsedBoard {
    components: Vec<PcbComponent>,
    pads: Vec<PcbPad>,
    vias: Vec<PcbPad>,
    tracks: Vec<PcbTrack>,
    arcs: Vec<PcbArc>,
    fills: Vec<PcbFill>,
    polygons: Vec<PcbPolygon>,
    regions: Vec<PcbRegion>,
    /// Net names in Altium net-index order (`Nets6`).
    nets: Vec<String>,
    /// Board-shape vertices from `Board6` (VX0/VY0 ...), already in mm.
    outline: Vec<OutlineVertex>,
}

/// A generated interactive soldering drawing.
#[derive(Debug, Clone)]
pub struct IbomResult {
    pub html_path: PathBuf,
    pub components: usize,
    pub bom_groups: usize,
    pub skipped: usize,
    pub edges: usize,
}

#[derive(Clone, Default)]
pub struct IbomRunState {
    pub running: bool,
    pub message: String,
    pub result: Option<String>,
    pub html_path: Option<String>,
    pub success: bool,
}

/// Runs the board parser and HTML writer on a worker thread so the GPUI window
/// stays responsive for large PcbDoc files.
pub fn spawn_ibom_generation(
    state: Arc<Mutex<IbomRunState>>,
    pcb_path: PathBuf,
    output_dir: PathBuf,
    options: WaveBomOptions,
) {
    if let Ok(mut run) = state.lock() {
        if run.running {
            return;
        }
        *run = IbomRunState {
            running: true,
            message: "正在解析 PCB 并生成焊接图…".to_string(),
            ..IbomRunState::default()
        };
    }
    std::thread::spawn(move || {
        let result = generate_interactive_bom(&pcb_path, &output_dir, &options);
        if let Ok(generated) = &result {
            // These two general-tab options in the reference dialog open the
            // result in the default browser and in the file manager. They run
            // only after a successful export and only when explicitly enabled.
            if options.open_browser {
                let _ = crate::ui::files::open_file(&generated.html_path);
            }
            if options.open_explorer
                && let Some(folder) = generated.html_path.parent()
            {
                let _ = crate::ui::files::open_folder(&folder.to_string_lossy());
            }
        }
        if let Ok(mut run) = state.lock() {
            run.running = false;
            match result {
                Ok(result) => {
                    run.success = true;
                    run.message = "焊接图已生成".to_string();
                    run.html_path = Some(result.html_path.display().to_string());
                    run.result = Some(format!(
                        "Status: Success\nHTML: {}\n器件: {}\nBOM 分组: {}\n未列入 BOM: {}\n板框图元: {}",
                        result.html_path.display(),
                        result.components,
                        result.bom_groups,
                        result.skipped,
                        result.edges
                    ));
                }
                Err(error) => {
                    run.success = false;
                    run.message = "生成失败".to_string();
                    run.result = Some(format!("Status: Failed\n{error}"));
                }
            }
        }
    });
}

/// Every run creates its own folder under the selected export directory, so a
/// new soldering map never overwrites an earlier one. The HTML goes inside it.
fn create_wave_batch_dir(output_dir: &Path, title: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(output_dir)
        .map_err(|error| format!("无法创建导出路径「{}」：{error}", output_dir.display()))?;
    let base = format!(
        "{}_焊接图_{}",
        sanitize_filename(title),
        chrono::Local::now().format("%Y%m%d_%H%M%S")
    );
    for suffix in 1..=9999u32 {
        let name = if suffix == 1 {
            base.clone()
        } else {
            format!("{base}_{suffix}")
        };
        let candidate = output_dir.join(name);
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

pub fn generate_interactive_bom(
    pcb_path: &Path,
    output_dir: &Path,
    options: &WaveBomOptions,
) -> Result<IbomResult, String> {
    if !pcb_path.is_file() {
        return Err(format!("PCB 文件不存在：{}", pcb_path.display()));
    }
    let bytes = fs::read(pcb_path)
        .map_err(|error| format!("无法读取 PCB 文件「{}」：{error}", pcb_path.display()))?;
    let board = parse_pcbdoc_bytes(&bytes)
        .map_err(|error| format!("无法解析 PCB 文件「{}」：{error}", pcb_path.display()))?;
    if board.components.is_empty() {
        return Err("PCB 文件中没有识别到器件，无法生成焊接图".to_string());
    }
    let title = pcb_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or("PCB")
        .to_string();
    let options = options.normalized();
    let (pcbdata, groups, skipped) = build_pcbdata(&board, &title, &options);
    let html = render_html(&pcbdata, &options)?;
    let batch_dir = create_wave_batch_dir(output_dir, &title)?;
    let html_path = batch_dir.join(format!("{}_焊接图.html", sanitize_filename(&title)));
    fs::write(&html_path, html)
        .map_err(|error| format!("无法写入「{}」：{error}", html_path.display()))?;
    let edges = pcbdata
        .get("edges")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Ok(IbomResult {
        html_path,
        components: board.components.len(),
        bom_groups: groups,
        skipped,
        edges,
    })
}

pub fn render_html(pcbdata: &Value, options: &WaveBomOptions) -> Result<String, String> {
    let pcbdata_json = serde_json::to_string(pcbdata)
        .map_err(|error| format!("无法序列化焊接图数据：{error}"))?
        .replace('<', "\\u003c");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let config = json!({
        "redraw_on_drag": options.redraw_on_drag,
        "bom_view": options.normalized_bom_view(),
        "layer_view": options.normalized_layer_view(),
        "show_silkscreen": options.show_silkscreen,
        "checkboxes": options.normalized_checkboxes(),
        "dark_mode": options.dark_mode,
        "highlight_pin1": options.highlight_pin1,
        "show_pads": options.show_pads,
        "show_fabrication": options.show_fabrication,
        "extra_fields": [],
        "board_rotation": options.board_rotation.clamp(-180, 180),
        "settings_version": stamp.to_string()
    });
    let config_js = format!("var config = {config};");
    let pcb_js = format!("var pcbdata = {pcbdata_json};");
    let html = I18N_HTML
        .replacen("///CSS///", I18N_CSS, 1)
        .replacen("///SPLITJS///", I18N_SPLIT_JS, 1)
        .replacen("///LZ-STRING///", I18N_LZ_JS, 1)
        .replacen("///POINTER_EVENTS_POLYFILL///", I18N_PEP_JS, 1)
        .replacen("///CONFIG///", &config_js, 1)
        .replacen("///PCBDATA///", &pcb_js, 1)
        .replacen("///UTILJS///", I18N_UTIL_JS, 1)
        .replacen("///RENDERJS///", I18N_RENDER_JS, 1)
        .replacen("///IBOMJS///", I18N_IBOM_JS, 1)
        .replacen("///USERCSS///", "", 1)
        .replacen("///USERJS///", I18N_REFERENCE_JS, 1)
        .replacen("///USERHEADER///", "", 1)
        .replacen("///USERFOOTER///", "", 1)
        .replacen(
            "<title>Interactive BOM for KiCAD</title>",
            "<title>Interactive BOM for Altium</title>",
            1,
        );
    Ok(html)
}

pub fn default_output_dir(pcb_path: &Path) -> PathBuf {
    pcb_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

// ── CFB streams and property records ─────────────────────────────────────────

fn read_stream<R: Read + Seek>(compound: &mut CompoundFile<R>, path: &str) -> Option<Vec<u8>> {
    if !compound.is_stream(path) {
        return None;
    }
    let mut stream = compound.open_stream(path).ok()?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn read_section_data<R: Read + Seek>(
    compound: &mut CompoundFile<R>,
    stem: &str,
) -> Option<Vec<u8>> {
    read_stream(compound, &format!("/{stem}6/Data"))
        .or_else(|| read_stream(compound, &format!("/{stem}/Data")))
}

fn decode_altium(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let (text, _, _) = encoding_rs::WINDOWS_1252.decode(raw);
            // Older Chinese Windows boards store ANSI/GBK bytes. Decoding
            // those as Windows-1252 produces mojibake such as "Ë«Ïò"; repair
            // it back to the original GBK text ("双向").
            crate::util::repair_misdecoded_gbk_text(&text)
        }
    }
}

fn parse_properties(raw: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for token in raw.split(|byte| *byte == b'|') {
        let Some(eq) = token.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let key = decode_altium(&token[..eq]).trim().to_ascii_uppercase();
        if key.is_empty() {
            continue;
        }
        let value = if key.starts_with("%UTF8%") {
            String::from_utf8_lossy(&token[eq + 1..]).into_owned()
        } else {
            decode_altium(&token[eq + 1..])
        };
        map.insert(key, value);
    }
    map
}

fn property_records(mut buf: &[u8]) -> Vec<HashMap<String, String>> {
    let mut records = Vec::new();
    while buf.len() >= 4 {
        let raw_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let len = (raw_len & 0x00FF_FFFF) as usize;
        buf = &buf[4..];
        if len == 0 {
            continue;
        }
        if len > buf.len() {
            break;
        }
        let mut end = len;
        while end > 0 && buf[end - 1] == 0 {
            end -= 1;
        }
        records.push(parse_properties(&buf[..end]));
        buf = &buf[len..];
    }
    records
}

fn prop(map: &HashMap<String, String>, key: &str) -> String {
    let utf8_key = format!("%UTF8%{key}").to_ascii_uppercase();
    map.get(&utf8_key)
        .or_else(|| map.get(&key.to_ascii_uppercase()))
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn parse_length_mm(text: &str) -> Option<f64> {
    let trimmed = text.trim().to_ascii_lowercase();
    if let Some(value) = trimmed.strip_suffix("mil") {
        return value.trim().parse::<f64>().ok().map(|mil| mil * 0.0254);
    }
    if let Some(value) = trimmed.strip_suffix("mm") {
        return value.trim().parse::<f64>().ok();
    }
    if let Some(value) = trimmed.strip_suffix("in") {
        return value.trim().parse::<f64>().ok().map(|inch| inch * 25.4);
    }
    trimmed.parse::<f64>().ok().map(|mil| mil * 0.0254)
}

fn coordinate(slice: &[u8], offset: usize) -> f64 {
    let raw = slice
        .get(offset..offset + 4)
        .map(|bytes| i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .unwrap_or(0);
    raw as f64 * MM_PER_UNIT
}

fn u16_at(slice: &[u8], offset: usize) -> u16 {
    slice
        .get(offset..offset + 2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .unwrap_or(0)
}

fn f64_at(slice: &[u8], offset: usize) -> f64 {
    slice
        .get(offset..offset + 8)
        .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap()))
        .unwrap_or(0.0)
}

struct Records<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Records<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn next_marker(&mut self) -> Option<u8> {
        if self.pos >= self.buf.len() {
            return None;
        }
        let marker = self.buf[self.pos];
        self.pos += 1;
        Some(marker)
    }

    fn next_subrecord(&mut self) -> Option<&'a [u8]> {
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let len = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]) as usize;
        self.pos += 4;
        let start = self.pos;
        let end = start.saturating_add(len).min(self.buf.len());
        self.pos = end;
        Some(&self.buf[start..end])
    }
}

fn parse_components(buf: &[u8]) -> Vec<PcbComponent> {
    property_records(buf)
        .into_iter()
        .enumerate()
        .map(|(index, map)| {
            let mut refdes = prop(&map, "SOURCEDESIGNATOR");
            if refdes.is_empty() {
                refdes = prop(&map, "DESIGNATOR");
            }
            if refdes.is_empty() {
                refdes = format!("UNK{}", index + 1);
            }
            let layer = prop(&map, "LAYER");
            let bottom = layer.to_ascii_uppercase().contains("BOTTOM");
            PcbComponent {
                refdes,
                pattern: prop(&map, "PATTERN"),
                comment: prop(&map, "COMMENT"),
                x_mm: parse_length_mm(&prop(&map, "X")).unwrap_or(0.0),
                y_mm: parse_length_mm(&prop(&map, "Y")).unwrap_or(0.0),
                rotation: prop(&map, "ROTATION").parse::<f64>().unwrap_or(0.0),
                bottom,
            }
        })
        .collect()
}

/// `Nets6` is a sequence of property records whose `NAME` values are the net
/// names. A track, pad, via or fill stores the zero-based index into this
/// list, so the order has to be preserved. Unnamed nets get a stable display
/// name instead of an empty string, which would otherwise make them all look
/// like the same net while highlighting.
fn parse_nets(buf: &[u8]) -> Vec<String> {
    property_records(buf)
        .into_iter()
        .enumerate()
        .map(|(index, map)| {
            let name = prop(&map, "NAME");
            if name.is_empty() {
                format!("Net{}", index + 1)
            } else {
                name
            }
        })
        .collect()
}

fn parse_pads(buf: &[u8]) -> Vec<PcbPad> {
    let mut records = Records::new(buf);
    let mut pads = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 2 {
            break;
        }
        let Some(name_record) = records.next_subrecord() else {
            break;
        };
        let name = name_record
            .split_first()
            .map(|(len, rest)| decode_altium(&rest[..(*len as usize).min(rest.len())]))
            .unwrap_or_default();
        for _ in 0..3 {
            if records.next_subrecord().is_none() {
                break;
            }
        }
        let Some(geometry) = records.next_subrecord() else {
            break;
        };
        let Some(_shape_record) = records.next_subrecord() else {
            break;
        };
        if geometry.len() < 61 {
            continue;
        }
        let layer = geometry[0];
        pads.push(PcbPad {
            name,
            layer,
            net: u16_at(geometry, 3),
            component: u16_at(geometry, 7),
            x_mm: coordinate(geometry, 13),
            y_mm: coordinate(geometry, 17),
            top_x: coordinate(geometry, 21),
            top_y: coordinate(geometry, 25),
            bottom_x: coordinate(geometry, 37),
            bottom_y: coordinate(geometry, 41),
            hole: coordinate(geometry, 45),
            top_shape: geometry.get(49).copied().unwrap_or(1),
            bottom_shape: geometry.get(51).copied().unwrap_or(1),
            rotation: f64_at(geometry, 52),
        });
    }
    pads
}

fn parse_tracks(buf: &[u8]) -> Vec<PcbTrack> {
    let mut records = Records::new(buf);
    let mut tracks = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 4 {
            break;
        }
        let Some(payload) = records.next_subrecord() else {
            break;
        };
        if payload.len() < 33 {
            continue;
        }
        tracks.push(PcbTrack {
            layer: payload[0],
            net: u16_at(payload, 3),
            component: u16_at(payload, 7),
            polygon: u16_at(payload, 5),
            start: [coordinate(payload, 13), coordinate(payload, 17)],
            end: [coordinate(payload, 21), coordinate(payload, 25)],
            width: coordinate(payload, 29),
        });
    }
    tracks
}

fn parse_arcs(buf: &[u8]) -> Vec<PcbArc> {
    let mut records = Records::new(buf);
    let mut arcs = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 1 {
            break;
        }
        let Some(payload) = records.next_subrecord() else {
            break;
        };
        if payload.len() < 45 {
            continue;
        }
        arcs.push(PcbArc {
            layer: payload[0],
            polygon: u16_at(payload, 5),
            center: [coordinate(payload, 13), coordinate(payload, 17)],
            radius: coordinate(payload, 21),
            start_angle: f64_at(payload, 25),
            end_angle: f64_at(payload, 33),
            width: coordinate(payload, 41),
        });
    }
    arcs
}

fn parse_fills(buf: &[u8]) -> Vec<PcbFill> {
    let mut records = Records::new(buf);
    let mut fills = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 6 {
            break;
        }
        let Some(payload) = records.next_subrecord() else {
            break;
        };
        if payload.len() < 37 {
            continue;
        }
        fills.push(PcbFill {
            layer: payload[0],
            net: u16_at(payload, 3),
            x1_mm: coordinate(payload, 13),
            y1_mm: coordinate(payload, 17),
            x2_mm: coordinate(payload, 21),
            y2_mm: coordinate(payload, 25),
            rotation: f64_at(payload, 29),
        });
    }
    fills
}

fn layer_id_from_name(name: &str) -> Option<u8> {
    let normalized: String = name
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_')
        .collect::<String>()
        .to_ascii_uppercase();
    match normalized.as_str() {
        "TOP" | "TOPLAYER" | "TOPCOPPER" => Some(LAYER_TOP),
        "BOTTOM" | "BOTTOMLAYER" | "BOTTOMCOPPER" => Some(LAYER_BOTTOM),
        _ => None,
    }
}

fn prop_bool(map: &HashMap<String, String>, key: &str) -> bool {
    matches!(
        prop(map, key).to_ascii_lowercase().as_str(),
        "true" | "t" | "1" | "yes"
    )
}

fn net_index_from_prop(map: &HashMap<String, String>, key: &str) -> u16 {
    prop(map, key)
        .parse::<i64>()
        .ok()
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(NONE)
}

/// `Polygons6` holds one property record per polygon pour. The zero-based
/// record index is the polygon id referenced by `Regions6`; the net of the
/// pour is stored here rather than on the region itself.
fn parse_polygons(buf: &[u8]) -> Vec<PcbPolygon> {
    property_records(buf)
        .into_iter()
        .map(|map| PcbPolygon {
            net: net_index_from_prop(&map, "NET"),
            layer: layer_id_from_name(&prop(&map, "LAYER")),
        })
        .collect()
}

/// Reads the flooded copper regions from `Regions6`. Each region is a
/// marker byte, a length-prefixed subrecord with a fixed header and property
/// list, then double-precision outline vertices and hole contours. These are
/// the actual copper pours rendered on the board (holes included, for pad
/// clearance and thermal reliefs).
fn parse_regions(buf: &[u8]) -> Vec<PcbRegion> {
    let mut records = Records::new(buf);
    let mut regions = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 11 {
            break;
        }
        let Some(payload) = records.next_subrecord() else {
            break;
        };
        if payload.len() < 22 {
            continue;
        }
        let layer_v6 = payload[0];
        let is_keepout = payload[2] == 2;
        let net = u16_at(payload, 3);
        let polygon = u16_at(payload, 5);
        let component = u16_at(payload, 7);
        let hole_count = u16_at(payload, 14) as usize;
        let prop_len = (u32::from_le_bytes([payload[18], payload[19], payload[20], payload[21]])
            & 0x00FF_FFFF) as usize;
        let Some(prop_end) = 22usize.checked_add(prop_len) else {
            continue;
        };
        if prop_end > payload.len() {
            continue;
        }
        let props = parse_properties(&payload[22..prop_end]);
        let kind = prop(&props, "KIND").parse::<i32>().unwrap_or(0);
        let is_cutout = prop_bool(&props, "ISBOARDCUTOUT");
        let layer = if layer_v6 == LAYER_TOP || layer_v6 == LAYER_BOTTOM {
            layer_v6
        } else {
            layer_id_from_name(&prop(&props, "V7_LAYER")).unwrap_or(layer_v6)
        };
        let mut pos = prop_end;
        let Some(vertex_count) = read_u32(payload, pos) else {
            continue;
        };
        pos += 4;
        // Every vertex occupies sixteen bytes; refuse counts that cannot fit
        // instead of iterating over a malformed length.
        if vertex_count as usize > payload.len() / 16 {
            continue;
        }
        let mut outline = Vec::with_capacity(vertex_count as usize);
        let mut valid = true;
        for _ in 0..vertex_count {
            if let Some(point) = read_region_point(payload, &mut pos) {
                outline.push(point);
            } else {
                valid = false;
                break;
            }
        }
        if !valid {
            continue;
        }
        let mut holes = Vec::with_capacity(hole_count);
        for _ in 0..hole_count {
            let Some(count) = read_u32(payload, pos) else {
                valid = false;
                break;
            };
            pos += 4;
            if count as usize > payload.len() / 16 {
                valid = false;
                break;
            }
            let mut hole = Vec::with_capacity(count as usize);
            for _ in 0..count {
                if let Some(point) = read_region_point(payload, &mut pos) {
                    hole.push(point);
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid {
                break;
            }
            holes.push(hole);
        }
        if !valid {
            continue;
        }
        regions.push(PcbRegion {
            layer,
            net,
            polygon,
            component,
            kind,
            is_cutout,
            is_keepout,
            outline,
            holes,
        });
    }
    regions
}

fn read_u32(slice: &[u8], offset: usize) -> Option<u32> {
    let bytes = slice.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_region_point(slice: &[u8], pos: &mut usize) -> Option<[f64; 2]> {
    let bytes = slice.get(*pos..pos.checked_add(16)?)?;
    let x = f64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let y = f64::from_le_bytes(bytes[8..16].try_into().ok()?);
    *pos += 16;
    // Region vertices are stored as doubles in Altium's internal units
    // (1 unit = 2.54 nm), with the Y axis pointing up. Convert to screen
    // millimetres the same way tracks and pads are converted.
    Some([x * MM_PER_UNIT, -y * MM_PER_UNIT])
}

/// Vias are exposed as small multi-layer circular pads in the free-pad
/// footprint, which makes them visible on both board views without needing a
/// separate via renderer. Only through vias spanning top to bottom are kept.
fn parse_vias(buf: &[u8]) -> Vec<PcbPad> {
    let mut records = Records::new(buf);
    let mut vias = Vec::new();
    while let Some(marker) = records.next_marker() {
        if marker != 3 {
            break;
        }
        let Some(payload) = records.next_subrecord() else {
            break;
        };
        if payload.len() < 31 || payload[29] != LAYER_TOP || payload[30] != LAYER_BOTTOM {
            continue;
        }
        let diameter = coordinate(payload, 21);
        let hole = coordinate(payload, 25);
        if diameter <= 0.0 {
            continue;
        }
        vias.push(PcbPad {
            name: String::new(),
            layer: LAYER_MULTI,
            net: u16_at(payload, 3),
            component: NONE,
            x_mm: coordinate(payload, 13),
            y_mm: coordinate(payload, 17),
            top_x: diameter,
            top_y: diameter,
            bottom_x: diameter,
            bottom_y: diameter,
            hole,
            top_shape: 1,
            bottom_shape: 1,
            rotation: 0.0,
        });
    }
    vias
}

fn parse_board_outline(board: &[u8]) -> Vec<OutlineVertex> {
    let Some(map) = property_records(board).into_iter().next() else {
        return Vec::new();
    };
    let mut vertices = Vec::new();
    let mut index = 0usize;
    loop {
        let x_key = format!("VX{index}");
        let y_key = format!("VY{index}");
        let (Some(x), Some(y)) = (map.get(&x_key), map.get(&y_key)) else {
            break;
        };
        let (Some(x_mm), Some(y_mm)) = (parse_length_mm(x), parse_length_mm(y)) else {
            break;
        };
        vertices.push(OutlineVertex { x_mm, y_mm });
        index += 1;
    }
    vertices
}

fn parse_pcbdoc_bytes(bytes: &[u8]) -> Result<ParsedBoard, String> {
    if bytes.len() < 8 || bytes[..8] != [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return Err("不是有效的 Altium PcbDoc（缺少 OLE 复合文件签名）".to_string());
    }
    let mut compound = CompoundFile::open(std::io::Cursor::new(bytes.to_vec()))
        .map_err(|error| format!("无法打开 OLE 复合文件：{error}"))?;
    let board = read_section_data(&mut compound, "Board")
        .ok_or_else(|| "缺少 Board6 数据，可能不是 Altium PCB 文件".to_string())?;
    let components = read_section_data(&mut compound, "Components").unwrap_or(board.clone());
    let pads = parse_pads(&read_section_data(&mut compound, "Pads").unwrap_or_default());
    let vias = parse_vias(&read_section_data(&mut compound, "Vias").unwrap_or_default());
    let tracks = read_section_data(&mut compound, "Tracks").unwrap_or_default();
    let arcs = read_section_data(&mut compound, "Arcs").unwrap_or_default();
    let fills = read_section_data(&mut compound, "Fills").unwrap_or_default();
    let polygons = read_section_data(&mut compound, "Polygons")
        .map(|data| parse_polygons(&data))
        .unwrap_or_default();
    let regions = read_section_data(&mut compound, "Regions")
        .map(|data| parse_regions(&data))
        .unwrap_or_default();
    let nets = read_section_data(&mut compound, "Nets")
        .map(|data| parse_nets(&data))
        .unwrap_or_default();
    Ok(ParsedBoard {
        components: parse_components(&components),
        pads,
        vias,
        tracks: parse_tracks(&tracks),
        arcs: parse_arcs(&arcs),
        fills: parse_fills(&fills),
        polygons,
        regions,
        nets,
        outline: parse_board_outline(&board),
    })
}

// ── IBOM data model ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Footprint {
    refdes: String,
    layer: &'static str,
    bbox: (f64, f64, f64, f64), // min x, min y, max x, max y in screen mm
    pads: Vec<Value>,
}

fn screen(x: f64, y: f64) -> [f64; 2] {
    [round3(x), round3(-y)]
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn pad_shape(code: u8, width: f64, height: f64) -> (&'static str, Option<f64>) {
    match code {
        1 => {
            if (width - height).abs() < 0.02 {
                ("circle", None)
            } else {
                ("oval", None)
            }
        }
        2 => ("rect", None),
        3 => ("chamfrect", Some(width.min(height) * 0.25)),
        9 => ("roundrect", Some(width.min(height) * 0.25)),
        _ => ("rect", None),
    }
}

fn pad_json(pad: &PcbPad, net: Option<&str>) -> Option<Value> {
    let (pad_type, layers, width, height, shape_code) = match pad.layer {
        LAYER_TOP => ("smd", vec!["F"], pad.top_x, pad.top_y, pad.top_shape),
        LAYER_BOTTOM => (
            "smd",
            vec!["B"],
            pad.bottom_x,
            pad.bottom_y,
            pad.bottom_shape,
        ),
        LAYER_MULTI => ("th", vec!["F", "B"], pad.top_x, pad.top_y, pad.top_shape),
        _ => return None,
    };
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let (shape, radius) = pad_shape(shape_code, width, height);
    let mut object = serde_json::Map::new();
    object.insert("type".into(), json!(pad_type));
    object.insert("shape".into(), json!(shape));
    object.insert("pos".into(), json!(screen(pad.x_mm, pad.y_mm)));
    object.insert("angle".into(), json!(round3(-pad.rotation)));
    object.insert("size".into(), json!([round3(width), round3(height)]));
    object.insert("layers".into(), json!(layers));
    if let Some(net) = net {
        object.insert("net".into(), json!(net));
    }
    if let Some(radius) = radius {
        object.insert("radius".into(), json!(round3(radius)));
        if shape == "chamfrect" {
            object.insert("chamfpos".into(), json!([0, 0]));
            object.insert("chamfratio".into(), json!(0.5));
        }
    }
    if pad_type == "th" {
        let hole = pad.hole.max(0.0);
        object.insert("drillsize".into(), json!([round3(hole), round3(hole)]));
        object.insert("drillshape".into(), json!("circle"));
    }
    if pad.name == "1" || pad.name.eq_ignore_ascii_case("A1") {
        object.insert("pin1".into(), json!(1));
    }
    Some(Value::Object(object))
}

fn pad_bounds(pads: &[&PcbPad]) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for pad in pads {
        let (w, h) = match pad.layer {
            LAYER_TOP | LAYER_MULTI => (pad.top_x, pad.top_y),
            LAYER_BOTTOM => (pad.bottom_x, pad.bottom_y),
            _ => continue,
        };
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let angle = pad.rotation.to_radians();
        let (sin, cos) = angle.sin_cos();
        let ex = (cos.abs() * w + sin.abs() * h) * 0.5;
        let ey = (sin.abs() * w + cos.abs() * h) * 0.5;
        let cx = pad.x_mm;
        let cy = -pad.y_mm;
        let item = (cx - ex, cy - ey, cx + ex, cy + ey);
        bounds = Some(match bounds {
            Some((minx, miny, maxx, maxy)) => (
                minx.min(item.0),
                miny.min(item.1),
                maxx.max(item.2),
                maxy.max(item.3),
            ),
            None => item,
        });
    }
    bounds
}

fn drawing_from_track(track: &PcbTrack) -> Value {
    json!({
        "type": "segment",
        "start": screen(track.start[0], track.start[1]),
        "end": screen(track.end[0], track.end[1]),
        "width": round3(track.width.max(0.05)),
        "layer": track.layer
    })
}

fn fill_svgpath(fill: &PcbFill) -> String {
    let cx = (fill.x1_mm + fill.x2_mm) * 0.5;
    let cy = (fill.y1_mm + fill.y2_mm) * 0.5;
    let angle = fill.rotation.to_radians();
    let (sin, cos) = angle.sin_cos();
    let corners = [
        (fill.x1_mm, fill.y1_mm),
        (fill.x1_mm, fill.y2_mm),
        (fill.x2_mm, fill.y2_mm),
        (fill.x2_mm, fill.y1_mm),
    ];
    let points: Vec<String> = corners
        .iter()
        .map(|(x, y)| {
            let dx = x - cx;
            let dy = y - cy;
            let rx = cx + dx * cos - dy * sin;
            let ry = cy + dx * sin + dy * cos;
            format!("{} {}", round3(rx), round3(-ry))
        })
        .collect();
    format!(
        "M {} L {} L {} L {} Z",
        points[0], points[1], points[2], points[3]
    )
}

fn drawing_from_arc(arc: &PcbArc) -> Value {
    json!({
        "type": "arc",
        "start": screen(arc.center[0], arc.center[1]),
        "radius": round3(arc.radius),
        "startangle": round3(-arc.end_angle),
        "endangle": round3(-arc.start_angle),
        "width": round3(arc.width.max(0.05)),
        "layer": arc.layer
    })
}

fn component_prefix(reference: &str) -> &str {
    let end = reference
        .find(|ch: char| !ch.is_ascii_alphabetic())
        .unwrap_or(reference.len());
    &reference[..end]
}

fn bom_entry(group: &BomGroup, refs: impl Iterator<Item = (String, usize)>) -> Option<Value> {
    let refs: Vec<Value> = refs
        .map(|(reference, index)| json!([reference, index]))
        .collect();
    if refs.is_empty() {
        return None;
    }
    let quantity = refs.len();
    Some(json!([
        quantity,
        group.value,
        group.footprint,
        refs,
        [],
        group.comment,
        null,
        ["", ""]
    ]))
}

struct BomGroup {
    key: String,
    value: String,
    footprint: String,
    comment: String,
    refs: Vec<(String, usize)>,
}

/// The net name for an Altium net index, or `None` for the unconnected net
/// (`NONE`) and indices without a `Nets6` entry.
fn net_name(nets: &[String], id: u16) -> Option<&str> {
    if id == NONE {
        return None;
    }
    nets.get(id as usize)
        .map(String::as_str)
        .filter(|name| !name.is_empty())
}

/// Builds the viewer's net-name list. `Nets6` is authoritative; if a copper
/// primitive references an index past the list (or the stream is missing),
/// pad the list with stable synthetic names so those primitives can still be
/// highlighted together instead of silently becoming unconnected.
fn resolved_net_names(board: &ParsedBoard) -> Vec<String> {
    let mut nets = board.nets.clone();
    for id in board
        .tracks
        .iter()
        .map(|track| track.net)
        .chain(board.pads.iter().map(|pad| pad.net))
        .chain(board.vias.iter().map(|via| via.net))
        .chain(board.fills.iter().map(|fill| fill.net))
        .chain(board.polygons.iter().map(|polygon| polygon.net))
        .chain(board.regions.iter().map(|region| region.net))
    {
        if id != NONE && id as usize >= nets.len() {
            nets.resize(id as usize + 1, String::new());
        }
    }
    for (index, name) in nets.iter_mut().enumerate() {
        if name.trim().is_empty() {
            *name = format!("Net{}", index + 1);
        }
    }
    nets
}

fn build_pcbdata(
    board: &ParsedBoard,
    title: &str,
    options: &WaveBomOptions,
) -> (Value, usize, usize) {
    let nets = resolved_net_names(board);
    let mut pads_by_component: HashMap<u16, Vec<&PcbPad>> = HashMap::new();
    let mut free_pads = Vec::new();
    for pad in &board.pads {
        if pad.layer != LAYER_TOP && pad.layer != LAYER_BOTTOM && pad.layer != LAYER_MULTI {
            continue;
        }
        if pad.component == NONE {
            free_pads.push(pad);
        } else {
            pads_by_component
                .entry(pad.component)
                .or_default()
                .push(pad);
        }
    }
    if options.include_vias {
        free_pads.extend(board.vias.iter());
    }

    let mut footprints = Vec::new();
    let mut skipped = Vec::new();
    let mut groups: Vec<BomGroup> = Vec::new();
    for (index, component) in board.components.iter().enumerate() {
        let component_index = index as u16;
        let pads = pads_by_component
            .get(&component_index)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let pad_net = |pad: &PcbPad| {
            if options.include_nets {
                net_name(&nets, pad.net)
            } else {
                None
            }
        };
        let pad_values: Vec<Value> = pads
            .iter()
            .filter_map(|pad| pad_json(pad, pad_net(pad)))
            .collect();
        let bounds = pad_bounds(pads).unwrap_or_else(|| {
            let cx = component.x_mm;
            let cy = -component.y_mm;
            (cx - 1.5, cy - 1.5, cx + 1.5, cy + 1.5)
        });
        let layer = if component.bottom { "B" } else { "F" };
        let mut footprint = Footprint {
            refdes: component.refdes.clone(),
            layer,
            bbox: bounds,
            pads: pad_values,
        };
        // The blacklist mirrors the reference dialog's General tab. A skipped
        // part stays drawable and highlighted on the board, but is left out of
        // the BOM tables and the placement statistics.
        let dnp = footprint.refdes.is_empty() || matches!(component.comment.trim(), "DNP" | "~");
        let single_pad = footprint.pads.len() <= 1;
        // Altium pads that span the whole board (Multi Layer) are the
        // through-hole pins; a footprint with any of them is a TH component.
        let through_hole = pads.iter().any(|pad| pad.layer == LAYER_MULTI);
        let skip = (options.blacklist_dnp && dnp)
            || (options.blacklist_one_pad && single_pad)
            || (options.blacklist_th && through_hole);
        if skip {
            skipped.push(index);
        }
        let _ = &mut footprint;
        footprints.push(footprint);

        if !skip {
            let value = if component.comment.trim().is_empty() {
                component.pattern.clone()
            } else {
                component.comment.clone()
            };
            let prefix = component_prefix(&component.refdes);
            let key = format!(
                "k{}{}{}{}",
                prefix, component.pattern, value, component.comment
            );
            if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
                group.refs.push((component.refdes.clone(), index));
            } else {
                groups.push(BomGroup {
                    key,
                    value,
                    footprint: component.pattern.clone(),
                    comment: component.comment.clone(),
                    refs: vec![(component.refdes.clone(), index)],
                });
            }
        }
    }

    if !free_pads.is_empty() {
        let values: Vec<Value> = free_pads
            .iter()
            .filter_map(|pad| {
                pad_json(
                    pad,
                    if options.include_nets {
                        net_name(&nets, pad.net)
                    } else {
                        None
                    },
                )
            })
            .collect();
        if !values.is_empty() {
            let bounds = pad_bounds(&free_pads).unwrap_or((0.0, 0.0, 0.0, 0.0));
            skipped.push(footprints.len());
            footprints.push(Footprint {
                refdes: String::new(),
                layer: "F",
                bbox: bounds,
                pads: values,
            });
        }
    }

    let footprints_json: Vec<Value> = footprints
        .iter()
        .map(|footprint| {
            let (minx, miny, maxx, maxy) = footprint.bbox;
            json!({
                "bbox": {
                    "pos": [round3(minx), round3(miny)],
                    "relpos": [0, 0],
                    "size": [round3(maxx - minx), round3(maxy - miny)],
                    "angle": 0
                },
                "center": [round3((minx + maxx) * 0.5), round3((miny + maxy) * 0.5)],
                "ref": footprint.refdes,
                "layer": footprint.layer,
                "drawings": [],
                "pads": footprint.pads
            })
        })
        .collect();

    let both: Vec<Value> = groups
        .iter()
        .filter_map(|group| bom_entry(group, group.refs.iter().cloned()))
        .collect();
    let front: Vec<Value> = groups
        .iter()
        .filter_map(|group| {
            bom_entry(
                group,
                group
                    .refs
                    .iter()
                    .filter(|(_, index)| footprints.get(*index).is_some_and(|fp| fp.layer == "F"))
                    .cloned(),
            )
        })
        .collect();
    let back: Vec<Value> = groups
        .iter()
        .filter_map(|group| {
            bom_entry(
                group,
                group
                    .refs
                    .iter()
                    .filter(|(_, index)| footprints.get(*index).is_some_and(|fp| fp.layer == "B"))
                    .cloned(),
            )
        })
        .collect();

    let mut edges = Vec::new();
    // The General tab's "PCB outline layer": draw the board outline from the
    // selected layer's tracks and arcs. `Board6` is the fallback for boards
    // whose outline is only stored as the board shape rather than as layer
    // primitives.
    let outline_layer = options.outline_layer();
    for track in &board.tracks {
        if track.layer != outline_layer || track.polygon != NONE {
            continue;
        }
        edges.push(json!({
            "type": "segment",
            "start": screen(track.start[0], track.start[1]),
            "end": screen(track.end[0], track.end[1]),
            "width": round3(track.width.max(0.05)),
            "layer": outline_layer
        }));
    }
    for arc in &board.arcs {
        if arc.layer != outline_layer || arc.polygon != NONE {
            continue;
        }
        edges.push(json!({
            "type": "arc",
            "start": screen(arc.center[0], arc.center[1]),
            "radius": round3(arc.radius),
            "startangle": round3(-arc.end_angle),
            "endangle": round3(-arc.start_angle),
            "width": round3(arc.width.max(0.05)),
            "layer": outline_layer
        }));
    }
    if edges.is_empty() && board.outline.len() >= 2 {
        let count = board.outline.len();
        for index in 0..count {
            let start = &board.outline[index];
            let end = &board.outline[(index + 1) % count];
            if (start.x_mm - end.x_mm).abs() < 1e-6 && (start.y_mm - end.y_mm).abs() < 1e-6 {
                continue;
            }
            edges.push(json!({
                "type": "segment",
                "start": screen(start.x_mm, start.y_mm),
                "end": screen(end.x_mm, end.y_mm),
                "width": 0.2,
                "layer": outline_layer
            }));
        }
    }

    let mut edges_bbox = board_bbox(&edges);
    if edges_bbox.is_none() {
        edges_bbox = footprints_bounds(&footprints, 5.0);
    }
    let edges_bbox = edges_bbox.unwrap_or((-10.0, -10.0, 10.0, 10.0));
    let mut bounds = serde_json::Map::new();
    bounds.insert("minx".into(), json!(round3(edges_bbox.0)));
    bounds.insert("miny".into(), json!(round3(edges_bbox.1)));
    bounds.insert("maxx".into(), json!(round3(edges_bbox.2)));
    bounds.insert("maxy".into(), json!(round3(edges_bbox.3)));

    let mut silkscreen_front = Vec::new();
    let mut silkscreen_back = Vec::new();
    for track in &board.tracks {
        if track.layer == LAYER_TOP_OVERLAY {
            silkscreen_front.push(drawing_from_track(track));
        } else if track.layer == LAYER_BOTTOM_OVERLAY {
            silkscreen_back.push(drawing_from_track(track));
        }
    }
    for arc in &board.arcs {
        if arc.layer == LAYER_TOP_OVERLAY {
            silkscreen_front.push(drawing_from_arc(arc));
        } else if arc.layer == LAYER_BOTTOM_OVERLAY {
            silkscreen_back.push(drawing_from_arc(arc));
        }
    }
    let mut copper_tracks_front = Vec::new();
    let mut copper_tracks_back = Vec::new();
    for track in &board.tracks {
        if track.polygon != NONE {
            continue;
        }
        let net = if options.include_nets {
            net_name(&nets, track.net)
        } else {
            None
        };
        let item = json!({
            "type": "segment",
            "start": screen(track.start[0], track.start[1]),
            "end": screen(track.end[0], track.end[1]),
            "width": round3(track.width.max(0.05)),
            "net": net,
            "layer": track.layer
        });
        if track.layer == LAYER_TOP {
            copper_tracks_front.push(item);
        } else if track.layer == LAYER_BOTTOM {
            copper_tracks_back.push(item);
        }
    }
    let mut zones_front = Vec::new();
    let mut zones_back = Vec::new();
    for fill in &board.fills {
        let svgpath = fill_svgpath(fill);
        let net = if options.include_nets {
            net_name(&nets, fill.net)
        } else {
            None
        };
        match fill.layer {
            LAYER_TOP => zones_front.push(json!({
                "type": "polygon",
                "svgpath": svgpath,
                "net": net,
                "layer": fill.layer
            })),
            LAYER_BOTTOM => zones_back.push(json!({
                "type": "polygon",
                "svgpath": svgpath,
                "net": net,
                "layer": fill.layer
            })),
            LAYER_TOP_OVERLAY => silkscreen_front.push(json!({
                "type": "polygon",
                "svgpath": svgpath,
                "layer": fill.layer
            })),
            LAYER_BOTTOM_OVERLAY => silkscreen_back.push(json!({
                "type": "polygon",
                "svgpath": svgpath,
                "layer": fill.layer
            })),
            _ => {}
        }
    }
    // Flooded polygon pours live in `Regions6`. Each region references a
    // `Polygons6` entry for its net; the region itself usually stores the
    // unconnected net. Emit them as zones so both sides show their actual
    // copper pour, holes included, and the highlight pass can light the pour
    // along with the tracks of the same net.
    for region in &board.regions {
        if region.kind != 0
            || region.is_cutout
            || region.is_keepout
            || region.component != NONE
            || region.outline.len() < 3
        {
            continue;
        }
        let polygon = if region.polygon != NONE {
            match board.polygons.get(region.polygon as usize) {
                Some(polygon) => Some(polygon),
                None => continue,
            }
        } else {
            None
        };
        let layer = if region.layer == LAYER_TOP || region.layer == LAYER_BOTTOM {
            region.layer
        } else if let Some(layer) = polygon.and_then(|polygon| polygon.layer) {
            layer
        } else {
            continue;
        };
        let net_id = polygon
            .map(|polygon| polygon.net)
            .filter(|net| *net != NONE)
            .unwrap_or(region.net);
        let mut polygons = Vec::with_capacity(1 + region.holes.len());
        let point_list = |points: &[[f64; 2]]| -> Vec<Value> {
            points
                .iter()
                .map(|point| json!([round3(point[0]), round3(point[1])]))
                .collect()
        };
        polygons.push(Value::Array(point_list(&region.outline)));
        for hole in &region.holes {
            if hole.len() >= 3 {
                polygons.push(Value::Array(point_list(hole)));
            }
        }
        let zone = json!({
            "type": "polygon",
            "polygons": polygons,
            "fillrule": "evenodd",
            "net": if options.include_nets {
                net_name(&nets, net_id)
            } else {
                None
            },
            "layer": layer
        });
        if layer == LAYER_TOP {
            zones_front.push(zone);
        } else {
            zones_back.push(zone);
        }
    }

    let mut data = json!({
        "metadata": {
            "title": title,
            "revision": "",
            "company": "",
            "date": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        },
        "edges": edges,
        "edges_bbox": Value::Object(bounds),
        "footprints": footprints_json,
        "silkscreen": {"F": silkscreen_front, "B": silkscreen_back},
        "fabrication": {"F": [], "B": []},
        // No text primitives are emitted, but the viewer expects the key.
        "font_data": {" ": {"w": 1.0, "l": []}},
        "bom": {
            "both": both,
            "F": front,
            "B": back,
            "skipped": skipped,
            "has_schematic": true
        },
        "ibom_version": "v2.3"
    });
    // The reference fork omits the tracks and zones keys entirely when
    // "Include tracks/solid polygons" is off; the viewer hides its track and
    // pour visibility checkboxes based on that presence test.
    if options.include_tracks_polygons {
        data["tracks"] = json!({"F": copper_tracks_front, "B": copper_tracks_back});
        data["zones"] = json!({"F": zones_front, "B": zones_back});
    }
    if options.include_nets {
        data["nets"] = json!(nets);
    }
    let group_count = groups.len();
    let skipped_count = skipped.len();
    (data, group_count, skipped_count)
}

fn trim_bounds(mut bounds: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    if bounds.2 - bounds.0 < 1.0 {
        bounds.0 -= 1.0;
        bounds.2 += 1.0;
    }
    if bounds.3 - bounds.1 < 1.0 {
        bounds.1 -= 1.0;
        bounds.3 += 1.0;
    }
    bounds
}

fn board_bbox(edges: &[Value]) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    let mut include = |x: f64, y: f64| {
        bounds = Some(match bounds {
            Some((minx, miny, maxx, maxy)) => (minx.min(x), miny.min(y), maxx.max(x), maxy.max(y)),
            None => (x, y, x, y),
        });
    };
    for edge in edges {
        if edge.get("type").and_then(Value::as_str) == Some("arc") {
            let Some(center) = edge.get("start").and_then(Value::as_array) else {
                continue;
            };
            let (Some(x), Some(y)) = (
                center.first().and_then(Value::as_f64),
                center.get(1).and_then(Value::as_f64),
            ) else {
                continue;
            };
            let radius = edge.get("radius").and_then(Value::as_f64).unwrap_or(0.0);
            include(x - radius, y - radius);
            include(x + radius, y + radius);
        } else {
            for key in ["start", "end"] {
                let Some(point) = edge.get(key).and_then(Value::as_array) else {
                    continue;
                };
                let (Some(x), Some(y)) = (
                    point.first().and_then(Value::as_f64),
                    point.get(1).and_then(Value::as_f64),
                ) else {
                    continue;
                };
                include(x, y);
            }
        }
    }
    bounds.map(trim_bounds)
}

fn footprints_bounds(footprints: &[Footprint], margin: f64) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for footprint in footprints {
        let (minx, miny, maxx, maxy) = footprint.bbox;
        bounds = Some(match bounds {
            Some((a, b, c, d)) => (a.min(minx), b.min(miny), c.max(maxx), d.max(maxy)),
            None => (minx, miny, maxx, maxy),
        });
    }
    bounds.map(|(minx, miny, maxx, maxy)| {
        trim_bounds((minx - margin, miny - margin, maxx + margin, maxy + margin))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property_block(text: &str) -> Vec<u8> {
        // Altium's length includes the trailing NUL terminator.
        let mut bytes = ((text.len() + 1) as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(0);
        bytes
    }

    fn test_pad(name: &str, layer: u8, net: u16, component: u16, x_mm: f64, y_mm: f64) -> PcbPad {
        PcbPad {
            name: name.to_string(),
            layer,
            net,
            component,
            x_mm,
            y_mm,
            top_x: 1.0,
            top_y: 0.5,
            bottom_x: 1.0,
            bottom_y: 0.5,
            hole: 0.0,
            top_shape: 1,
            bottom_shape: 1,
            rotation: 0.0,
        }
    }

    fn test_component(refdes: &str, pattern: &str, comment: &str) -> PcbComponent {
        PcbComponent {
            refdes: refdes.to_string(),
            pattern: pattern.to_string(),
            comment: comment.to_string(),
            x_mm: 0.0,
            y_mm: 0.0,
            rotation: 0.0,
            bottom: false,
        }
    }

    /// Reads back the `var config = {...};` object `render_html` embeds.
    fn html_config(html: &str) -> Value {
        let start = html.find("var config = ").unwrap() + "var config = ".len();
        let rest = &html[start..];
        // The template's own line endings are CRLF while some embedded script
        // text is LF-only, so take whichever config terminator occurs first.
        let end = [";\r\n", ";\n"]
            .iter()
            .filter_map(|terminator| rest.find(terminator))
            .min()
            .expect("config terminator");
        let text = rest[..end].trim();
        serde_json::from_str(text)
            .unwrap_or_else(|error| panic!("embedded config JSON: {error}: {text:?}"))
    }

    #[test]
    fn parses_component_properties_and_rotates_back_layer() {
        let mut stream = property_block(
            "|SOURCEDESIGNATOR=U1|PATTERN=LQFN-56|COMMENT=RP2040|X=100mil|Y=200mil|ROTATION=90|LAYER=BOTTOM|",
        );
        stream.extend(property_block(
            "|SOURCEDESIGNATOR=R1|PATTERN=0402|COMMENT=10k|X=0mil|Y=0mil|ROTATION=0|LAYER=TOP|",
        ));
        let components = parse_components(&stream);
        assert_eq!(components.len(), 2);
        assert_eq!(components[0].refdes, "U1");
        assert_eq!(components[0].pattern, "LQFN-56");
        assert_eq!(components[0].comment, "RP2040");
        assert!((components[0].x_mm - 2.54).abs() < 1e-9);
        assert!((components[0].y_mm - 5.08).abs() < 1e-9);
        assert_eq!(components[0].rotation, 90.0);
        assert!(components[0].bottom);
        assert!(!components[1].bottom);
    }

    #[test]
    fn repairs_gbk_component_text_decoded_as_windows_1252() {
        // "双向" in GBK is CB AB CF F2; older Chinese boards save component
        // comments in that code page rather than UTF-8.
        let mut raw = b"|SOURCEDESIGNATOR=D1|PATTERN=SOD-323|COMMENT=SOD-323 ".to_vec();
        raw.extend_from_slice(&[0xcb, 0xab, 0xcf, 0xf2]);
        raw.push(b'|');
        let mut stream = ((raw.len() + 1) as u32).to_le_bytes().to_vec();
        stream.extend_from_slice(&raw);
        stream.push(0);
        let components = parse_components(&stream);
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].comment, "SOD-323 双向");
    }

    #[test]
    fn parses_track_record_and_screen_coordinates() {
        let mut payload = vec![0u8; 37];
        payload[0] = LAYER_KEEP_OUT;
        payload[3..5].copy_from_slice(&0xFFFFu16.to_le_bytes());
        payload[5..7].copy_from_slice(&0xFFFFu16.to_le_bytes());
        payload[7..9].copy_from_slice(&0xFFFFu16.to_le_bytes());
        payload[13..17].copy_from_slice(&1_000_000i32.to_le_bytes());
        payload[17..21].copy_from_slice(&2_000_000i32.to_le_bytes());
        payload[21..25].copy_from_slice(&3_000_000i32.to_le_bytes());
        payload[25..29].copy_from_slice(&4_000_000i32.to_le_bytes());
        payload[29..33].copy_from_slice(&100_000i32.to_le_bytes());
        let mut stream = vec![4u8];
        stream.extend((payload.len() as u32).to_le_bytes());
        stream.extend(payload);
        let tracks = parse_tracks(&stream);
        assert_eq!(tracks.len(), 1);
        let track = &tracks[0];
        assert_eq!(track.layer, LAYER_KEEP_OUT);
        assert_eq!(track.component, NONE);
        assert!((track.start[0] - 2.54).abs() < 1e-9);
        assert!((track.start[1] - 5.08).abs() < 1e-9);
        assert!((track.width - 0.254).abs() < 1e-9);
    }

    #[test]
    fn parses_net_names_from_the_nets6_property_records() {
        let mut stream = property_block("|NAME=GND|");
        stream.extend(property_block("|NAME=+3V3|"));
        stream.extend(property_block("|NAME=|"));
        assert_eq!(
            parse_nets(&stream),
            vec!["GND".to_string(), "+3V3".to_string(), "Net3".to_string()]
        );
        assert!(parse_nets(&[]).is_empty());
    }

    #[test]
    fn reads_the_net_index_from_pad_and_via_records() {
        // A minimal Pads6 record: marker, name, three empty subrecords, the
        // geometry subrecord (net at offset 3) and an empty shape subrecord.
        let mut stream = vec![2u8];
        let mut name = vec![1u8];
        name.extend_from_slice(b"1");
        stream.extend((name.len() as u32).to_le_bytes());
        stream.extend(name);
        for _ in 0..3 {
            stream.extend(0u32.to_le_bytes());
        }
        let mut geometry = vec![0u8; 64];
        geometry[0] = LAYER_TOP;
        geometry[3..5].copy_from_slice(&7u16.to_le_bytes());
        geometry[7..9].copy_from_slice(&0u16.to_le_bytes());
        geometry[21..25].copy_from_slice(&1_000_000i32.to_le_bytes());
        geometry[25..29].copy_from_slice(&1_000_000i32.to_le_bytes());
        geometry[49] = 1;
        geometry[51] = 1;
        stream.extend((geometry.len() as u32).to_le_bytes());
        stream.extend(geometry);
        stream.extend(0u32.to_le_bytes());

        let pads = parse_pads(&stream);
        assert_eq!(pads.len(), 1);
        assert_eq!(pads[0].net, 7);
        assert_eq!(pad_json(&pads[0], Some("VCC")).unwrap()["net"], "VCC");
        assert!(pad_json(&pads[0], None).unwrap().get("net").is_none());

        let mut via_payload = vec![0u8; 31];
        via_payload[3..5].copy_from_slice(&7u16.to_le_bytes());
        via_payload[13..17].copy_from_slice(&1_000_000i32.to_le_bytes());
        via_payload[17..21].copy_from_slice(&2_000_000i32.to_le_bytes());
        via_payload[21..25].copy_from_slice(&800_000i32.to_le_bytes());
        via_payload[25..29].copy_from_slice(&400_000i32.to_le_bytes());
        via_payload[29] = LAYER_TOP;
        via_payload[30] = LAYER_BOTTOM;
        let mut vias = vec![3u8];
        vias.extend((via_payload.len() as u32).to_le_bytes());
        vias.extend(via_payload);
        let vias = parse_vias(&vias);
        assert_eq!(vias.len(), 1);
        assert_eq!(vias[0].net, 7);
    }

    #[test]
    fn emits_net_names_for_tracks_zones_and_pads_so_the_viewer_can_highlight_them() {
        let board = ParsedBoard {
            nets: vec!["GND".to_string(), "+3V3".to_string()],
            tracks: vec![
                PcbTrack {
                    layer: LAYER_TOP,
                    net: 1,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 0.0],
                    end: [2.54, 0.0],
                    width: 0.254,
                },
                PcbTrack {
                    // The same net routed on the back must carry the same net
                    // name, so the viewer can highlight both layers together.
                    layer: LAYER_BOTTOM,
                    net: 1,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 1.0],
                    end: [2.54, 1.0],
                    width: 0.254,
                },
            ],
            fills: vec![PcbFill {
                layer: LAYER_BOTTOM,
                net: 0,
                x1_mm: 0.0,
                y1_mm: 0.0,
                x2_mm: 2.54,
                y2_mm: 2.54,
                rotation: 0.0,
            }],
            pads: vec![PcbPad {
                name: "1".to_string(),
                layer: LAYER_TOP,
                net: 0,
                component: NONE,
                x_mm: 0.0,
                y_mm: 0.0,
                top_x: 1.0,
                top_y: 1.0,
                bottom_x: 1.0,
                bottom_y: 1.0,
                hole: 0.0,
                top_shape: 1,
                bottom_shape: 1,
                rotation: 0.0,
            }],
            ..Default::default()
        };
        let (data, _, _) = build_pcbdata(&board, "nets", &WaveBomOptions::default());
        assert_eq!(data["nets"], json!(["GND", "+3V3"]));
        assert_eq!(data["tracks"]["F"][0]["net"], "+3V3");
        assert_eq!(data["tracks"]["B"][0]["net"], data["tracks"]["F"][0]["net"]);
        assert_eq!(data["zones"]["B"][0]["net"], "GND");
        assert_eq!(data["footprints"][0]["pads"][0]["net"], "GND");

        // A copper net index missing from Nets6 still gets a stable name, and
        // the unconnected net never matches a named net.
        let board = ParsedBoard {
            tracks: vec![
                PcbTrack {
                    layer: LAYER_TOP,
                    net: 2,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 0.0],
                    end: [1.0, 0.0],
                    width: 0.2,
                },
                PcbTrack {
                    layer: LAYER_TOP,
                    net: NONE,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 1.0],
                    end: [1.0, 1.0],
                    width: 0.2,
                },
            ],
            ..Default::default()
        };
        let (data, _, _) = build_pcbdata(&board, "fallback", &WaveBomOptions::default());
        assert_eq!(data["nets"], json!(["Net1", "Net2", "Net3"]));
        assert_eq!(data["tracks"]["F"][0]["net"], "Net3");
        assert!(data["tracks"]["F"][1]["net"].is_null());
        assert_eq!(resolved_net_names(&ParsedBoard::default()).len(), 0);
    }

    fn region_block(
        layer: u8,
        net: u16,
        polygon: u16,
        component: u16,
        holes: &[Vec<(f64, f64)>],
        vertices: &[(f64, f64)],
        properties: &str,
    ) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(layer);
        payload.extend([0u8, 0u8]);
        payload.extend(net.to_le_bytes());
        payload.extend(polygon.to_le_bytes());
        payload.extend(component.to_le_bytes());
        payload.extend([0u8; 5]);
        payload.extend((holes.len() as u16).to_le_bytes());
        payload.extend([0u8; 2]);
        payload.extend(property_block(properties));
        payload.extend((vertices.len() as u32).to_le_bytes());
        for (x, y) in vertices {
            payload.extend(x.to_le_bytes());
            payload.extend(y.to_le_bytes());
        }
        for hole in holes {
            payload.extend((hole.len() as u32).to_le_bytes());
            for (x, y) in hole {
                payload.extend(x.to_le_bytes());
                payload.extend(y.to_le_bytes());
            }
        }
        let mut stream = vec![11u8];
        stream.extend((payload.len() as u32).to_le_bytes());
        stream.extend(payload);
        stream
    }

    #[test]
    fn parses_polygon_pours_and_their_flooded_regions() {
        let mut polygons = property_block("|LAYER=TOP|NET=1|");
        polygons.extend(property_block("|LAYER=BOTTOM|NET=0|"));
        let polygons = parse_polygons(&polygons);
        assert_eq!(polygons.len(), 2);
        assert_eq!(polygons[0].net, 1);
        assert_eq!(polygons[0].layer, Some(LAYER_TOP));
        assert_eq!(polygons[1].net, 0);
        assert_eq!(polygons[1].layer, Some(LAYER_BOTTOM));

        let outline = [
            (10_000_000.0, 20_000_000.0),
            (20_000_000.0, 20_000_000.0),
            (20_000_000.0, 30_000_000.0),
            (10_000_000.0, 30_000_000.0),
        ];
        let hole = [
            (12_000_000.0, 22_000_000.0),
            (16_000_000.0, 22_000_000.0),
            (16_000_000.0, 26_000_000.0),
        ];
        let stream = region_block(
            LAYER_TOP,
            NONE,
            0,
            NONE,
            &[hole.to_vec()],
            &outline,
            "|KIND=0|V7_LAYER=TOP|",
        );
        let regions = parse_regions(&stream);
        assert_eq!(regions.len(), 1);
        let region = &regions[0];
        assert_eq!(region.layer, LAYER_TOP);
        assert_eq!(region.polygon, 0);
        assert_eq!(region.kind, 0);
        assert_eq!(region.outline.len(), 4);
        assert!((region.outline[0][0] - 25.4).abs() < 1e-9);
        assert!((region.outline[0][1] + 50.8).abs() < 1e-9);
        assert!((region.outline[2][0] - 50.8).abs() < 1e-9);
        assert!((region.outline[2][1] + 76.2).abs() < 1e-9);
        assert_eq!(region.holes.len(), 1);
        assert_eq!(region.holes[0].len(), 3);
        assert!((region.holes[0][0][0] - 30.48).abs() < 1e-9);
        assert!((region.holes[0][0][1] + 55.88).abs() < 1e-9);

        let board = ParsedBoard {
            nets: vec!["GND".to_string(), "+3V3".to_string()],
            polygons,
            regions,
            ..Default::default()
        };
        let (data, _, _) = build_pcbdata(&board, "pour", &WaveBomOptions::default());
        let zones = data["zones"]["F"].as_array().unwrap();
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0]["net"], "+3V3");
        assert_eq!(zones[0]["fillrule"], "evenodd");
        assert_eq!(zones[0]["polygons"].as_array().unwrap().len(), 2);
        assert_eq!(zones[0]["polygons"][0].as_array().unwrap().len(), 4);
        assert_eq!(zones[0]["polygons"][1].as_array().unwrap().len(), 3);
    }

    #[test]
    fn parses_board_shape_vertices_from_board6() {
        let stream = property_block(
            "|VX0=1000mil|VY0=2000mil|VX1=3000mil|VY1=2000mil|VX2=3000mil|VY2=4000mil|VX3=1000mil|VY3=4000mil|",
        );
        let outline = parse_board_outline(&stream);
        assert_eq!(outline.len(), 4);
        assert!((outline[0].x_mm - 25.4).abs() < 1e-6);
        assert!((outline[0].y_mm - 50.8).abs() < 1e-6);
        assert!((outline[2].y_mm - 101.6).abs() < 1e-6);
    }

    #[test]
    fn renders_self_contained_viewer_with_embedded_data() {
        let board = ParsedBoard::default();
        let (pcbdata, _, _) = build_pcbdata(&board, "demo", &WaveBomOptions::default());
        let html = render_html(&pcbdata, &WaveBomOptions::default()).unwrap();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("var pcbdata = {"));
        assert!(html.contains("\"title\":\"demo\""));
        assert!(!html.contains("///PCBDATA///"));
        assert!(!html.contains("///CSS///"));
        assert!(html.contains("window.onload"));
        assert!(html.contains("id=\"clear-saved-checkboxes\""));
        assert!(html.contains("window.clearSavedCheckboxStates"));
    }

    #[test]
    fn viewer_treats_the_configured_board_rotation_as_degrees() {
        let options = WaveBomOptions {
            board_rotation: 45,
            ..WaveBomOptions::default()
        };
        let (pcbdata, _, _) = build_pcbdata(&ParsedBoard::default(), "rotation", &options);
        let html = render_html(&pcbdata, &options).unwrap();
        assert!(html.contains("settings.boardRotation = config.board_rotation;"));
        assert!(!html.contains("config.board_rotation * 5"));
        assert!(
            html.contains(
                "id=\"boardRotation\" type=\"range\" min=\"-180\" max=\"180\" step=\"1\""
            )
        );
        assert!(html.contains("settings.boardRotation = value;"));
        assert!(!html.contains("settings.boardRotation = value * 5"));
    }

    #[test]
    fn viewer_selection_is_click_driven_sticky_and_does_not_zoom() {
        let (pcbdata, _, _) = build_pcbdata(
            &ParsedBoard::default(),
            "selection",
            &WaveBomOptions::default(),
        );
        let html = render_html(&pcbdata, &WaveBomOptions::default()).unwrap();
        // Rows select on click; pointer hover and mouse-leave no longer touch
        // the selection, and copper hover highlighting is gone.
        assert!(html.contains("function setRowClickHandler(row, handler)"));
        assert!(html.contains("setRowClickHandler(tr, handler)"));
        assert!(!html.contains("tr.onmousemove = handler"));
        assert!(!html.contains("tr.onmouseleave"));
        assert!(!html.contains("handleHoverMove"));
        assert!(!html.contains("setHoveredNet"));
        assert!(!html.contains("clearPointerHighlight"));
        // Selecting a row or net only updates the highlight; it must not
        // change the board's zoom or pan, and clearing the selection must not
        // reset the view. Manual right-click zoom reset remains available.
        assert!(!html.contains("fitViewToSelection"));
        assert!(!html.contains("resetAllTransforms"));
        assert!(!html.contains("FIT_VIEW_MARGIN"));
        assert!(!html.contains("MAX_FIT_VIEW_ZOOM"));
        assert!(html.contains("function resetTransform(layerdict)"));
        assert!(html.contains("input.onclick = function(event) { event.stopPropagation(); };"));
    }

    #[test]
    fn each_soldering_map_export_gets_its_own_batch_folder() {
        let root = std::env::temp_dir().join(format!(
            "seex-ibom-batch-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let first = create_wave_batch_dir(&root, "demo").unwrap();
        let second = create_wave_batch_dir(&root, "demo").unwrap();
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(root.as_path()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parses_reference_pcbdoc_fixture_when_available() {
        let Some(path) = std::env::var_os("SEEX_PCBDOC_FIXTURE") else {
            return;
        };
        let bytes = fs::read(&path).unwrap();
        let board = parse_pcbdoc_bytes(&bytes).unwrap();
        assert!(!board.components.is_empty());
        let (data, groups, _) = build_pcbdata(&board, "fixture", &WaveBomOptions::default());
        assert!(groups > 0);
        assert!(data["footprints"].as_array().unwrap().len() >= board.components.len());
        let html = render_html(&data, &WaveBomOptions::default()).unwrap();
        assert!(html.contains("var pcbdata = {"));
        if let Some(output) = std::env::var_os("SEEX_IBOM_OUT") {
            let result = generate_interactive_bom(
                Path::new(&path),
                Path::new(&output),
                &WaveBomOptions::default(),
            )
            .unwrap();
            assert!(result.html_path.is_file());
        }
    }

    #[test]
    fn wave_defaults_preserve_the_existing_export_behavior() {
        let options = WaveBomOptions::default();
        assert!(options.include_tracks_polygons);
        assert!(options.include_vias);
        assert!(options.include_nets);
        assert!(options.blacklist_dnp);
        assert!(options.blacklist_one_pad);
        assert!(!options.blacklist_th);
        assert!(!options.outline_mechanical1);
        assert!(!options.dark_mode);
        assert!(options.show_pads);
        assert!(!options.show_fabrication);
        assert!(options.show_silkscreen);
        assert!(!options.highlight_pin1);
        assert!(options.redraw_on_drag);
        assert_eq!(options.board_rotation, 0);
        assert_eq!(options.checkboxes, "Sourced,Placed");
        assert_eq!(options.bom_view, "left-right");
        assert_eq!(options.layer_view, "FB");
        assert!(!options.open_browser);
        assert!(!options.open_explorer);

        let dirty = WaveBomOptions {
            board_rotation: 400,
            bom_view: "sideways".to_string(),
            layer_view: "somewhere".to_string(),
            checkboxes: " Sourced , , Placed ,".to_string(),
            ..WaveBomOptions::default()
        };
        let clean = dirty.normalized();
        assert_eq!(clean.board_rotation, 180);
        assert_eq!(clean.bom_view, "left-right");
        assert_eq!(clean.layer_view, "FB");
        assert_eq!(clean.checkboxes, "Sourced,Placed");

        let negative = WaveBomOptions {
            board_rotation: -270,
            bom_view: " BOM-ONLY ".to_string(),
            layer_view: " b ".to_string(),
            ..WaveBomOptions::default()
        }
        .normalized();
        assert_eq!(negative.board_rotation, -180);
        assert_eq!(negative.bom_view, "bom-only");
        assert_eq!(negative.layer_view, "B");
    }

    #[test]
    fn html_config_carries_every_html_defaults_option() {
        let options = WaveBomOptions {
            dark_mode: true,
            show_pads: false,
            show_fabrication: true,
            show_silkscreen: false,
            highlight_pin1: true,
            redraw_on_drag: false,
            board_rotation: -45,
            checkboxes: " Sourced, Checked ,".to_string(),
            bom_view: "top-bottom".to_string(),
            layer_view: "B".to_string(),
            ..WaveBomOptions::default()
        };
        let board = ParsedBoard::default();
        let (pcbdata, _, _) = build_pcbdata(&board, "html-options", &options);
        let html = render_html(&pcbdata, &options).unwrap();
        let config = html_config(&html);
        assert_eq!(config["dark_mode"], true);
        assert_eq!(config["show_pads"], false);
        assert_eq!(config["show_fabrication"], true);
        assert_eq!(config["show_silkscreen"], false);
        assert_eq!(config["highlight_pin1"], true);
        assert_eq!(config["redraw_on_drag"], false);
        assert_eq!(config["board_rotation"], -45);
        assert_eq!(config["checkboxes"], "Sourced,Checked");
        assert_eq!(config["bom_view"], "top-bottom");
        assert_eq!(config["layer_view"], "B");
        assert_eq!(config["extra_fields"], json!([]));
        assert!(config["settings_version"].is_string());

        // An out-of-range stored value must still produce a viewer-safe file.
        let odd = WaveBomOptions {
            board_rotation: 999,
            bom_view: "nonsense".to_string(),
            layer_view: "XX".to_string(),
            ..WaveBomOptions::default()
        };
        let (pcbdata, _, _) = build_pcbdata(&board, "clamped", &odd);
        let html = render_html(&pcbdata, &odd).unwrap();
        let config = html_config(&html);
        assert_eq!(config["board_rotation"], 180);
        assert_eq!(config["bom_view"], "left-right");
        assert_eq!(config["layer_view"], "FB");
    }

    fn options_test_board() -> ParsedBoard {
        ParsedBoard {
            nets: vec!["GND".to_string(), "+3V3".to_string()],
            pads: vec![test_pad("1", LAYER_TOP, 0, NONE, 1.0, 1.0)],
            vias: vec![test_pad("", LAYER_MULTI, 1, NONE, 2.0, 2.0)],
            tracks: vec![PcbTrack {
                layer: LAYER_TOP,
                net: 0,
                component: NONE,
                polygon: NONE,
                start: [0.0, 0.0],
                end: [5.0, 0.0],
                width: 0.2,
            }],
            fills: vec![PcbFill {
                layer: LAYER_TOP,
                net: 0,
                x1_mm: 0.0,
                y1_mm: 0.0,
                x2_mm: 2.0,
                y2_mm: 2.0,
                rotation: 0.0,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn include_options_remove_tracks_zones_nets_and_vias_independently() {
        let board = options_test_board();
        let defaults = WaveBomOptions::default();
        let (data, _, _) = build_pcbdata(&board, "all-data", &defaults);
        assert_eq!(data["tracks"]["F"].as_array().unwrap().len(), 1);
        assert_eq!(data["zones"]["F"].as_array().unwrap().len(), 1);
        assert_eq!(data["nets"], json!(["GND", "+3V3"]));
        assert_eq!(data["footprints"][0]["pads"].as_array().unwrap().len(), 2);
        assert_eq!(data["footprints"][0]["pads"][0]["net"], "GND");
        assert_eq!(data["footprints"][0]["pads"][1]["net"], "+3V3");

        let without_copper = WaveBomOptions {
            include_tracks_polygons: false,
            ..defaults.clone()
        };
        let (data, _, _) = build_pcbdata(&board, "no-copper", &without_copper);
        assert!(data.get("tracks").is_none());
        assert!(data.get("zones").is_none());
        // Nets and the other data are independent of the copper switch.
        assert!(data.get("nets").is_some());
        assert_eq!(data["footprints"][0]["pads"].as_array().unwrap().len(), 2);

        let without_nets = WaveBomOptions {
            include_nets: false,
            ..defaults.clone()
        };
        let (data, _, _) = build_pcbdata(&board, "no-nets", &without_nets);
        assert!(data.get("nets").is_none());
        assert!(data["tracks"]["F"][0]["net"].is_null());
        assert!(data["zones"]["F"][0]["net"].is_null());
        assert!(data["footprints"][0]["pads"][0].get("net").is_none());

        let without_vias = WaveBomOptions {
            include_vias: false,
            ..defaults.clone()
        };
        let (data, _, _) = build_pcbdata(&board, "no-vias", &without_vias);
        let pads = data["footprints"][0]["pads"].as_array().unwrap();
        assert_eq!(pads.len(), 1);
        assert_eq!(pads[0]["type"], "smd");

        // Switching the copper off in HTML data also keeps the rest of the
        // page working: no dangling tracks/zones keys are written.
        let (pcbdata, _, _) = build_pcbdata(&board, "no-copper", &without_copper);
        let html = render_html(&pcbdata, &without_copper).unwrap();
        assert!(!html.contains("\"tracks\":{\"F\""));
        assert!(!html.contains("\"zones\":{\"F\""));
    }

    #[test]
    fn blacklist_options_decide_which_components_reach_the_bom() {
        let board = ParsedBoard {
            components: vec![
                test_component("U1", "SOIC-8", "MCU"),
                test_component("R1", "0402", "10k"),
                test_component("D1", "SOD-323", "DNP"),
                test_component("T1", "TO-220", "Regulator"),
                test_component("C1", "0402", ""),
            ],
            pads: vec![
                // U1: ordinary two-pad SMD part.
                test_pad("1", LAYER_TOP, 0, 0, 0.0, 0.0),
                test_pad("2", LAYER_TOP, 0, 0, 2.0, 0.0),
                // R1: only one pad -> skiponepad.
                test_pad("1", LAYER_TOP, 1, 1, 0.0, 0.0),
                // D1: DNP comment.
                test_pad("1", LAYER_TOP, 1, 2, 0.0, 0.0),
                test_pad("2", LAYER_TOP, 1, 2, 2.0, 0.0),
                // T1: one of its pads is Multi Layer -> through-hole part.
                test_pad("1", LAYER_MULTI, 0, 3, 0.0, 0.0),
                test_pad("2", LAYER_MULTI, 0, 3, 2.54, 0.0),
                // C1: empty comment is not a DNP marker; its value falls back
                // to the footprint name and it stays in the BOM.
                test_pad("1", LAYER_TOP, 0, 4, 0.0, 0.0),
                test_pad("2", LAYER_TOP, 0, 4, 2.0, 0.0),
            ],
            nets: vec!["GND".to_string(), "SIG".to_string()],
            ..Default::default()
        };

        let groups = |options: &WaveBomOptions| {
            let (data, count, skipped) = build_pcbdata(&board, "blacklist", options);
            assert_eq!(data["bom"]["both"].as_array().unwrap().len(), count);
            // Every component remains on the board for drawing and highlighting.
            assert_eq!(data["footprints"].as_array().unwrap().len(), 5);
            (count, skipped)
        };

        let defaults = WaveBomOptions::default();
        let (count, skipped) = groups(&defaults);
        assert_eq!(count, 3, "U1, T1 and the empty-comment C1 are listed");
        assert_eq!(skipped, 2, "R1 is single-pad and D1 is DNP");

        let keep_single_pad = WaveBomOptions {
            blacklist_one_pad: false,
            ..defaults.clone()
        };
        assert_eq!(groups(&keep_single_pad).0, 4);

        let keep_dnp_comments = WaveBomOptions {
            blacklist_dnp: false,
            ..defaults.clone()
        };
        // R1 is still excluded by the one-pad rule.
        assert_eq!(groups(&keep_dnp_comments).0, 4);
        let keep_dnp_and_single_pad = WaveBomOptions {
            blacklist_dnp: false,
            blacklist_one_pad: false,
            ..defaults.clone()
        };
        assert_eq!(groups(&keep_dnp_and_single_pad).0, 5);

        let skip_through_hole = WaveBomOptions {
            blacklist_th: true,
            ..defaults.clone()
        };
        let (count, skipped) = groups(&skip_through_hole);
        assert_eq!(count, 2, "U1 and C1 survive when TH parts are blocked too");
        assert_eq!(skipped, 3);
    }

    #[test]
    fn outline_layer_choice_reads_that_layers_tracks_and_arcs() {
        let board = ParsedBoard {
            tracks: vec![
                PcbTrack {
                    layer: LAYER_KEEP_OUT,
                    net: NONE,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 0.0],
                    end: [10.0, 0.0],
                    width: 0.2,
                },
                PcbTrack {
                    layer: LAYER_MECHANICAL_1,
                    net: NONE,
                    component: NONE,
                    polygon: NONE,
                    start: [0.0, 0.0],
                    end: [20.0, 0.0],
                    width: 0.2,
                },
            ],
            arcs: vec![PcbArc {
                layer: LAYER_MECHANICAL_1,
                polygon: NONE,
                center: [20.0, 5.0],
                radius: 5.0,
                start_angle: 0.0,
                end_angle: 90.0,
                width: 0.2,
            }],
            // A stale Board6 shape must not override the explicitly chosen
            // layer while that layer has outline primitives.
            outline: vec![
                OutlineVertex {
                    x_mm: 0.0,
                    y_mm: 0.0,
                },
                OutlineVertex {
                    x_mm: 99.0,
                    y_mm: 0.0,
                },
                OutlineVertex {
                    x_mm: 99.0,
                    y_mm: 99.0,
                },
            ],
            ..Default::default()
        };

        let keep_out = WaveBomOptions::default();
        let (data, _, _) = build_pcbdata(&board, "keepout", &keep_out);
        let edges = data["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["layer"], LAYER_KEEP_OUT);
        assert_eq!(edges[0]["end"], json!([10.0, 0.0]));

        let mechanical = WaveBomOptions {
            outline_mechanical1: true,
            ..WaveBomOptions::default()
        };
        let (data, _, _) = build_pcbdata(&board, "mech1", &mechanical);
        let edges = data["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2, "Mechanical 1 track and arc");
        assert!(edges.iter().all(|edge| edge["layer"] == LAYER_MECHANICAL_1));
        assert_eq!(edges[0]["type"], "segment");
        assert_eq!(edges[0]["end"], json!([20.0, 0.0]));
        assert_eq!(edges[1]["type"], "arc");
        assert_eq!(edges[1]["radius"], 5.0);

        // With no primitives on the chosen layer, the Board6 board shape is
        // still available as the fallback outline.
        let board_shape_only = ParsedBoard {
            outline: vec![
                OutlineVertex {
                    x_mm: 0.0,
                    y_mm: 0.0,
                },
                OutlineVertex {
                    x_mm: 10.0,
                    y_mm: 0.0,
                },
                OutlineVertex {
                    x_mm: 10.0,
                    y_mm: 10.0,
                },
                OutlineVertex {
                    x_mm: 0.0,
                    y_mm: 10.0,
                },
            ],
            ..Default::default()
        };
        let (data, _, _) = build_pcbdata(&board_shape_only, "shape", &mechanical);
        let edges = data["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 4);
        assert_eq!(edges[0]["end"], json!([10.0, 0.0]));
    }
}
