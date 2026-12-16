//! Previews of what the Cadence export writes for a part, without writing anything.
//!
//! The preview runs the export's own conversion ([`prepare_part`]): the Capture
//! symbol is read back from the `<Package>` XML that goes into the `.olb`, the
//! footprint from the Allegro builder that writes the `.dra` script, and the 3D
//! model is the file the footprint maps (your 3D library's model or EasyEDA's,
//! logo removed) placed with the same STEP mapping Allegro gets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::cadence::allegro::{
    FootprintDrawing, build_allegro_footprint_with, footprint_pin_numbers,
};
use crate::cadence::capture::build_capture_part_for;
use crate::cadence::library_models::LibraryModels;
use crate::cadence::step_mesh::{Mesh, tessellate};
use crate::cadence::step_place::StepTransform;
use crate::cadence::workflow::{easyeda_model_on_footprint, prepare_part};
use crate::cadence::{CadenceLayout, CadencePaths};
use crate::easyeda::EasyedaApi;
use crate::easyeda::step_logo::plain_model;
use crate::error::Result;
use crate::lcsc::LcscClient;

/// Where previews look things up: the resolved export layout and the 3D library.
pub struct PreviewContext {
    pub layout: CadenceLayout,
    pub library_models: LibraryModels,
    pub english_metadata: bool,
    pub keep_model_logo: bool,
}

impl PreviewContext {
    pub fn new(
        output: &Path,
        library_name: &str,
        paths: &CadencePaths,
        english_metadata: bool,
        keep_model_logo: bool,
    ) -> Self {
        let output = std::path::absolute(output).unwrap_or_else(|_| output.to_path_buf());
        let layout = CadenceLayout::resolve(&output, library_name, paths);
        let library_models = LibraryModels::scan(&layout.model_root());
        Self {
            layout,
            library_models,
            english_metadata,
            keep_model_logo,
        }
    }
}

/// Where the previewed 3D model comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSource {
    /// A model in your 3D library (e.g. KiCad's); linked, not downloaded.
    Library(PathBuf),
    /// EasyEDA's model, written by the export to this file.
    EasyEda { file: PathBuf, logo_removed: bool },
    /// EasyEDA has no 3D model for the part.
    None,
}

/// Capture symbol as it is written into the `.olb` (Capture units, Y down).
#[derive(Debug, Clone, Default)]
pub struct SymbolDrawing {
    /// x1, y1, x2, y2, filled.
    pub rects: Vec<(i64, i64, i64, i64, bool)>,
    pub lines: Vec<((i64, i64), (i64, i64))>,
    pub polygons: Vec<(Vec<(i64, i64)>, bool)>,
    /// Bounding box x1, y1, x2, y2, filled.
    pub ellipses: Vec<(i64, i64, i64, i64, bool)>,
    /// Native arcs: circle bounding box (x1, y1, x2, y2), start and end points;
    /// counter-clockwise on screen from start to end.
    pub arcs: Vec<((i64, i64, i64, i64), (i64, i64), (i64, i64))>,
    /// x, y (top-left) and text.
    pub texts: Vec<(i64, i64, String)>,
    pub pins: Vec<SymbolPin>,
    pub show_pin_names: bool,
    pub show_pin_numbers: bool,
    pub reference: String,
    pub value: String,
    pub reference_at: (i64, i64),
    pub value_at: (i64, i64),
    pub body: (i64, i64, i64, i64),
    pub pcb_footprint: String,
    pub part_name: String,
}

#[derive(Debug, Clone, Default)]
pub struct SymbolPin {
    pub name: String,
    pub number: String,
    /// Connection end.
    pub hot: (i64, i64),
    /// Body end.
    pub start: (i64, i64),
    pub clock: bool,
    pub dot: bool,
    pub pin_type: u8,
}

impl SymbolDrawing {
    /// Extent of everything drawn, including the reference and value labels.
    pub fn extent(&self) -> (i64, i64, i64, i64) {
        let mut b = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        let mut add = |x: i64, y: i64| {
            b.0 = b.0.min(x);
            b.1 = b.1.min(y);
            b.2 = b.2.max(x);
            b.3 = b.3.max(y);
        };
        for r in &self.rects {
            add(r.0, r.1);
            add(r.2, r.3);
        }
        for e in &self.ellipses {
            add(e.0, e.1);
            add(e.2, e.3);
        }
        for arc in &self.arcs {
            for (x, y) in arc_points(arc, 16) {
                add(x.round() as i64, y.round() as i64);
            }
        }
        for (a, c) in &self.lines {
            add(a.0, a.1);
            add(c.0, c.1);
        }
        for (points, _) in &self.polygons {
            for p in points {
                add(p.0, p.1);
            }
        }
        for t in &self.texts {
            add(t.0, t.1);
            add(t.0 + 5 * t.2.chars().count() as i64, t.1 + 10);
        }
        for pin in &self.pins {
            add(pin.hot.0, pin.hot.1);
            add(pin.start.0, pin.start.1);
        }
        add(self.body.0, self.body.1);
        add(self.body.2, self.body.3);
        add(self.reference_at.0, self.reference_at.1 - 10);
        add(self.value_at.0, self.value_at.1 + 10);
        if b.0 > b.2 { (0, 0, 10, 10) } else { b }
    }
}

/// The export of one part, as it will look.
#[derive(Clone)]
pub struct PartPreview {
    pub lcsc_id: String,
    pub title: String,
    pub part_name: String,
    pub description: String,
    pub manufacturer: String,
    /// EasyEDA package name.
    pub package: String,
    pub footprint_name: String,
    pub category: String,
    pub model_category: String,
    pub olb: PathBuf,
    /// The Capture symbol, one drawing per section (one for most parts).
    pub symbol: std::result::Result<Vec<SymbolDrawing>, String>,
    pub footprint: std::result::Result<FootprintDrawing, String>,
    /// The footprint is already in the footprint folder; the export links to it.
    pub footprint_exists: bool,
    /// The IPC-7351B calculation, or `None` when EasyEDA's lands are kept.
    pub land_pattern: Option<String>,
    /// The lands are IPC-7351B calculated (otherwise the manufacturer's, with
    /// IPC-7351B courtyard, silkscreen and assembly rules).
    pub ipc_lands: bool,
    /// Model in footprint coordinates (mm, Z up, board top at Z = 0).
    pub model: std::result::Result<Mesh, String>,
    pub model_source: ModelSource,
    pub model_file: String,
    pub model_transform: Option<StepTransform>,
    /// The 3D model is still downloading; a later preview brings it.
    pub model_pending: bool,
    pub notes: Vec<String>,
}

/// Build the preview of `lcsc_id` the way the export would build the part.
///
/// The symbol and the footprint take a second or two; EasyEDA's 3D model can take
/// many more to download. `early` gets the preview without the model as soon as
/// the rest is ready, so it can be shown while the model downloads.
pub async fn preview_part(
    context: &PreviewContext,
    lcsc_id: &str,
    early: impl FnOnce(PartPreview),
) -> Result<PartPreview> {
    let api = EasyedaApi::new();
    let lcsc_client = context.english_metadata.then(LcscClient::new);
    let catalog = LcscClient::new();
    let layout = &context.layout;
    let mut prepared = prepare_part(
        &api,
        lcsc_client.as_ref(),
        &catalog,
        layout,
        &context.library_models,
        lcsc_id,
        &Default::default(),
    )
    .await?;
    let (model_dir, model_file) = prepared.model_location(layout);
    let refdes = prepared.refdes();
    let mut notes = std::mem::take(&mut prepared.notes);

    let symbol = match &prepared.symbol {
        Ok(symbol) => {
            // The same part the export writes.
            let footprint_pins = prepared
                .ki_footprint
                .as_ref()
                .ok()
                .map(footprint_pin_numbers);
            let part = build_capture_part_for(
                symbol,
                &prepared.part_name,
                &prepared.footprint_name,
                prepared.labels,
                footprint_pins.as_deref(),
                prepared.style,
            );
            notes.extend(part.warnings.iter().map(|w| format!("symbol: {w}")));
            Ok(parse_capture_sections(&part.xml))
        }
        Err(err) => Err(err.to_string()),
    };
    let footprint = match &prepared.ki_footprint {
        Ok(ki) => {
            let allegro = build_allegro_footprint_with(ki, &prepared.footprint_name, &refdes, None);
            notes.extend(allegro.warnings.iter().map(|w| format!("footprint: {w}")));
            Ok(allegro.drawing)
        }
        Err(err) => Err(err.to_string()),
    };
    let footprint_exists = layout
        .footprint_dir
        .join(format!("{}.psm", prepared.footprint_name))
        .exists();

    let mut preview = PartPreview {
        lcsc_id: prepared.lcsc_id.clone(),
        title: prepared.title.clone(),
        part_name: prepared.part_name.clone(),
        description: prepared.component.description.clone(),
        manufacturer: prepared.component.manufacturer.clone(),
        package: prepared.component.package.clone(),
        footprint_name: prepared.footprint_name.clone(),
        category: prepared.class.category.to_string(),
        model_category: prepared.class.model_category.to_string(),
        olb: prepared.olb.clone(),
        symbol,
        footprint,
        footprint_exists,
        land_pattern: prepared.land_pattern.clone(),
        ipc_lands: prepared.ipc_lands,
        model: Err(String::new()),
        model_source: ModelSource::None,
        model_file: model_file.clone(),
        model_transform: None,
        model_pending: false,
        notes,
    };

    // The model: your 3D library's (on disk, quick) or EasyEDA's (downloaded).
    if let Some((path, transform)) = &prepared.library_model {
        preview.model_transform = Some(*transform);
        preview.model = std::fs::read(path)
            .map_err(|err| format!("{}: {err}", path.display()))
            .and_then(|data| {
                tessellate(&data).ok_or_else(|| "the STEP file has no faces seex can draw".into())
            })
            .map(|mut mesh| {
                apply_transform(&mut mesh, transform);
                mesh
            });
        preview.model_source = ModelSource::Library(path.clone());
    } else if let Some(info) = &prepared.component.model_3d {
        let file = model_dir.join(&model_file);
        let mut waiting = preview.clone();
        waiting.model = Err(String::new());
        waiting.model_pending = true;
        waiting.model_source = ModelSource::EasyEda {
            file: file.clone(),
            logo_removed: false,
        };
        early(waiting);

        let mut logo_removed = false;
        // Your 3D library first: EasyEDA's model exported earlier is read from
        // disk instead of being downloaded again.
        let local = prepared
            .local_model
            .as_ref()
            .and_then(|path| std::fs::read(path).ok());
        let from_library = local.is_some();
        let downloaded = match local {
            Some(data) => Ok(std::sync::Arc::new(data)),
            None => api.download_3d_step(&info.uuid).await,
        };
        let data = match downloaded {
            Ok(data) => {
                let plain = if context.keep_model_logo {
                    None
                } else {
                    plain_model(&data).map(|(clean, _)| clean)
                };
                logo_removed = plain.is_some();
                Ok(plain.unwrap_or_else(|| data.to_vec()))
            }
            Err(err) => Err(format!("EasyEDA 3D download failed: {err}")),
        };
        preview.model = match (&data, &prepared.easyeda_footprint) {
            (Ok(data), Ok(easyeda)) => {
                let transform = easyeda_model_on_footprint(
                    &prepared.component,
                    easyeda,
                    prepared.ipc_alignment,
                    Some(data),
                    &mut preview.notes,
                );
                preview.model_transform = Some(transform);
                tessellate(data)
                    .ok_or_else(|| "the STEP file has no faces seex can draw".to_string())
                    .map(|mut mesh| {
                        apply_transform(&mut mesh, &transform);
                        mesh
                    })
            }
            (Err(err), _) => Err(err.clone()),
            (_, Err(err)) => Err(format!("footprint: {err}")),
        };
        preview.model_source = match (&prepared.local_model, from_library) {
            (Some(path), true) => ModelSource::Library(path.clone()),
            _ => ModelSource::EasyEda { file, logo_removed },
        };
    } else {
        preview.model = Err("EasyEDA has no 3D model for this part".to_string());
    }
    Ok(preview)
}

/// Allegro's STEP mapping: rotate about X, then Y, then Z (degrees), then shift.
pub fn apply_transform(mesh: &mut Mesh, transform: &StepTransform) {
    let [rx, ry, rz] = transform.rotation.map(f64::to_radians);
    let [ox, oy, oz] = transform.offset;
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let (sz, cz) = rz.sin_cos();
    for p in &mut mesh.positions {
        let (x, y, z) = (p[0] as f64, p[1] as f64, p[2] as f64);
        let (y, z) = (y * cx - z * sx, y * sx + z * cx);
        let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
        let (x, y) = (x * cz - y * sz, x * sz + y * cz);
        *p = [(x + ox) as f32, (y + oy) as f32, (z + oz) as f32];
    }
    for n in &mut mesh.normals {
        let (x, y, z) = (n[0] as f64, n[1] as f64, n[2] as f64);
        let (y, z) = (y * cx - z * sx, y * sx + z * cx);
        let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
        let (x, y) = (x * cz - y * sz, x * sz + y * cz);
        *n = [x as f32, y as f32, z as f32];
    }
}

// ---------------------------------------------------------------------------
// Capture XML read-back

/// Points along a Capture arc (Y down, counter-clockwise on screen from start to end).
pub fn arc_points(
    arc: &((i64, i64, i64, i64), (i64, i64), (i64, i64)),
    segments: usize,
) -> Vec<(f64, f64)> {
    let ((x1, y1, x2, y2), start, end) = *arc;
    let (cx, cy) = ((x1 + x2) as f64 / 2.0, (y1 + y2) as f64 / 2.0);
    let (rx, ry) = (
        ((x2 - x1) as f64 / 2.0).abs(),
        ((y2 - y1) as f64 / 2.0).abs(),
    );
    let angle =
        |(x, y): (i64, i64)| ((y as f64 - cy) / ry.max(1e-9)).atan2((x as f64 - cx) / rx.max(1e-9));
    let (a0, a1) = (angle(start), angle(end));
    let mut sweep = -(a0 - a1).rem_euclid(std::f64::consts::TAU);
    if sweep.abs() < 1e-9 {
        sweep = -std::f64::consts::TAU;
    }
    let n = ((segments as f64 * sweep.abs() / std::f64::consts::TAU).ceil() as usize).max(2);
    (0..=n)
        .map(|i| {
            let a = a0 + sweep * i as f64 / n as f64;
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

/// Every section of a `<Package>` fragment written by [`build_capture_part_for`]:
/// one drawing per `<LibPart>` (U1A, U1B, ... of a multi-part package).
pub fn parse_capture_sections(xml: &str) -> Vec<SymbolDrawing> {
    let Some(first) = xml.find("<LibPart>") else {
        return vec![parse_capture_package(xml)];
    };
    let head = &xml[..first];
    xml[first..]
        .split("<LibPart>")
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let part = part.split("</LibPart>").next().unwrap_or(part);
            parse_capture_package(&format!("{head}<LibPart>{part}</LibPart>\n</Package>"))
        })
        .collect()
}

/// Read a `<Package>` fragment written by [`build_capture_part_for`].
pub fn parse_capture_package(xml: &str) -> SymbolDrawing {
    let mut drawing = SymbolDrawing::default();
    let mut stack: Vec<String> = Vec::new();
    let mut numbers: HashMap<usize, String> = HashMap::new();
    let mut pin_positions: Vec<usize> = Vec::new();
    let mut polygon: Option<(Vec<(i64, i64)>, bool)> = None;

    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let tag = &rest[..close];
        rest = &rest[close + 1..];
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            if name == "Polygon" {
                if let Some(done) = polygon.take() {
                    drawing.polygons.push(done);
                }
            }
            if stack.last().is_some_and(|top| top == name) {
                stack.pop();
            }
            continue;
        }
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let (name, attrs) = match tag.find(char::is_whitespace) {
            Some(i) => (&tag[..i], &tag[i..]),
            None => (tag, ""),
        };
        if !self_closing {
            if name == "Polygon" {
                polygon = Some((Vec::new(), false));
            }
            stack.push(name.to_string());
            continue;
        }
        if name != "Defn" {
            continue;
        }
        let a = attributes(attrs);
        let int = |key: &str| a.get(key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let flag = || a.get("val").is_some_and(|v| v == "1");
        let parent = stack.last().map(String::as_str).unwrap_or("");
        let grandparent = stack
            .len()
            .checked_sub(2)
            .and_then(|i| stack.get(i))
            .map(String::as_str)
            .unwrap_or("");
        match parent {
            "Package" => {
                drawing.part_name = a.get("name").cloned().unwrap_or_default();
                drawing.pcb_footprint = a.get("pcbFootprint").cloned().unwrap_or_default();
            }
            "Rect" => drawing.rects.push((
                int("x1"),
                int("y1"),
                int("x2"),
                int("y2"),
                a.get("fillStyle").is_some_and(|v| v == "0"),
            )),
            "Line" => drawing
                .lines
                .push(((int("x1"), int("y1")), (int("x2"), int("y2")))),
            "Polygon" => {
                if let Some(p) = polygon.as_mut() {
                    p.1 = a.get("fillStyle").is_some_and(|v| v == "0");
                }
            }
            "PolygonPoint" => {
                if let Some(p) = polygon.as_mut() {
                    p.0.push((int("x"), int("y")));
                }
            }
            "Arc" => drawing.arcs.push((
                (int("x1"), int("y1"), int("x2"), int("y2")),
                (int("startX"), int("startY")),
                (int("endX"), int("endY")),
            )),
            "Ellipse" => drawing.ellipses.push((
                int("x1"),
                int("y1"),
                int("x2"),
                int("y2"),
                a.get("fillStyle").is_some_and(|v| v == "0"),
            )),
            "CommentText" => drawing.texts.push((
                int("locX"),
                int("locY"),
                a.get("name").cloned().unwrap_or_default(),
            )),
            "SymbolPinScalar" => {
                drawing.pins.push(SymbolPin {
                    name: a.get("name").cloned().unwrap_or_default(),
                    number: String::new(),
                    hot: (int("hotptX"), int("hotptY")),
                    start: (int("startX"), int("startY")),
                    clock: false,
                    dot: false,
                    pin_type: int("type") as u8,
                });
                pin_positions.push(int("position") as usize);
            }
            "IsClock" if grandparent == "SymbolPinScalar" => {
                if let Some(pin) = drawing.pins.last_mut() {
                    pin.clock = flag();
                }
            }
            "IsDot" if grandparent == "SymbolPinScalar" => {
                if let Some(pin) = drawing.pins.last_mut() {
                    pin.dot = flag();
                }
            }
            "IsPinNumbersVisible" => drawing.show_pin_numbers = flag(),
            "IsPinNamesVisible" => drawing.show_pin_names = flag(),
            "SymbolDisplayProp" => {
                let which = a.get("name").cloned().unwrap_or_default();
                let at = (int("locX"), int("locY"));
                if which == "Part Reference" {
                    drawing.reference_at = at;
                } else if which == "Value" {
                    drawing.value_at = at;
                }
            }
            "SymbolBBox" => drawing.body = (int("x1"), int("y1"), int("x2"), int("y2")),
            "PartValue" => drawing.value = a.get("name").cloned().unwrap_or_default(),
            "Reference" => drawing.reference = a.get("name").cloned().unwrap_or_default(),
            "PinNumber" => {
                numbers.insert(
                    int("position") as usize,
                    a.get("number").cloned().unwrap_or_default(),
                );
            }
            _ => {}
        }
    }
    for (pin, position) in drawing.pins.iter_mut().zip(pin_positions) {
        pin.number = numbers.get(&position).cloned().unwrap_or_default();
    }
    drawing
}

fn attributes(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = text;
    while let Some(eq) = rest.find("=\"") {
        let key = rest[..eq].trim().to_string();
        let after = &rest[eq + 2..];
        let Some(end) = after.find('"') else { break };
        out.insert(key, unescape(&after[..end]));
        rest = &after[end + 1..];
    }
    out
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

// ---------------------------------------------------------------------------
// 3D scene

/// Board, copper pads and the model, ready to render, and the region worth framing
/// (pads and model, without the board margin).
pub fn board_scene(
    footprint: Option<&FootprintDrawing>,
    model: Option<&Mesh>,
    board: bool,
) -> (Mesh, ([f32; 3], [f32; 3])) {
    let mut scene = Mesh::default();
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    let mut grow = |x: f32, y: f32| {
        lo[0] = lo[0].min(x);
        lo[1] = lo[1].min(y);
        hi[0] = hi[0].max(x);
        hi[1] = hi[1].max(y);
    };
    if let Some(model) = model {
        if let Some((a, b)) = model.bounds() {
            grow(a[0], a[1]);
            grow(b[0], b[1]);
        }
    }
    let pads: Vec<Vec<(f64, f64)>> = footprint
        .map(|fp| {
            let mut outlines: Vec<Vec<(f64, f64)>> = fp
                .pads
                .iter()
                .filter(|p| !p.bottom)
                .map(pad_outline)
                .collect();
            outlines.extend(
                fp.shapes
                    .iter()
                    .filter(|(layer, _)| layer == "ETCH/TOP")
                    .map(|(_, points)| points.clone()),
            );
            outlines
        })
        .unwrap_or_default();
    for outline in &pads {
        for &(x, y) in outline {
            grow(x as f32, y as f32);
        }
    }
    // The board reaches under the silkscreen reference designator too.
    if let Some(fp) = footprint {
        for t in fp
            .texts
            .iter()
            .filter(|t| t.layer == "REF DES/SILKSCREEN_TOP")
        {
            for (a, b) in text_strokes(&t.text, t.x, t.y, t.height, t.rotation) {
                grow(a.0 as f32, a.1 as f32);
                grow(b.0 as f32, b.1 as f32);
            }
        }
    }
    if lo[0] > hi[0] {
        lo = [-1.0, -1.0];
        hi = [1.0, 1.0];
    }
    let top = model
        .and_then(Mesh::bounds)
        .map(|(_, b)| b[2])
        .unwrap_or(0.0)
        .max(0.2);
    let focus = ([lo[0], lo[1], -0.4], [hi[0], hi[1], top]);
    let margin = ((hi[0] - lo[0]).max(hi[1] - lo[1]) * 0.25).max(1.0);
    let (x0, y0, x1, y1) = (
        lo[0] - margin,
        lo[1] - margin,
        hi[0] + margin,
        hi[1] + margin,
    );
    // FR-4 slab under the board top (Z = 0).
    if board {
        add_box(&mut scene, [x0, y0, -1.6], [x1, y1, -0.001], [31, 92, 58]);
    }
    for outline in &pads {
        let points: Vec<[f32; 3]> = outline
            .iter()
            .map(|&(x, y)| [x as f32, y as f32, 0.035])
            .collect();
        add_polygon(&mut scene, &points, [214, 168, 82]);
    }
    if let Some(fp) = footprint {
        for pad in fp.pads.iter().filter(|p| p.drill.is_some()) {
            let (dx, dy) = pad.drill.unwrap_or_default();
            let r = (dx.min(dy) / 2.0) as f32;
            let ring: Vec<[f32; 3]> = (0..24)
                .map(|i| {
                    let a = i as f32 / 24.0 * std::f32::consts::TAU;
                    [pad.x as f32 + r * a.cos(), pad.y as f32 + r * a.sin(), 0.04]
                })
                .collect();
            add_polygon(&mut scene, &ring, [20, 20, 20]);
        }
    }
    // Silkscreen ink on the board, at its real line width.
    if let Some(fp) = footprint {
        const INK: [u8; 3] = [238, 238, 232];
        const Z: f32 = 0.02;
        for (layer, width, points) in &fp.lines {
            if layer != "PACKAGE GEOMETRY/SILKSCREEN_TOP" {
                continue;
            }
            let half = (*width as f32 / 2.0).max(0.01);
            for pair in points.windows(2) {
                add_stroke(&mut scene, pair[0], pair[1], half, Z, INK);
            }
            for &point in points {
                add_disc(&mut scene, point, half, Z, INK);
            }
        }
        for (layer, width, (cx, cy), r, filled) in &fp.circles {
            if layer != "PACKAGE GEOMETRY/SILKSCREEN_TOP" {
                continue;
            }
            if *filled {
                add_disc(&mut scene, (*cx, *cy), *r as f32, Z, INK);
                continue;
            }
            let half = (*width as f32 / 2.0).max(0.01);
            let ring: Vec<(f64, f64)> = (0..=48)
                .map(|i| {
                    let a = i as f64 / 48.0 * std::f64::consts::TAU;
                    (cx + r * a.cos(), cy + r * a.sin())
                })
                .collect();
            for pair in ring.windows(2) {
                add_stroke(&mut scene, pair[0], pair[1], half, Z, INK);
            }
        }
    }
    // The silkscreen reference designator, in a simple stroke font.
    if let Some(fp) = footprint {
        for t in fp
            .texts
            .iter()
            .filter(|t| t.layer == "REF DES/SILKSCREEN_TOP")
        {
            for (a, b) in text_strokes(&t.text, t.x, t.y, t.height, t.rotation) {
                let half = (crate::cadence::allegro::silk_stroke(t.height) / 2.0) as f32;
                add_stroke(&mut scene, a, b, half, 0.02, [238, 238, 232]);
                add_disc(&mut scene, a, half, 0.02, [238, 238, 232]);
                add_disc(&mut scene, b, half, 0.02, [238, 238, 232]);
            }
        }
    }
    if let Some(model) = model {
        let base = scene.positions.len() as u32;
        // Board pieces have no normals of their own; keep the model's aligned.
        scene.normals.resize(scene.positions.len(), [0.0; 3]);
        scene.normals.extend_from_slice(&model.normals);
        scene
            .normals
            .resize(scene.positions.len() + model.positions.len(), [0.0; 3]);
        scene.positions.extend_from_slice(&model.positions);
        scene
            .triangles
            .extend(model.triangles.iter().map(|t| t.map(|i| i + base)));
        scene.colors.extend_from_slice(&model.colors);
    }
    (scene, focus)
}

/// Copper outline of a pad (mm, footprint coordinates).
pub fn pad_outline(pad: &crate::cadence::allegro::DrawnPad) -> Vec<(f64, f64)> {
    let (w, h) = (pad.width / 2.0, pad.height / 2.0);
    let local: Vec<(f64, f64)> = if let Some(outline) = &pad.outline {
        outline.clone()
    } else {
        match pad.figure {
            "CIRCLE" => (0..32)
                .map(|i| {
                    let a = i as f64 / 32.0 * std::f64::consts::TAU;
                    (w * a.cos(), w * a.sin())
                })
                .collect(),
            "OBLONG" => {
                // Two half circles joined by straight sides, counter-clockwise.
                let r = w.min(h);
                let (cx, cy, a0) = if w >= h {
                    (w - r, 0.0, -std::f64::consts::FRAC_PI_2)
                } else {
                    (0.0, h - r, 0.0)
                };
                let mut points = Vec::with_capacity(34);
                for (sign, from) in [(1.0, a0), (-1.0, a0 + std::f64::consts::PI)] {
                    for i in 0..=16 {
                        let a = from + i as f64 / 16.0 * std::f64::consts::PI;
                        points.push((sign * cx + r * a.cos(), sign * cy + r * a.sin()));
                    }
                }
                points
            }
            "ROUNDED_RECTANGLE" | "CHAMFERED_RECTANGLE" => match pad.corners {
                Some(corners) => cornered_rect(w, h, &corners),
                None => vec![(-w, -h), (w, -h), (w, h), (-w, h)],
            },
            _ => vec![(-w, -h), (w, -h), (w, h), (-w, h)],
        }
    };
    let (s, c) = pad.rotation.to_radians().sin_cos();
    local
        .into_iter()
        .map(|(x, y)| (pad.x + x * c - y * s, pad.y + x * s + y * c))
        .collect()
}

/// Outline of a `2w` x `2h` rectangle whose chosen corners are rounded or cut,
/// counter-clockwise from the lower right corner.
fn cornered_rect(w: f64, h: f64, corners: &crate::cadence::allegro::Corners) -> Vec<(f64, f64)> {
    let size = corners.size.clamp(0.0, w.min(h));
    // Lower right, upper right, upper left, lower left: (corner, its index in
    // Allegro's UL UR LR LL order, the angle its arc starts at).
    let order = [
        ((w, -h), 2, -std::f64::consts::FRAC_PI_2),
        ((w, h), 1, 0.0),
        ((-w, h), 0, std::f64::consts::FRAC_PI_2),
        ((-w, -h), 3, std::f64::consts::PI),
    ];
    let mut points = Vec::new();
    for ((x, y), index, start) in order {
        if size <= 0.0 || !corners.which[index] {
            points.push((x, y));
            continue;
        }
        let (sx, sy) = (x.signum(), y.signum());
        if corners.chamfer {
            let (a, b) = if sx * sy < 0.0 {
                ((x - sx * size, y), (x, y - sy * size))
            } else {
                ((x, y - sy * size), (x - sx * size, y))
            };
            points.push(a);
            points.push(b);
        } else {
            let (cx, cy) = (x - sx * size, y - sy * size);
            for i in 0..=8 {
                let a = start + i as f64 / 8.0 * std::f64::consts::FRAC_PI_2;
                points.push((cx + size * a.cos(), cy + size * a.sin()));
            }
        }
    }
    points
}

fn add_polygon(mesh: &mut Mesh, points: &[[f32; 3]], colour: [u8; 3]) {
    if points.len() < 3 {
        return;
    }
    // Pad outlines are convex or star-shaped around their centroid.
    let n = points.len() as f32;
    let centre = points.iter().fold([0.0f32; 3], |acc, p| {
        [acc[0] + p[0] / n, acc[1] + p[1] / n, acc[2] + p[2] / n]
    });
    let base = mesh.positions.len() as u32;
    mesh.positions.push(centre);
    mesh.positions.extend_from_slice(points);
    let count = points.len() as u32;
    for i in 0..count {
        mesh.triangles
            .push([base, base + 1 + i, base + 1 + (i + 1) % count]);
        mesh.colors.push(colour);
    }
}

// Sixteen-segment stroke font: the corners, edge midpoints and centre of a
// character cell (x 0..1 across, y 0..1 up).
const TL: (f64, f64) = (0.0, 1.0);
const TM: (f64, f64) = (0.5, 1.0);
const TR: (f64, f64) = (1.0, 1.0);
const ML: (f64, f64) = (0.0, 0.5);
const MM: (f64, f64) = (0.5, 0.5);
const MR: (f64, f64) = (1.0, 0.5);
const BL: (f64, f64) = (0.0, 0.0);
const BM: (f64, f64) = (0.5, 0.0);
const BR: (f64, f64) = (1.0, 0.0);
const A1: ((f64, f64), (f64, f64)) = (TL, TM);
const A2: ((f64, f64), (f64, f64)) = (TM, TR);
const SB: ((f64, f64), (f64, f64)) = (TR, MR);
const SC: ((f64, f64), (f64, f64)) = (MR, BR);
const D2: ((f64, f64), (f64, f64)) = (BR, BM);
const D1: ((f64, f64), (f64, f64)) = (BM, BL);
const SE: ((f64, f64), (f64, f64)) = (BL, ML);
const SF: ((f64, f64), (f64, f64)) = (ML, TL);
const G1: ((f64, f64), (f64, f64)) = (ML, MM);
const G2: ((f64, f64), (f64, f64)) = (MM, MR);
const VT: ((f64, f64), (f64, f64)) = (TM, MM);
const VB: ((f64, f64), (f64, f64)) = (MM, BM);
const DTL: ((f64, f64), (f64, f64)) = (TL, MM);
const DTR: ((f64, f64), (f64, f64)) = (TR, MM);
const DBL: ((f64, f64), (f64, f64)) = (MM, BL);
const DBR: ((f64, f64), (f64, f64)) = (MM, BR);

type Seg = ((f64, f64), (f64, f64));

fn glyph(ch: char) -> &'static [Seg] {
    match ch.to_ascii_uppercase() {
        'A' => &[A1, A2, SB, SC, SE, SF, G1, G2],
        'B' => &[
            SF,
            SE,
            A1,
            D1,
            G1,
            (TM, (0.9, 0.85)),
            ((0.9, 0.85), (0.9, 0.65)),
            ((0.9, 0.65), MM),
            (MM, (1.0, 0.35)),
            ((1.0, 0.35), (1.0, 0.15)),
            ((1.0, 0.15), BM),
        ],
        'C' => &[A1, A2, SF, SE, D1, D2],
        'D' => &[
            SF,
            SE,
            A1,
            D1,
            (TM, (1.0, 0.75)),
            ((1.0, 0.75), (1.0, 0.25)),
            ((1.0, 0.25), BM),
        ],
        'E' => &[A1, A2, SF, SE, D1, D2, G1],
        'F' => &[A1, A2, SF, SE, G1],
        'G' => &[A1, A2, SF, SE, D1, D2, SC, G2],
        'H' => &[SF, SE, SB, SC, G1, G2],
        'I' => &[A1, A2, VT, VB, D1, D2],
        'J' => &[SB, SC, D1, D2, SE],
        'K' => &[SF, SE, G1, DTR, DBR],
        'L' => &[SF, SE, D1, D2],
        'M' => &[SF, SE, SB, SC, DTL, DTR],
        'N' => &[SF, SE, SB, SC, DTL, DBR],
        'O' => &[A1, A2, SB, SC, D1, D2, SE, SF],
        'P' => &[A1, A2, SB, SF, SE, G1, G2],
        'Q' => &[A1, A2, SB, SC, D1, D2, SE, SF, DBR],
        'R' => &[A1, A2, SB, SF, SE, G1, G2, DBR],
        'S' => &[A1, A2, SF, G1, G2, SC, D1, D2],
        'T' => &[A1, A2, VT, VB],
        'U' => &[SF, SE, D1, D2, SC, SB],
        'V' => &[SF, SE, DBL, DTR],
        'W' => &[SF, SE, SC, SB, DBL, DBR],
        'X' => &[DTL, DTR, DBL, DBR],
        'Y' => &[DTL, DTR, VB],
        'Z' => &[A1, A2, DTR, DBL, D1, D2],
        '0' => &[A1, A2, SB, SC, D1, D2, SE, SF, DTR, DBL],
        '1' => &[SB, SC],
        '2' => &[A1, A2, SB, G1, G2, SE, D1, D2],
        '3' => &[A1, A2, SB, SC, D1, D2, G2],
        '4' => &[SF, G1, G2, SB, SC],
        '5' => &[A1, A2, SF, G1, G2, SC, D1, D2],
        '6' => &[A1, A2, SF, SE, D1, D2, SC, G1, G2],
        '7' => &[A1, A2, SB, SC],
        '8' => &[A1, A2, SB, SC, D1, D2, SE, SF, G1, G2],
        '9' => &[A1, A2, SB, SC, D1, D2, SF, G1, G2],
        '*' => &[DTL, DTR, DBL, DBR, VT, VB, G1, G2],
        '?' => &[A1, A2, SB, G2, VB],
        '-' => &[G1, G2],
        '_' => &[D1, D2],
        _ => &[],
    }
}

/// Strokes of `text` (mm), `height` tall with its baseline centre at (x, y),
/// turned `rotation` degrees counter-clockwise.
pub fn text_strokes(
    text: &str,
    x: f64,
    y: f64,
    height: f64,
    rotation: f64,
) -> Vec<((f64, f64), (f64, f64))> {
    let width = height * 0.6;
    let advance = height * 0.85;
    let count = text.chars().count() as f64;
    let total = advance * count - (advance - width);
    let (sin, cos) = rotation.to_radians().sin_cos();
    let place = |px: f64, py: f64| (x + px * cos - py * sin, y + px * sin + py * cos);
    let mut out = Vec::new();
    for (i, ch) in text.chars().enumerate() {
        let left = -total / 2.0 + advance * i as f64;
        for &(a, b) in glyph(ch) {
            out.push((
                place(left + a.0 * width, a.1 * height),
                place(left + b.0 * width, b.1 * height),
            ));
        }
    }
    out
}

/// A flat stroke from `a` to `b`, `half` its width either side, at height `z`.
fn add_stroke(mesh: &mut Mesh, a: (f64, f64), b: (f64, f64), half: f32, z: f32, colour: [u8; 3]) {
    let (ax, ay, bx, by) = (a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32);
    let length = (bx - ax).hypot(by - ay);
    if length < 1e-6 {
        return;
    }
    let (nx, ny) = (-(by - ay) / length * half, (bx - ax) / length * half);
    add_polygon(
        mesh,
        &[
            [ax - nx, ay - ny, z],
            [bx - nx, by - ny, z],
            [bx + nx, by + ny, z],
            [ax + nx, ay + ny, z],
        ],
        colour,
    );
}

/// A flat disc (round line end or filled dot).
fn add_disc(mesh: &mut Mesh, centre: (f64, f64), radius: f32, z: f32, colour: [u8; 3]) {
    let (cx, cy) = (centre.0 as f32, centre.1 as f32);
    let points: Vec<[f32; 3]> = (0..12)
        .map(|i| {
            let a = i as f32 / 12.0 * std::f32::consts::TAU;
            [cx + radius * a.cos(), cy + radius * a.sin(), z]
        })
        .collect();
    add_polygon(mesh, &points, colour);
}

fn add_box(mesh: &mut Mesh, lo: [f32; 3], hi: [f32; 3], colour: [u8; 3]) {
    let base = mesh.positions.len() as u32;
    for i in 0..8 {
        mesh.positions.push([
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]);
    }
    const FACES: [[u32; 4]; 6] = [
        [0, 1, 3, 2],
        [4, 6, 7, 5],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 5, 7, 3],
    ];
    for f in FACES {
        mesh.triangles.push([base + f[0], base + f[1], base + f[2]]);
        mesh.triangles.push([base + f[0], base + f[2], base + f[3]]);
        mesh.colors.push(colour);
        mesh.colors.push(colour);
    }
}

/// Orbit camera around the scene centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Rotation about the board normal (radians).
    pub yaw: f32,
    /// Elevation above the board (radians, 0 = edge-on, π/2 = top view).
    pub pitch: f32,
    /// 1 = whole scene fits the view.
    pub zoom: f32,
    /// Pan in view units (fractions of the view size).
    pub pan: [f32; 2],
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: -0.6,
            pitch: 0.75,
            zoom: 1.0,
            pan: [0.0, 0.0],
        }
    }
}

/// Software z-buffer render of `scene` (RGBA, row-major), supersampled `ss` times
/// per axis. `focus` limits the framing to a region (the model), if given.
pub fn render(
    scene: &Mesh,
    focus: Option<([f32; 3], [f32; 3])>,
    camera: &Camera,
    width: usize,
    height: usize,
    ss: usize,
    background: [u8; 3],
) -> Vec<u8> {
    let ss = ss.max(1);
    let (w, h) = (width.max(1) * ss, height.max(1) * ss);
    let mut colour = vec![background; w * h];
    let mut depth = vec![f32::NEG_INFINITY; w * h];
    let Some((lo, hi)) = focus.or_else(|| scene.bounds()) else {
        return downsample(&colour, width, height, ss);
    };
    let centre = [
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    ];
    let size = ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2))
        .sqrt()
        .max(1e-3);
    let scale = w.min(h) as f32 * 0.85 / size * camera.zoom.max(0.01);
    let (sy, cy) = camera.yaw.sin_cos();
    let (sp, cp) = camera.pitch.sin_cos();
    let turn = |(x, y, z): (f32, f32, f32)| -> [f32; 3] {
        let (x, y) = (cy * x - sy * y, sy * x + cy * y);
        // Screen up mixes board Y and Z; depth grows toward the viewer.
        [x, y * sp + z * cp, -y * cp + z * sp]
    };
    let view = |p: [f32; 3]| turn((p[0] - centre[0], p[1] - centre[1], p[2] - centre[2]));
    let light = normalise([0.35, 0.45, 0.82]);
    let (ox, oy) = (
        w as f32 / 2.0 + camera.pan[0] * w as f32,
        h as f32 / 2.0 + camera.pan[1] * h as f32,
    );
    let screen: Vec<[f32; 3]> = scene
        .positions
        .iter()
        .map(|&p| {
            let v = view(p);
            [ox + v[0] * scale, oy - v[1] * scale, v[2]]
        })
        .collect();
    // Smooth shading: every vertex gets the area-weighted normal of the
    // triangles around it. Faces are meshed with vertices of their own, so this
    // smooths across a curved face and leaves the edges between faces sharp.
    // Flat shading made finely meshed cylinders look grainy (C496552).
    let mut normals = vec![[0.0f32; 3]; scene.positions.len()];
    for tri in &scene.triangles {
        let [a, b, c] = tri.map(|i| scene.positions[i as usize]);
        let n = cross(sub(b, a), sub(c, a));
        for &i in tri {
            let acc = &mut normals[i as usize];
            // Triangles of one face share a winding, but keep the sum from
            // cancelling if a mesher flipped one.
            let sign = if dot(*acc, n) < 0.0 { -1.0 } else { 1.0 };
            for k in 0..3 {
                acc[k] += sign * n[k];
            }
        }
    }
    let shade_of = |n: [f32; 3]| {
        let len = dot(n, n).sqrt();
        if len == 0.0 {
            return None;
        }
        let n = turn((n[0] / len, n[1] / len, n[2] / len));
        Some(0.38 + 0.62 * dot(n, light).abs())
    };
    // Normals the mesher took from the surface itself beat averaged ones, unless
    // they disagree with the triangles around the vertex: at a degenerate point
    // of a surface (the pole of an LED dome, a collapsed edge of a trimmed
    // B-spline) the parameter derivatives give no usable normal.
    for (i, n) in scene.normals.iter().enumerate() {
        if i >= normals.len() || dot(*n, *n) == 0.0 {
            continue;
        }
        let g = normals[i];
        let (ln, lg) = (dot(*n, *n).sqrt(), dot(g, g).sqrt());
        if lg == 0.0 || dot(*n, g).abs() >= 0.5 * ln * lg {
            normals[i] = *n;
        }
    }
    let vertex_shade: Vec<Option<f32>> = normals.iter().map(|&n| shade_of(n)).collect();
    for (t, tri) in scene.triangles.iter().enumerate() {
        let [a, b, c] = tri.map(|i| scene.positions[i as usize]);
        let Some(flat) = shade_of(cross(sub(b, a), sub(c, a))) else {
            continue;
        };
        let shades = tri.map(|i| vertex_shade[i as usize].unwrap_or(flat));
        let base = scene.colors.get(t).copied().unwrap_or([180, 180, 180]);
        let [p0, p1, p2] = tri.map(|i| screen[i as usize]);
        let area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p2[0] - p0[0]) * (p1[1] - p0[1]);
        if area.abs() < 1e-9 {
            continue;
        }
        let min_x = p0[0].min(p1[0]).min(p2[0]).floor().max(0.0) as isize;
        let max_x = p0[0].max(p1[0]).max(p2[0]).ceil().min(w as f32 - 1.0) as isize;
        let min_y = p0[1].min(p1[1]).min(p2[1]).floor().max(0.0) as isize;
        let max_y = p0[1].max(p1[1]).max(p2[1]).ceil().min(h as f32 - 1.0) as isize;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let w0 = ((p1[0] - px) * (p2[1] - py) - (p2[0] - px) * (p1[1] - py)) / area;
                let w1 = ((p2[0] - px) * (p0[1] - py) - (p0[0] - px) * (p2[1] - py)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * p0[2] + w1 * p1[2] + w2 * p2[2];
                let i = y as usize * w + x as usize;
                if z > depth[i] {
                    depth[i] = z;
                    let shade = w0 * shades[0] + w1 * shades[1] + w2 * shades[2];
                    colour[i] = base.map(|v| (v as f32 * shade).min(255.0) as u8);
                }
            }
        }
    }
    downsample(&colour, width, height, ss)
}

fn downsample(colour: &[[u8; 3]], width: usize, height: usize, ss: usize) -> Vec<u8> {
    let w = width * ss;
    let mut out = Vec::with_capacity(width * height * 4);
    let n = (ss * ss) as u32;
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 3];
            for dy in 0..ss {
                for dx in 0..ss {
                    let c = colour[(y * ss + dy) * w + x * ss + dx];
                    for k in 0..3 {
                        sum[k] += c[k] as u32;
                    }
                }
            }
            out.extend_from_slice(&[
                (sum[0] / n) as u8,
                (sum[1] / n) as u8,
                (sum[2] / n) as u8,
                255,
            ]);
        }
    }
    out
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalise(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_a_capture_package() {
        let xml = r#"  <Package>
    <Defn alphabeticNumbering="1" isHomogeneous="1" name="R_A&amp;B" pcbFootprint="r0402" pcbLib="" refdesPrefix="R" timestamp="0" timezone="0"/>
    <LibPart>
      <NormalView>
        <SymbolDisplayProp>
          <Defn locX="0" locY="-20" name="Part Reference" rotation="0" textJustification="0"/>
          <PropFont>
            <Defn charset="0" height="-9"/>
          </PropFont>
        </SymbolDisplayProp>
        <SymbolBBox>
          <Defn x1="0" x2="30" y1="-5" y2="5"/>
        </SymbolBBox>
        <IsPinNumbersVisible>
          <Defn val="0"/>
        </IsPinNumbersVisible>
        <IsPinNamesVisible>
          <Defn val="1"/>
        </IsPinNamesVisible>
        <PartValue>
          <Defn name="10k"/>
        </PartValue>
        <Reference>
          <Defn name="R"/>
        </Reference>
        <Rect>
          <Defn fillStyle="1" x1="0" x2="30" y1="-5" y2="5"/>
        </Rect>
        <Polygon>
          <Defn fillStyle="0"/>
          <PolygonPoint>
            <Defn x="0" y="0"/>
          </PolygonPoint>
          <PolygonPoint>
            <Defn x="5" y="0"/>
          </PolygonPoint>
          <PolygonPoint>
            <Defn x="5" y="5"/>
          </PolygonPoint>
        </Polygon>
        <SymbolPinScalar>
          <Defn hotptX="-10" hotptY="0" name="A" position="0" startX="0" startY="0" type="7"/>
          <IsClock>
            <Defn val="1"/>
          </IsClock>
          <IsDot>
            <Defn val="0"/>
          </IsDot>
        </SymbolPinScalar>
        <SymbolPinScalar>
          <Defn hotptX="40" hotptY="0" name="B" position="1" startX="30" startY="0" type="7"/>
          <IsDot>
            <Defn val="1"/>
          </IsDot>
        </SymbolPinScalar>
      </NormalView>
      <PhysicalPart>
        <Defn/>
        <PinNumber>
          <Defn number="1" position="0"/>
        </PinNumber>
        <PinNumber>
          <Defn number="2" position="1"/>
        </PinNumber>
      </PhysicalPart>
    </LibPart>
  </Package>"#;
        let d = parse_capture_package(xml);
        assert_eq!(d.part_name, "R_A&B");
        assert_eq!(d.pcb_footprint, "r0402");
        assert_eq!(d.rects, vec![(0, -5, 30, 5, false)]);
        assert_eq!(d.polygons, vec![(vec![(0, 0), (5, 0), (5, 5)], true)]);
        assert_eq!(d.pins.len(), 2);
        assert_eq!(d.pins[0].number, "1");
        assert!(d.pins[0].clock && !d.pins[0].dot);
        assert_eq!(d.pins[1].number, "2");
        assert!(d.pins[1].dot);
        assert!(!d.show_pin_numbers && d.show_pin_names);
        assert_eq!(d.value, "10k");
        assert_eq!(d.reference_at, (0, -20));
        assert_eq!(d.body, (0, -5, 30, 5));
    }

    #[test]
    fn rotation_then_offset() {
        let mut mesh = Mesh {
            positions: vec![[1.0, 0.0, 0.0]],
            triangles: vec![],
            colors: vec![],
            normals: vec![],
        };
        apply_transform(
            &mut mesh,
            &StepTransform {
                rotation: [0.0, 0.0, 90.0],
                offset: [1.0, 2.0, 3.0],
            },
        );
        let p = mesh.positions[0];
        assert!(
            (p[0] - 1.0).abs() < 1e-5 && (p[1] - 3.0).abs() < 1e-5 && (p[2] - 3.0).abs() < 1e-5
        );
    }

    #[test]
    fn renders_a_box_in_its_colour() {
        let mut scene = Mesh::default();
        add_box(&mut scene, [-1.0, -1.0, -1.0], [1.0, 1.0, 1.0], [200, 0, 0]);
        let image = render(&scene, None, &Camera::default(), 40, 40, 1, [0, 0, 0]);
        let centre = &image[(20 * 40 + 20) * 4..(20 * 40 + 20) * 4 + 4];
        assert!(
            centre[0] > 60 && centre[1] == 0 && centre[2] == 0,
            "{centre:?}"
        );
        assert_eq!(&image[0..4], &[0, 0, 0, 255]);
    }
}
