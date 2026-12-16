//! Reading and editing the library files the viewer opens.
//!
//! The viewer opens one library file at a time — a `.kicad_sym` schematic
//! library, a `.kicad_mod` footprint (whose library is the `.pretty` directory
//! around it), or a binary Altium/Cadence file it can only list. The KiCad
//! files are text, so their devices and footprints are parsed here, shown, and
//! edited: `save_symbol_properties` writes a symbol's edited property set back
//! into its library file, keeping the nodes it can keep and appending the ones
//! it cannot.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};
use crate::kicad::sexpr::{self, Node};
use crate::kicad::{
    FootprintKiArc, FootprintKiCircle, KiCircle, KiLine, KiPad, KiPin, KiPolyline, KiRectangle,
    KiText, PadShape, PadType, PinStyle, PinType, SymbolKiArc, SymbolKiText,
};

/// A symbol read out of a `.kicad_sym` file.
#[derive(Debug, Clone)]
pub struct SymbolEntry {
    /// The library file the symbol was read from.
    pub library: PathBuf,
    pub name: String,
    /// Every `(property ...)` the symbol carries, in file order.
    pub properties: Vec<(String, String)>,
    pub pins: Vec<KiPin>,
    pub rectangles: Vec<KiRectangle>,
    pub circles: Vec<KiCircle>,
    pub arcs: Vec<SymbolKiArc>,
    pub polylines: Vec<KiPolyline>,
    pub texts: Vec<SymbolKiText>,
}

impl SymbolEntry {
    /// The value of one property, matched without regard to case.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A footprint read out of a `.kicad_mod` file.
#[derive(Debug, Clone)]
pub struct FootprintEntry {
    /// The `.kicad_mod` file the footprint was read from.
    pub path: PathBuf,
    pub name: String,
    pub pads: Vec<KiPad>,
    pub lines: Vec<KiLine>,
    pub circles: Vec<FootprintKiCircle>,
    pub arcs: Vec<FootprintKiArc>,
    pub texts: Vec<KiText>,
    /// The raw path in the footprint's `(model ...)` block, when it has one.
    pub model_path: Option<String>,
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// Reads every `.kicad_mod` of one footprint library directory, sorted by name.
/// A file that is not a footprint document is skipped, so one odd file never
/// stops the listing.
pub fn footprints_in_directory(dir: &Path) -> Result<Vec<FootprintEntry>> {
    let mut footprints = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|error| AppError::Other(format!("could not read {}: {error}", dir.display())))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if extension_of(&path) != "kicad_mod" {
            continue;
        }
        if let Some(footprint) = parse_footprint(&path)? {
            footprints.push(footprint);
        }
    }
    footprints.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    Ok(footprints)
}

// ---------------------------------------------------------------------------
// KiCad parsing
// ---------------------------------------------------------------------------

fn find<'a>(node: &'a Node, head: &str) -> Option<&'a Node> {
    node.children
        .iter()
        .find(|child| child.head() == Some(head))
}

fn num(node: &Node, head: &str, index: usize) -> Option<f64> {
    find(node, head)
        .and_then(|child| child.value(index))
        .and_then(|value| value.parse().ok())
}

/// Reads every `(symbol ...)` of one `.kicad_sym` file. A file that is not a
/// KiCad s-expression document (the old v5 text format) yields nothing.
pub fn parse_symbol_library(path: &Path) -> Result<Vec<SymbolEntry>> {
    let content = fs::read_to_string(path)?;
    let root = match sexpr::parse(&content) {
        Ok(root) => root,
        Err(_) => return Ok(Vec::new()),
    };
    if root.head() != Some("kicad_symbol_lib") {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for child in &root.children {
        if child.head() != Some("symbol") {
            continue;
        }
        let Some(name) = child.value(1) else {
            continue;
        };
        let mut properties = Vec::new();
        let mut geometry = SymbolGeometry::default();
        collect_symbol_graphic(child, &mut properties, &mut geometry);
        entries.push(SymbolEntry {
            library: path.to_path_buf(),
            name: name.to_string(),
            properties,
            pins: geometry.pins,
            rectangles: geometry.rectangles,
            circles: geometry.circles,
            arcs: geometry.arcs,
            polylines: geometry.polylines,
            texts: geometry.texts,
        });
    }
    Ok(entries)
}

#[derive(Default)]
struct SymbolGeometry {
    pins: Vec<KiPin>,
    rectangles: Vec<KiRectangle>,
    circles: Vec<KiCircle>,
    arcs: Vec<SymbolKiArc>,
    polylines: Vec<KiPolyline>,
    texts: Vec<SymbolKiText>,
}

/// Gathers the properties and the drawing of one symbol: the properties sit on
/// the symbol itself, the drawing on it and on its unit symbols.
fn collect_symbol_graphic(
    node: &Node,
    properties: &mut Vec<(String, String)>,
    geometry: &mut SymbolGeometry,
) {
    for child in &node.children {
        match child.head() {
            Some("property") => {
                if let (Some(name), Some(value)) = (child.value(1), child.value(2)) {
                    properties.push((name.to_string(), value.to_string()));
                }
            }
            Some("symbol") => collect_symbol_graphic(child, properties, geometry),
            Some("pin") => {
                if let Some(pin) = parse_pin(child) {
                    geometry.pins.push(pin);
                }
            }
            Some("rectangle") => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                    num(child, "start", 1),
                    num(child, "start", 2),
                    num(child, "end", 1),
                    num(child, "end", 2),
                ) {
                    geometry.rectangles.push(KiRectangle {
                        x1,
                        y1,
                        x2,
                        y2,
                        stroke_width: stroke_width(child),
                        fill: fill_of(child),
                    });
                }
            }
            Some("circle") => {
                if let (Some(cx), Some(cy), Some(radius)) = (
                    num(child, "center", 1),
                    num(child, "center", 2),
                    num(child, "radius", 1),
                ) {
                    geometry.circles.push(KiCircle {
                        cx,
                        cy,
                        radius,
                        stroke_width: stroke_width(child),
                        fill: fill_of(child),
                    });
                }
            }
            Some("arc") => {
                if let (Some(sx), Some(sy), Some(mx), Some(my), Some(ex), Some(ey)) = (
                    num(child, "start", 1),
                    num(child, "start", 2),
                    num(child, "mid", 1),
                    num(child, "mid", 2),
                    num(child, "end", 1),
                    num(child, "end", 2),
                ) {
                    geometry.arcs.push(SymbolKiArc {
                        start_x: sx,
                        start_y: sy,
                        mid_x: mx,
                        mid_y: my,
                        end_x: ex,
                        end_y: ey,
                        stroke_width: stroke_width(child),
                    });
                }
            }
            Some("polyline") => {
                let points = parse_points(child);
                if points.len() >= 2 {
                    geometry.polylines.push(KiPolyline {
                        points,
                        stroke_width: stroke_width(child),
                        fill: fill_of(child),
                    });
                }
            }
            Some("text") => {
                if let Some(text) = child.value(1) {
                    geometry.texts.push(SymbolKiText {
                        text: text.to_string(),
                        x: num(child, "at", 1).unwrap_or(0.0),
                        y: num(child, "at", 2).unwrap_or(0.0),
                        rotation: num(child, "at", 3).unwrap_or(0.0) as i32 as f64,
                        font_size: font_size_of(child).unwrap_or(1.27),
                    });
                }
            }
            _ => {}
        }
    }
}

fn parse_pin(node: &Node) -> Option<KiPin> {
    let x = num(node, "at", 1)?;
    let y = num(node, "at", 2)?;
    let rotation = num(node, "at", 3).unwrap_or(0.0) as i32;
    let length = num(node, "length", 1).unwrap_or(0.0);
    let pin_type = match node.value(1).unwrap_or("passive") {
        "input" => PinType::Input,
        "output" => PinType::Output,
        "bidirectional" => PinType::Bidirectional,
        "tri_state" => PinType::TriState,
        "unspecified" => PinType::Unspecified,
        "power_in" => PinType::PowerIn,
        "power_out" => PinType::PowerOut,
        "open_collector" => PinType::OpenCollector,
        "open_emitter" => PinType::OpenEmitter,
        "no_connect" => PinType::NoConnect,
        _ => PinType::Passive,
    };
    let style = match node.value(2).unwrap_or("line") {
        "inverted" => PinStyle::Inverted,
        "clock" => PinStyle::Clock,
        "inverted_clock" => PinStyle::InvertedClock,
        "input_low" => PinStyle::InputLow,
        "clock_low" => PinStyle::ClockLow,
        "output_low" => PinStyle::OutputLow,
        "edge_clock_high" => PinStyle::EdgeClockHigh,
        "non_logic" => PinStyle::NonLogic,
        _ => PinStyle::Line,
    };
    let name = find(node, "name")
        .and_then(|name| name.value(1))
        .unwrap_or_default()
        .to_string();
    let number = find(node, "number")
        .and_then(|number| number.value(1))
        .unwrap_or_default()
        .to_string();
    Some(KiPin {
        number,
        name,
        pin_type,
        style,
        pos_x: x,
        pos_y: y,
        rotation,
        length,
    })
}

fn parse_points(node: &Node) -> Vec<(f64, f64)> {
    let Some(pts) = find(node, "pts") else {
        return Vec::new();
    };
    pts.children
        .iter()
        .filter(|child| child.head() == Some("xy"))
        .filter_map(|child| Some((child.value(1)?.parse().ok()?, child.value(2)?.parse().ok()?)))
        .collect()
}

/// The width of a `(stroke (width w) (type t))` node.
fn stroke_width(node: &Node) -> f64 {
    find(node, "stroke")
        .and_then(|stroke| find(stroke, "width"))
        .and_then(|width| width.value(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.25)
}

/// Whether a symbol `(fill (type background))` node asks for a filled body.
fn fill_of(node: &Node) -> bool {
    find(node, "fill")
        .and_then(|fill| find(fill, "type"))
        .and_then(|type_node| type_node.value(1))
        .is_some_and(|value| value.eq_ignore_ascii_case("background"))
}

fn font_size_of(node: &Node) -> Option<f64> {
    let effects = find(node, "effects")?;
    let font = find(effects, "font")?;
    let size = find(font, "size")?;
    size.value(1)?.parse().ok()
}

/// The thickness of an `(effects (font (size s s) (thickness t)))` node.
fn thickness_of(node: &Node) -> Option<f64> {
    let effects = find(node, "effects")?;
    let font = find(effects, "font")?;
    let thickness = find(font, "thickness")?;
    thickness.value(1)?.parse().ok()
}

/// Reads one `.kicad_mod` file. A file that is not a footprint document yields
/// `None` rather than an error, so one odd file never stops a listing.
pub fn parse_footprint(path: &Path) -> Result<Option<FootprintEntry>> {
    let content = fs::read_to_string(path)?;
    let root = match sexpr::parse(&content) {
        Ok(root) => root,
        Err(_) => return Ok(None),
    };
    if root.head() != Some("footprint") {
        return Ok(None);
    }
    let name = root.value(1).map(str::to_string).unwrap_or_else(|| {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    });

    let mut entry = FootprintEntry {
        path: path.to_path_buf(),
        name: name.clone(),
        pads: Vec::new(),
        lines: Vec::new(),
        circles: Vec::new(),
        arcs: Vec::new(),
        texts: Vec::new(),
        model_path: None,
    };

    for child in &root.children {
        match child.head() {
            Some("pad") => {
                if let Some(pad) = parse_pad(child) {
                    entry.pads.push(pad);
                }
            }
            Some("fp_line") => {
                if let (Some(sx), Some(sy), Some(ex), Some(ey)) = (
                    num(child, "start", 1),
                    num(child, "start", 2),
                    num(child, "end", 1),
                    num(child, "end", 2),
                ) {
                    entry.lines.push(KiLine {
                        start_x: sx,
                        start_y: sy,
                        end_x: ex,
                        end_y: ey,
                        width: stroke_width(child),
                        layer: layer_of(child),
                    });
                }
            }
            Some("fp_circle") => {
                if let (Some(cx), Some(cy), Some(ex), Some(ey)) = (
                    num(child, "center", 1),
                    num(child, "center", 2),
                    num(child, "end", 1),
                    num(child, "end", 2),
                ) {
                    entry.circles.push(FootprintKiCircle {
                        center_x: cx,
                        center_y: cy,
                        end_x: ex,
                        end_y: ey,
                        width: stroke_width(child),
                        layer: layer_of(child),
                        fill: find(child, "fill")
                            .and_then(|fill| fill.value(1))
                            .is_some_and(|value| value.eq_ignore_ascii_case("solid")),
                    });
                }
            }
            Some("fp_arc") => {
                if let (Some(sx), Some(sy), Some(mx), Some(my), Some(ex), Some(ey)) = (
                    num(child, "start", 1),
                    num(child, "start", 2),
                    num(child, "mid", 1),
                    num(child, "mid", 2),
                    num(child, "end", 1),
                    num(child, "end", 2),
                ) {
                    entry.arcs.push(FootprintKiArc {
                        start_x: sx,
                        start_y: sy,
                        mid_x: mx,
                        mid_y: my,
                        end_x: ex,
                        end_y: ey,
                        width: stroke_width(child),
                        layer: layer_of(child),
                    });
                }
            }
            Some("fp_text") => {
                if let Some(text) = child.value(2) {
                    entry.texts.push(KiText {
                        text: text.to_string(),
                        pos_x: num(child, "at", 1).unwrap_or(0.0),
                        pos_y: num(child, "at", 2).unwrap_or(0.0),
                        rotation: num(child, "at", 3).unwrap_or(0.0),
                        layer: layer_of(child),
                        size: font_size_of(child).unwrap_or(1.0),
                        thickness: thickness_of(child).unwrap_or(0.15),
                    });
                }
            }
            Some("model") => entry.model_path = child.value(1).map(str::to_string),
            _ => {}
        }
    }

    Ok(Some(entry))
}

fn layer_of(node: &Node) -> String {
    find(node, "layer")
        .and_then(|layer| layer.value(1))
        .unwrap_or("F.Cu")
        .to_string()
}

fn parse_pad(node: &Node) -> Option<KiPad> {
    let number = node.value(1)?.to_string();
    let pad_type = match node.value(2).unwrap_or("smd") {
        "smd" => PadType::Smd,
        "thru_hole" => PadType::ThroughHole,
        "np_thru_hole" => PadType::NpThroughHole,
        "connect" => PadType::Connect,
        _ => PadType::Smd,
    };
    let shape = match node.value(3).unwrap_or("rect") {
        "circle" => PadShape::Circle,
        "rect" => PadShape::Rect,
        "oval" => PadShape::Oval,
        "trapezoid" => PadShape::Trapezoid,
        "roundrect" => PadShape::RoundRect,
        "custom" => PadShape::Custom,
        _ => PadShape::Rect,
    };
    let pos_x = num(node, "at", 1)?;
    let pos_y = num(node, "at", 2)?;
    let rotation = num(node, "at", 3).unwrap_or(0.0);
    let size_x = num(node, "size", 1).unwrap_or(0.0);
    let size_y = num(node, "size", 2).unwrap_or(0.0);

    let drill = find(node, "drill").map(|drill| {
        let oval = drill
            .value(1)
            .is_some_and(|value| value.eq_ignore_ascii_case("oval"));
        let (diameter, width) = if oval {
            (
                drill
                    .value(2)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0.0),
                drill.value(3).and_then(|value| value.parse().ok()),
            )
        } else {
            (
                drill
                    .value(1)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0.0),
                None,
            )
        };
        crate::kicad::Drill {
            diameter,
            width,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    });

    Some(KiPad {
        number,
        pad_type,
        shape,
        pos_x,
        pos_y,
        size_x,
        size_y,
        rotation,
        layers: vec!["F.Cu".to_string()],
        drill,
        polygon: None,
    })
}

// ---------------------------------------------------------------------------
// Editing
// ---------------------------------------------------------------------------

/// Writes one symbol's edited property set back into its library file.
///
/// A property whose name already exists keeps its node — id, position and
/// effects stay as the file had them, only the value is replaced. Properties
/// with a new name are appended before the symbol's closing parenthesis with
/// the next free id, hidden, stacked below the existing ones. Properties that
/// disappeared from the set are removed, whitespace and all.
pub fn save_symbol_properties(
    library: &Path,
    symbol_name: &str,
    properties: &[(String, String)],
) -> Result<()> {
    let content = fs::read_to_string(library)?;
    let root = sexpr::parse(&content)?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err(AppError::Other(format!(
            "{} is not a KiCad symbol library",
            library.display()
        )));
    }
    let symbol = root
        .children
        .iter()
        .find(|child| child.head() == Some("symbol") && child.value(1) == Some(symbol_name))
        .ok_or_else(|| {
            AppError::Other(format!(
                "symbol {symbol_name} is not in {}",
                library.display()
            ))
        })?;

    // The property nodes the symbol carries: name, the node, and the span of
    // its value atom (the quoted string at child index 2).
    struct ExistingProperty {
        name: String,
        value_span: Range<usize>,
        node_span: Range<usize>,
    }
    let mut existing: Vec<ExistingProperty> = Vec::new();
    let mut next_id = 0usize;
    for child in &symbol.children {
        if child.head() != Some("property") {
            continue;
        }
        let Some(value_node) = child.children.get(2) else {
            continue;
        };
        let id = find(child, "id")
            .and_then(|id| id.value(1))
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        next_id = next_id.max(id.saturating_add(1));
        existing.push(ExistingProperty {
            name: child.value(1).unwrap_or_default().to_string(),
            value_span: value_node.span.clone(),
            node_span: child.span.clone(),
        });
    }

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut kept = vec![false; existing.len()];
    let mut appended = String::new();
    let mut appended_count = 0usize;

    for (name, value) in properties {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let value = value.trim();
        match existing
            .iter()
            .enumerate()
            .find(|(index, property)| !kept[*index] && property.name.eq_ignore_ascii_case(name))
        {
            Some((index, property)) => {
                kept[index] = true;
                // Replace only the value: the node keeps its id, position and
                // effects, so the symbol's layout is untouched.
                edits.push((property.value_span.clone(), sexpr::quote(value)));
            }
            None => {
                let y = -12.7 - 2.54 * appended_count as f64;
                appended.push_str(&format!(
                    "    (property\n      \"{}\"\n      \"{}\"\n      (id {})\n      (at 0 {:.2} 0)\n      (effects (font (size 1.27 1.27) ) hide)\n    )\n",
                    escape(name),
                    escape(value),
                    next_id,
                    y
                ));
                next_id += 1;
                appended_count += 1;
            }
        }
    }

    // Removed properties go, with the whitespace and newline in front of them.
    for (index, property) in existing.iter().enumerate() {
        if kept[index] {
            continue;
        }
        let mut start = property.node_span.start;
        while start > 0 && matches!(content.as_bytes()[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        if start > 0 && content.as_bytes()[start - 1] == b'\n' {
            start -= 1;
        }
        edits.push((start..property.node_span.end, String::new()));
    }

    // Appended properties go before the symbol's closing parenthesis.
    if !appended.is_empty() {
        let mut insert_at = symbol.span.end - 1; // the ')' that closes the symbol
        while insert_at > symbol.span.start
            && matches!(content.as_bytes()[insert_at - 1], b' ' | b'\t' | b'\n')
        {
            insert_at -= 1;
        }
        edits.push((
            insert_at..symbol.span.end - 1,
            format!("\n{}\n  ", appended.trim_end()),
        ));
    }

    let updated = sexpr::replace(&content, edits);
    fs::write(library, updated)
        .map_err(|error| AppError::Other(format!("could not write {}: {error}", library.display())))
}

/// Escapes a property name or value for the quoted strings the file uses.
fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Removes one symbol from a `.kicad_sym` library, leaving the rest of the
/// library byte-for-byte as it was.
pub fn delete_symbol(library: &Path, name: &str) -> Result<()> {
    let content = fs::read_to_string(library)?;
    let root = sexpr::parse(&content)?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err(AppError::Other(format!(
            "{} is not a KiCad symbol library",
            library.display()
        )));
    }

    let target = root
        .children
        .iter()
        .find(|child| child.head() == Some("symbol") && child.value(1) == Some(name));
    let Some(target) = target else {
        return Err(AppError::Other(format!(
            "symbol {name} is not in {}",
            library.display()
        )));
    };

    // Cut the symbol's span plus the whitespace and newline in front of it, so
    // the library does not keep a blank line where the symbol used to be.
    let mut start = target.span.start;
    while start > 0 && matches!(content.as_bytes()[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    if start > 0 && content.as_bytes()[start - 1] == b'\n' {
        start -= 1;
    }
    let mut updated = String::with_capacity(content.len());
    updated.push_str(&content[..start]);
    updated.push_str(&content[target.span.end..]);
    fs::write(library, updated)
        .map_err(|error| AppError::Other(format!("could not write {}: {error}", library.display())))
}

/// Deletes one file: a footprint, or a whole binary library file.
pub fn delete_file(path: &Path) -> Result<()> {
    fs::remove_file(path)
        .map_err(|error| AppError::Other(format!("could not delete {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("seex-library-view-{name}-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SYMBOL_LIB: &str = r#"(kicad_symbol_lib
  (version 20211014)
  (generator export)
  (symbol "Part_C1"
    (in_bom yes)
    (on_board yes)
    (property
      "Reference"
      "U"
      (id 0)
      (at 0 5.08 0)
      (effects (font (size 1.27 1.27) ) )
    )
    (property
      "Footprint"
      "lib:Part_C1"
      (id 2)
      (at 0 -10.16 0)
      (effects (font (size 1.27 1.27) ) hide)
    )
    (property
      "Voltage"
      "3.3V"
      (id 3)
      (at 0 -12.7 0)
      (effects (font (size 1.27 1.27) ) hide)
    )
    (symbol "Part_C1_0_1"
      (rectangle
        (start -5.08 5.08)
        (end 5.08 -5.08)
        (stroke (width 0.2540) (type default))
        (fill (type background))
      )
      (pin passive line
        (at -7.62 0 0)
        (length 2.54)
        (name "IN" (effects (font (size 1.27 1.27))))
        (number "1" (effects (font (size 1.27 1.27))))
      )
    )
  )
  (symbol "Other_C2"
    (in_bom yes)
    (on_board yes)
    (symbol "Other_C2_0_1"
      (polyline
        (pts
          (xy 0 0)
          (xy 5 5)
        )
        (stroke (width 0.2540) (type default))
        (fill (type none))
      )
    )
  )
)
"#;

    const FOOTPRINT_MOD: &str = r#"(footprint "Part_C1" (version 20221018) (generator export)
  (layer "F.Cu")
  (pad "1" smd rect (at -1.0 0) (size 1.0 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
  (pad "2" thru_hole circle (at 1.0 0) (size 1.2 1.2) (drill 0.7) (layers "*.Cu" "*.Mask"))
)
"#;

    fn value_of(library: &Path, symbol: &str, name: &str) -> Option<String> {
        parse_symbol_library(library)
            .ok()?
            .into_iter()
            .find(|entry| entry.name == symbol)
            .and_then(|entry| {
                entry
                    .properties
                    .into_iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value)
            })
    }

    #[test]
    fn editing_a_value_keeps_the_node_and_the_rest_of_the_library() {
        let root = temp_dir("edit-value");
        let library = root.join("lib.kicad_sym");
        fs::write(&library, SYMBOL_LIB).unwrap();

        save_symbol_properties(
            &library,
            "Part_C1",
            &[
                ("Reference".to_string(), "R?".to_string()),
                ("Footprint".to_string(), "lib:Part_C1".to_string()),
                ("Voltage".to_string(), "5V".to_string()),
            ],
        )
        .unwrap();

        // The value changed; the symbol still parses and the other symbol is
        // untouched.
        assert_eq!(
            value_of(&library, "Part_C1", "Reference").as_deref(),
            Some("R?")
        );
        assert_eq!(
            value_of(&library, "Part_C1", "Voltage").as_deref(),
            Some("5V")
        );
        assert_eq!(
            value_of(&library, "Part_C1", "Footprint").as_deref(),
            Some("lib:Part_C1")
        );
        let content = fs::read_to_string(&library).unwrap();
        assert!(content.contains("(symbol \"Other_C2\""));
        assert!(sexpr::parse(&content).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_property_is_appended_and_a_removed_one_is_gone() {
        let root = temp_dir("edit-add-remove");
        let library = root.join("lib.kicad_sym");
        fs::write(&library, SYMBOL_LIB).unwrap();

        // Voltage is dropped, Owner is new.
        save_symbol_properties(
            &library,
            "Part_C1",
            &[
                ("Reference".to_string(), "U".to_string()),
                ("Footprint".to_string(), "lib:Part_C1".to_string()),
                ("Owner".to_string(), "me".to_string()),
            ],
        )
        .unwrap();

        assert_eq!(value_of(&library, "Part_C1", "Voltage"), None);
        assert_eq!(
            value_of(&library, "Part_C1", "Owner").as_deref(),
            Some("me")
        );
        // The appended node carries the next free id (the file used 0..3).
        let content = fs::read_to_string(&library).unwrap();
        assert!(content.contains("\"Owner\""));
        assert!(sexpr::parse(&content).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn editing_a_missing_symbol_is_refused() {
        let root = temp_dir("edit-missing");
        let library = root.join("lib.kicad_sym");
        fs::write(&library, SYMBOL_LIB).unwrap();

        let error = save_symbol_properties(&library, "Nope", &[("A".to_string(), "1".to_string())])
            .unwrap_err()
            .to_string();
        assert!(error.contains("Nope"), "{error}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_footprint_directory_lists_its_footprints_sorted() {
        let root = temp_dir("pretty-dir");
        let pretty = root.join("lib.pretty");
        fs::create_dir_all(&pretty).unwrap();
        fs::write(pretty.join("B.kicad_mod"), FOOTPRINT_MOD).unwrap();
        fs::write(pretty.join("A.kicad_mod"), FOOTPRINT_MOD).unwrap();
        fs::write(pretty.join("notes.txt"), b"not a footprint").unwrap();

        let footprints = footprints_in_directory(&pretty).unwrap();
        assert_eq!(footprints.len(), 2);
        assert_eq!(footprints[0].name, "Part_C1");
        assert_eq!(footprints[1].name, "Part_C1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deleting_a_symbol_leaves_the_rest_of_the_library_alone() {
        let root = temp_dir("delete-symbol");
        let library = root.join("lib.kicad_sym");
        fs::write(&library, SYMBOL_LIB).unwrap();

        delete_symbol(&library, "Other_C2").unwrap();
        let content = fs::read_to_string(&library).unwrap();
        assert!(!content.contains("(symbol \"Other_C2\""));
        assert!(content.contains("(symbol \"Part_C1\""));
        assert!(content.trim_end().ends_with(')'));
        assert!(sexpr::parse(&content).is_ok());

        assert!(delete_symbol(&library, "Missing").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
