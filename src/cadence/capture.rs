//! OrCAD Capture symbol export.
//!
//! Capture's native `.olb` format is an undocumented binary container, but Capture
//! (16.6 and later, including OrCAD X) converts a "Library XML" file into an `.olb`
//! with its `XMATIC_XML2OLB` Tcl command, which `cadence::tools` runs headlessly. This
//! module writes that XML.
//!
//! The element layout, attribute names and enumerations below mirror files exported
//! by Capture 17.2 itself (`File > Export > Library XML`):
//!
//! * coordinates are integer Capture units of 0.01 inch with Y pointing down — one
//!   EasyEDA pixel (10 mil) is exactly one Capture unit;
//! * pins are `SymbolPinScalar` elements whose `hotptX/Y` is the wire connection point
//!   and `startX/Y` the end touching the body; pin numbers live in `PhysicalPart`;
//! * pin types: 0 input, 1 bidirectional, 2 output, 3 open collector, 4 passive,
//!   5 tri-state, 6 open emitter, 7 power;
//! * fill styles: 0 solid, 1 none.
//!
//! Emitted elements: `Rect`, `Line`, `Polygon`, `Ellipse`, `Arc` and `CommentText` (all
//! in Capture's `olb.xsd`); arcs smaller than a Capture unit become line segments.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::kicad::symbol::{
    KiArc, KiCircle, KiPin, KiPolyline, KiRectangle, KiSymbol, KiSymbolUnit, KiText, PinStyle,
    PinType,
};

/// Capture's standard pin grid (0.1 inch).
pub const CAPTURE_GRID: i64 = 10;
/// Default Capture colour index used by its own exports for symbol graphics.
const SYMBOL_COLOR: &str = "48";

/// One Capture part, ready to be written into a Library XML file.
#[derive(Debug, Clone)]
pub struct CapturePart {
    /// Package / cell name inside the `.olb`.
    pub name: String,
    /// `<Package>` XML fragment for this part.
    pub xml: String,
    /// Non-fatal conversion notes (off-grid pins, renamed duplicate pins, ...).
    pub warnings: Vec<String>,
}

/// Build the Capture part for `symbol`, linked to the Allegro footprint `footprint`.
/// Whether the part shows pin names / pin numbers (Capture's part-level switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinLabels {
    pub names: bool,
    pub numbers: bool,
}

impl Default for PinLabels {
    fn default() -> Self {
        Self {
            names: true,
            numbers: true,
        }
    }
}

/// How a part is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymbolStyle {
    /// The symbol's own graphics.
    #[default]
    AsDrawn,
    /// The library's standard resistor, for a part with one section and two pins;
    /// any other part is drawn as it is (see [`standard_drawing`]).
    Resistor,
    /// The library's standard non-polarised capacitor, on the same condition.
    Capacitor,
    /// The library's standard LED, on the same condition and when the pin names
    /// say which pin is the anode; the pin numbers stay as they are.
    Led,
}

pub fn build_capture_part(symbol: &KiSymbol, part_name: &str, footprint: &str) -> CapturePart {
    build_capture_part_with(symbol, part_name, footprint, PinLabels::default())
}

pub fn build_capture_part_with(
    symbol: &KiSymbol,
    part_name: &str,
    footprint: &str,
    labels: PinLabels,
) -> CapturePart {
    build_capture_part_for(
        symbol,
        part_name,
        footprint,
        labels,
        None,
        SymbolStyle::AsDrawn,
    )
}

/// Like [`build_capture_part_with`], and checks the pins against `footprint_pins`,
/// the pin numbers of the Allegro footprint (see
/// `allegro::footprint_pin_numbers`), so the part passes Capture's "Create
/// Netlist" for PCB Editor and loads on the board: see [`reconcile_pins`].
pub fn build_capture_part_for(
    symbol: &KiSymbol,
    part_name: &str,
    footprint: &str,
    labels: PinLabels,
    footprint_pins: Option<&[String]>,
    style: SymbolStyle,
) -> CapturePart {
    let mut warnings = Vec::new();
    let mut sections = sections(symbol);
    let no_connect = reconcile_pins(&mut sections, footprint_pins, &mut warnings);
    // One section is an ordinary part; EasyEDA sub-parts become the sections of a
    // heterogeneous Capture package (U1A, U1B, ...), each drawn on its own, the
    // way Capture's own libraries store them: one `LibPart` per section, named
    // after the package plus the section letter, each with its own pin numbers.
    let heterogeneous = sections.len() > 1;
    let standard = if heterogeneous {
        None
    } else {
        standard_drawing(style, &sections[0].pins, &mut warnings)
    };
    let mut jogs = 0;
    let mut lib_parts = String::new();
    for (index, mut geometry) in sections.into_iter().enumerate() {
        if standard.is_none() {
            jogs += align_to_grid(&mut geometry);
        }
        let cell = if heterogeneous {
            format!("{part_name}{}", section_letter(index))
        } else {
            part_name.to_string()
        };
        lib_parts.push_str(&lib_part_xml(
            symbol,
            &geometry,
            &cell,
            part_name,
            labels,
            &no_connect,
            standard.as_ref(),
            &mut warnings,
        ));
    }
    if jogs > 0 {
        warnings.push(format!(
            "{jogs} pin(s) sat between grid lines; moved onto the 0.1\" grid with a short jog to the body"
        ));
    }

    let mut xml = String::new();
    let _ = writeln!(xml, "  <Package>");
    let _ = writeln!(
        xml,
        "    <Defn alphabeticNumbering=\"1\" isHomogeneous=\"{}\" name=\"{}\" pcbFootprint=\"{}\" pcbLib=\"\" refdesPrefix=\"{}\" timestamp=\"0\" timezone=\"0\"/>",
        if heterogeneous { 0 } else { 1 },
        xml_escape(part_name),
        xml_escape(footprint),
        xml_escape(&refdes_prefix(&symbol.reference))
    );
    xml.push_str(&lib_parts);
    let _ = writeln!(xml, "  </Package>");

    CapturePart {
        name: part_name.to_string(),
        xml,
        warnings,
    }
}

/// True for the pin types Capture stores as Power.
fn is_power(pin: &KiPin) -> bool {
    matches!(pin.pin_type, PinType::PowerIn | PinType::PowerOut)
}

/// Lists pin numbers for a note, shortened when there are many.
fn number_list(numbers: &[String]) -> String {
    const SHOWN: usize = 12;
    if numbers.len() <= SHOWN {
        numbers.join(", ")
    } else {
        format!(
            "{}, ... ({} in all)",
            numbers[..SHOWN].join(", "),
            numbers.len()
        )
    }
}

/// Makes the pins of a part acceptable to Capture's "Create Netlist" for PCB
/// Editor, which rejects what EasyEDA symbols freely contain:
///
/// * a pin number may occur once in the whole package, sections included. A pin
///   drawn again in another section (EasyEDA repeats supply pins on every
///   sub-part) is kept in its first section only; other repeats are numbered
///   `N_2`, `N_3`, ... exactly as `allegro.rs` numbers pads that share a number,
///   so symbol and footprint still agree;
/// * pins that share a name must all be Power pins (ORCAP-36041): later ones are
///   renamed `NAME_2`, `NAME_3`, ...;
/// * symbol and footprint must have the same pins (SPMHNI-195/196 on the board).
///   With `footprint_pins` given, a repeated symbol pin the footprint has no pad
///   for is dropped, and footprint pads without a symbol pin are returned: they
///   go into the part's `NC` property. What cannot be settled is reported.
///
/// Returns the footprint pins for the `NC` property.
fn reconcile_pins(
    sections: &mut [KiSymbolUnit],
    footprint_pins: Option<&[String]>,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    // Numbers and names as they will be written.
    for section in sections.iter_mut() {
        for (index, pin) in section.pins.iter_mut().enumerate() {
            let number = pin.number.trim();
            pin.number = if number.is_empty() {
                (index + 1).to_string()
            } else {
                number.to_string()
            };
            pin.name = pin.name.trim().to_string();
        }
    }

    // The same pin drawn in several sections stays in the first one.
    let mut first_seen: HashMap<String, (usize, String)> = HashMap::new();
    let mut repeated = Vec::new();
    for (index, section) in sections.iter_mut().enumerate() {
        section
            .pins
            .retain(|pin| match first_seen.get(&pin.number) {
                Some((owner, name)) if *owner != index && name.eq_ignore_ascii_case(&pin.name) => {
                    repeated.push(pin.number.clone());
                    false
                }
                Some(_) => true,
                None => {
                    first_seen.insert(pin.number.clone(), (index, pin.name.clone()));
                    true
                }
            });
    }
    if !repeated.is_empty() {
        repeated.sort();
        repeated.dedup();
        warnings.push(format!(
            "pin(s) {} are drawn in more than one section; kept in the first section only \
             (a pin number may occur once in a Capture package)",
            number_list(&repeated)
        ));
    }

    // Unique pin numbers across the package.
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut renumbered: HashSet<String> = HashSet::new();
    for pin in sections.iter_mut().flat_map(|s| s.pins.iter_mut()) {
        let count = used.entry(pin.number.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            let renamed = format!("{}_{}", pin.number, count);
            warnings.push(format!(
                "duplicate pin number {} renamed to {}",
                pin.number, renamed
            ));
            renumbered.insert(renamed.clone());
            pin.number = renamed;
        }
    }

    let mut no_connect = Vec::new();
    if let Some(footprint) = footprint_pins.filter(|pins| !pins.is_empty()) {
        let on_footprint: HashSet<&str> = footprint.iter().map(String::as_str).collect();
        let symbol_numbers = |sections: &[KiSymbolUnit]| -> HashSet<String> {
            sections
                .iter()
                .flat_map(|s| s.pins.iter())
                .map(|pin| pin.number.clone())
                .collect()
        };
        let on_symbol = symbol_numbers(sections);
        let extra: Vec<String> = footprint
            .iter()
            .filter(|number| !on_symbol.contains(*number))
            .cloned()
            .collect();

        // A repeated symbol pin without a pad of its own: when every pad already
        // has its pin, the repeat is a second drawing of a pin and cannot stay.
        let mut dropped = Vec::new();
        if extra.is_empty() {
            for section in sections.iter_mut() {
                section.pins.retain(|pin| {
                    let orphan = renumbered.contains(&pin.number)
                        && !on_footprint.contains(pin.number.as_str());
                    if orphan {
                        dropped.push(pin.number.clone());
                    }
                    !orphan
                });
            }
        }
        if !dropped.is_empty() {
            warnings.push(format!(
                "repeated pin(s) {} removed: the footprint has no pad for them",
                number_list(&dropped)
            ));
        }

        let mut missing: Vec<String> = sections
            .iter()
            .flat_map(|s| s.pins.iter())
            .filter(|pin| !on_footprint.contains(pin.number.as_str()))
            .map(|pin| pin.number.clone())
            .collect();
        missing.dedup();
        if !missing.is_empty() {
            let mut note = format!(
                "symbol pin(s) {} are not on the footprint",
                number_list(&missing)
            );
            if !extra.is_empty() {
                let _ = write!(
                    note,
                    " and footprint pad(s) {} are not on the symbol",
                    number_list(&extra)
                );
            }
            note.push_str(
                "; PCB Editor rejects the netlist until the pin numbers match - fix by hand",
            );
            warnings.push(note);
        } else if !extra.is_empty() {
            warnings.push(format!(
                "footprint pad(s) {} have no symbol pin; listed in the part's NC property so \
                 the netlist loads (these pads get no net - add symbol pins for them if they \
                 must be wired)",
                number_list(&extra)
            ));
            no_connect = extra;
        }
    }

    // Unique pin names, except among Power pins.
    for pin in sections.iter_mut().flat_map(|s| s.pins.iter_mut()) {
        if pin.name.is_empty() {
            pin.name = pin.number.clone();
        }
    }
    let mut all_power: HashMap<String, bool> = HashMap::new();
    for pin in sections.iter().flat_map(|s| s.pins.iter()) {
        *all_power
            .entry(pin.name.to_ascii_uppercase())
            .or_insert(true) &= is_power(pin);
    }
    let mut taken: HashSet<String> = all_power.keys().cloned().collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut renamed: Vec<String> = Vec::new();
    for pin in sections.iter_mut().flat_map(|s| s.pins.iter_mut()) {
        let key = pin.name.to_ascii_uppercase();
        if all_power.get(&key).copied().unwrap_or(true) || seen.insert(key) {
            continue;
        }
        let mut index = 2;
        let unique = loop {
            let candidate = format!("{}_{}", pin.name, index);
            if taken.insert(candidate.to_ascii_uppercase()) {
                break candidate;
            }
            index += 1;
        };
        renamed.push(format!("{} (pin {})", unique, pin.number));
        pin.name = unique;
    }
    if !renamed.is_empty() {
        warnings.push(format!(
            "duplicate pin names made unique for the netlist (only Power pins may share a \
             name): {}",
            number_list(&renamed)
        ));
    }

    no_connect
}

/// Section letters as Capture numbers them: A..Z, then AA, AB, ...
fn section_letter(index: usize) -> String {
    let mut index = index;
    let mut letters = Vec::new();
    loop {
        letters.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

/// One `<LibPart>`: the drawing and pin numbers of one section.
fn lib_part_xml(
    symbol: &KiSymbol,
    geometry: &KiSymbolUnit,
    cell: &str,
    part_name: &str,
    labels: PinLabels,
    no_connect: &[String],
    standard: Option<&StandardDrawing>,
    warnings: &mut Vec<String>,
) -> String {
    if let Some(drawing) = standard {
        let labels = PinLabels {
            names: false,
            numbers: false,
        };
        return lib_part_from(
            symbol,
            cell,
            part_name,
            labels,
            no_connect,
            &drawing.graphics,
            &drawing.pins,
            drawing.bbox,
            drawing.texts,
        );
    }
    // Capture's part editor takes the body outline's top-left corner as the part
    // origin (every part Cadence ships has its outline at 0,0): with the origin
    // anywhere else, a pin moved in the editor is redrawn from the origin. Lay the
    // part out once to find the outline, then again shifted onto the origin.
    let mut layout = CaptureLayout::new(geometry);
    let mut scratch = Vec::new();
    let (_, _, outline) = draw_unit(geometry, &layout, &mut scratch);
    layout.dx -= outline.x1 as f64;
    layout.dy -= outline.y1 as f64;
    let (graphics, pins, bbox) = draw_unit(geometry, &layout, warnings);

    // Labels go outside the pins so top/bottom pin names stay readable.
    let mut extent = bbox;
    for pin in &pins {
        extent.add(pin.hot.0, pin.hot.1);
    }
    let texts = (
        (bbox.x1, extent.y1 - CAPTURE_GRID),
        (bbox.x1, extent.y2 + CAPTURE_GRID),
    );
    lib_part_from(
        symbol, cell, part_name, labels, no_connect, &graphics, &pins, bbox, texts,
    )
}

/// A part drawn the way the library draws its kind, in Capture units: graphics
/// XML, pins in file order, body outline, and where the reference and the value go.
struct StandardDrawing {
    graphics: String,
    pins: Vec<CapturePin>,
    bbox: IntBox,
    texts: ((i64, i64), (i64, i64)),
}

/// One `<Line>` of a standard drawing.
fn standard_line(out: &mut String, width: u8, from: (i64, i64), to: (i64, i64)) {
    let _ = writeln!(
        out,
        "        <Line>\n          <Defn lineStyle=\"0\" lineWidth=\"{width}\" x1=\"{}\" x2=\"{}\" y1=\"{}\" y2=\"{}\"/>\n        </Line>",
        from.0, to.0, from.1, to.1
    );
}

/// One filled `<Polygon>` of a standard drawing; `points` end where they start.
fn standard_polygon(out: &mut String, points: &[(i64, i64)]) {
    let _ = writeln!(
        out,
        "        <Polygon>\n          <Defn fillStyle=\"0\" hatchStyle=\"0\" lineStyle=\"0\" lineWidth=\"0\"/>"
    );
    for (x, y) in points {
        let _ = writeln!(
            out,
            "          <PolygonPoint>\n            <Defn x=\"{x}\" y=\"{y}\"/>\n          </PolygonPoint>"
        );
    }
    let _ = writeln!(out, "        </Polygon>");
}

/// A passive pin of a standard drawing.
fn standard_pin(name: &str, number: &str, hot: (i64, i64), start: (i64, i64)) -> CapturePin {
    CapturePin {
        name: name.to_string(),
        number: number.to_string(),
        hot,
        start,
        pin_type: capture_pin_type(PinType::Passive),
        dot: false,
        clock: false,
    }
}

/// Which of an LED's two pins is the anode, read from the pin names (`A`/`K`,
/// `+`/`-`, `ANODE`/`CATHODE`); `None` when they do not say.
fn led_anode(pins: &[KiPin]) -> Option<usize> {
    let kind = |pin: &KiPin| match pin.name.trim().to_ascii_uppercase().as_str() {
        "A" | "+" | "ANODE" | "AN" => Some(true),
        "K" | "C" | "-" | "CATHODE" | "CA" => Some(false),
        _ => None,
    };
    match (kind(&pins[0]), kind(&pins[1])) {
        (Some(true), Some(false) | None) | (None, Some(false)) => Some(0),
        (Some(false), Some(true) | None) | (None, Some(true)) => Some(1),
        _ => None,
    }
}

/// The drawing the library uses for `style`, for a part with two pins: the parts
/// in `01_Resistors.olb`, `02_Capacitors.olb` and the plain LEDs in
/// `05_LEDs_Optoelectronics.olb` each share one drawing, and new parts follow it.
/// All are 0.1" pins on one grid line with the body between them.
///
/// * resistor: zigzag 0.3" long, pin 1 (the lower number) on the left;
/// * capacitor: two plates in a 0.2" body, pin 1 on the left;
/// * LED: triangle, bar and two arrows in a 0.4" body, anode on the left; the
///   pins keep their numbers, so the symbol still matches the footprint.
///
/// `None` (the part is drawn as it is) for `AsDrawn`, for any other pin count,
/// and for an LED whose pin names do not tell anode from cathode.
fn standard_drawing(
    style: SymbolStyle,
    pins: &[KiPin],
    warnings: &mut Vec<String>,
) -> Option<StandardDrawing> {
    if style == SymbolStyle::AsDrawn || pins.len() != 2 {
        return None;
    }
    // Lower pin number first.
    let key = |pin: &KiPin| {
        (
            pin.number.parse::<u64>().unwrap_or(u64::MAX),
            pin.number.clone(),
        )
    };
    let mut ordered: Vec<&KiPin> = pins.iter().collect();
    ordered.sort_by_key(|pin| key(pin));
    let (first, second) = (&ordered[0].number, &ordered[1].number);
    let mut graphics = String::new();
    let drawing = match style {
        SymbolStyle::AsDrawn => return None,
        SymbolStyle::Resistor => {
            const ZIGZAG: [(i64, i64); 8] = [
                (30, 10),
                (28, 15),
                (23, 5),
                (18, 15),
                (13, 5),
                (8, 15),
                (3, 5),
                (0, 10),
            ];
            for pair in ZIGZAG.windows(2) {
                standard_line(&mut graphics, 3, pair[1], pair[0]);
            }
            StandardDrawing {
                graphics,
                pins: vec![
                    standard_pin(second, second, (40, 10), (30, 10)),
                    standard_pin(first, first, (-10, 10), (0, 10)),
                ],
                bbox: IntBox {
                    x1: 0,
                    y1: 0,
                    x2: 30,
                    y2: 20,
                },
                texts: ((0, -4), (15, 16)),
            }
        }
        SymbolStyle::Capacitor => {
            standard_line(&mut graphics, 0, (8, 18), (8, 2));
            standard_line(&mut graphics, 0, (20, 10), (12, 10));
            standard_line(&mut graphics, 0, (12, 2), (12, 18));
            standard_line(&mut graphics, 0, (8, 10), (0, 10));
            StandardDrawing {
                graphics,
                pins: vec![
                    standard_pin(first, first, (-10, 10), (0, 10)),
                    standard_pin(second, second, (30, 10), (20, 10)),
                ],
                bbox: IntBox {
                    x1: 0,
                    y1: 0,
                    x2: 20,
                    y2: 20,
                },
                texts: ((-3, -9), (7, 20)),
            }
        }
        SymbolStyle::Led => {
            let Some(anode) = led_anode(pins) else {
                warnings.push(
                    "the pin names do not say which pin is the anode; the LED keeps EasyEDA's \
                     drawing - check its polarity"
                        .to_string(),
                );
                return None;
            };
            let (anode, cathode) = (&pins[anode].number, &pins[1 - anode].number);
            standard_line(&mut graphics, 0, (20, 3), (20, 17));
            standard_line(&mut graphics, 0, (0, 10), (10, 10));
            standard_line(&mut graphics, 0, (20, 10), (40, 10));
            standard_line(&mut graphics, 0, (29, 1), (23, 7));
            standard_line(&mut graphics, 0, (35, 1), (29, 7));
            standard_polygon(&mut graphics, &[(20, 10), (10, 17), (10, 3), (20, 10)]);
            standard_polygon(&mut graphics, &[(32, 2), (36, 0), (34, 4), (32, 2)]);
            standard_polygon(&mut graphics, &[(26, 2), (30, 0), (28, 4), (26, 2)]);
            StandardDrawing {
                graphics,
                pins: vec![
                    standard_pin("ANODE", anode, (-10, 10), (0, 10)),
                    standard_pin("CATHODE", cathode, (50, 10), (40, 10)),
                ],
                bbox: IntBox {
                    x1: 0,
                    y1: 0,
                    x2: 40,
                    y2: 20,
                },
                texts: ((0, -10), (8, 22)),
            }
        }
    };
    Some(drawing)
}

/// Writes one `<LibPart>` from finished graphics and pins; `texts` are the
/// positions of the reference and the value.
#[allow(clippy::too_many_arguments)]
fn lib_part_from(
    symbol: &KiSymbol,
    cell: &str,
    part_name: &str,
    labels: PinLabels,
    no_connect: &[String],
    graphics: &str,
    pins: &[CapturePin],
    bbox: IntBox,
    texts: ((i64, i64), (i64, i64)),
) -> String {
    let mut pin_xml = String::new();
    let mut physical = String::new();
    for (position, pin) in pins.iter().enumerate() {
        write_pin(&mut pin_xml, pin, position);
        let _ = writeln!(
            physical,
            "        <PinNumber>\n          <Defn number=\"{}\" position=\"{}\"/>\n        </PinNumber>",
            xml_escape(&pin.number),
            position
        );
    }

    let reference = refdes_prefix(&symbol.reference);
    let value = if symbol.value.trim().is_empty() {
        part_name.to_string()
    } else {
        symbol.value.clone()
    };

    let mut xml = String::new();
    let _ = writeln!(xml, "    <LibPart>");
    let _ = writeln!(xml, "      <Defn CellName=\"{}\"/>", xml_escape(cell));
    let _ = writeln!(xml, "      <NormalView>");
    let _ = writeln!(xml, "        <Defn suffix=\".Normal\"/>");
    write_display_prop(&mut xml, "Part Reference", texts.0.0, texts.0.1);
    write_display_prop(&mut xml, "Value", texts.1.0, texts.1.1);
    for (name, value) in user_properties(symbol) {
        let _ = writeln!(
            xml,
            "        <SymbolUserProp>\n          <Defn name=\"{}\" val=\"{}\"/>\n        </SymbolUserProp>",
            xml_escape(&name),
            xml_escape(&value)
        );
    }
    if !no_connect.is_empty() {
        // Capture's PCB Editor netlister reads the footprint pins listed in a
        // part's NC property as unconnected pins that have no symbol pin.
        let _ = writeln!(
            xml,
            "        <SymbolUserProp>\n          <Defn name=\"NC\" val=\"{}\"/>\n        </SymbolUserProp>",
            xml_escape(&no_connect.join(","))
        );
    }
    let _ = writeln!(
        xml,
        "        <SymbolColor>\n          <Defn val=\"{SYMBOL_COLOR}\"/>\n        </SymbolColor>"
    );
    let _ = writeln!(
        xml,
        "        <SymbolBBox>\n          <Defn x1=\"{}\" x2=\"{}\" y1=\"{}\" y2=\"{}\"/>\n        </SymbolBBox>",
        bbox.x1, bbox.x2, bbox.y1, bbox.y2
    );
    write_flag(&mut xml, 8, "IsPinNumbersVisible", labels.numbers);
    write_flag(&mut xml, 8, "IsPinNamesRotated", true);
    write_flag(&mut xml, 8, "IsPinNamesVisible", labels.names);
    let _ = writeln!(
        xml,
        "        <ContentsLibName>\n          <Defn name=\"\"/>\n        </ContentsLibName>"
    );
    let _ = writeln!(
        xml,
        "        <ContentsViewName>\n          <Defn name=\"\"/>\n        </ContentsViewName>"
    );
    let _ = writeln!(
        xml,
        "        <ContentsViewType>\n          <Defn type=\"0\"/>\n        </ContentsViewType>"
    );
    let _ = writeln!(
        xml,
        "        <PartValue>\n          <Defn name=\"{}\"/>\n        </PartValue>",
        xml_escape(&value)
    );
    let _ = writeln!(
        xml,
        "        <Reference>\n          <Defn name=\"{}\"/>\n        </Reference>",
        xml_escape(&reference)
    );
    xml.push_str(graphics);
    xml.push_str(&pin_xml);
    let _ = writeln!(xml, "      </NormalView>");
    let _ = writeln!(xml, "      <PhysicalPart>\n        <Defn/>");
    xml.push_str(&physical);
    let _ = writeln!(xml, "      </PhysicalPart>");
    let _ = writeln!(xml, "    </LibPart>");
    xml
}

/// Wrap `<Package>` fragments into a complete Capture Library XML document.
pub fn render_library_xml(olb_name: &str, packages: &[String]) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>\n");
    xml.push_str("<Lib xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n\n");
    let _ = writeln!(xml, "  <Defn name=\"{}\"/>\n", xml_escape(olb_name));
    xml.push_str(&default_values_xml());
    for package in packages {
        xml.push('\n');
        xml.push_str(package);
    }
    xml.push_str("\n</Lib>\n");
    xml
}

/// Capture-safe ASCII identifier: letters, digits, `_` and `-` only.
pub fn capture_identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_underscore = false;
    for ch in name.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '-' {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if last_underscore {
                continue;
            }
            last_underscore = true;
        } else {
            last_underscore = false;
        }
        out.push(mapped);
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "PART".to_string()
    } else {
        trimmed
    }
}

fn refdes_prefix(reference: &str) -> String {
    let prefix: String = reference
        .trim()
        .trim_end_matches('?')
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .collect();
    if prefix.is_empty() {
        "U".to_string()
    } else {
        prefix
    }
}

fn user_properties(symbol: &KiSymbol) -> Vec<(String, String)> {
    let mut props: Vec<(String, String)> = Vec::new();
    let push = |props: &mut Vec<(String, String)>, name: &str, value: &str| {
        let value = value.trim();
        if !value.is_empty() {
            props.push((name.to_string(), value.to_string()));
        }
    };
    push(&mut props, "Manufacturer", &symbol.manufacturer);
    push(&mut props, "Description", &symbol.description);
    push(&mut props, "Datasheet", &symbol.datasheet);
    push(&mut props, "LCSC Part", &symbol.lcsc_id);
    push(&mut props, "JLC Part", &symbol.jlc_id);
    // The parameter rows set on the Export page that no standard property carries.
    for (name, value) in &symbol.extra_properties {
        push(&mut props, name, value);
    }
    props
}

/// The sections of the Capture part, each in its own coordinate space (EasyEDA
/// px, Y up): the whole symbol, or one per EasyEDA sub-part. Graphics and pins
/// the symbol has outside its sub-parts belong to every section, as KiCad's
/// unit 0 does.
fn sections(symbol: &KiSymbol) -> Vec<KiSymbolUnit> {
    let common = KiSymbolUnit {
        pins: symbol.pins.clone(),
        rectangles: symbol.rectangles.clone(),
        circles: symbol.circles.clone(),
        arcs: symbol.arcs.clone(),
        polylines: symbol.polylines.clone(),
        texts: symbol.texts.clone(),
    };
    let units: Vec<&KiSymbolUnit> = symbol
        .units
        .iter()
        .filter(|unit| unit_has_content(unit))
        .collect();
    if units.is_empty() {
        return vec![common];
    }
    units
        .into_iter()
        .map(|unit| {
            let mut section = unit.clone();
            append_translated(&mut section, &common, 0.0);
            section
        })
        .collect()
}

/// Direction from a pin's connection point towards the body (EasyEDA px, Y up).
fn pin_direction(pin: &KiPin) -> (f64, f64) {
    let angle = (((180 + pin.rotation) % 360 + 360) % 360) as f64;
    let (sin, cos) = angle.to_radians().sin_cos();
    (cos.round(), sin.round())
}

/// True when `point` lies on the outline of the box `b` (x0, y0, x1, y1).
fn on_box_edge(point: (f64, f64), b: [f64; 4]) -> bool {
    const TOL: f64 = 0.5;
    let (x, y) = point;
    let within_x = x >= b[0] - TOL && x <= b[2] + TOL;
    let within_y = y >= b[1] - TOL && y <= b[3] + TOL;
    ((x - b[0]).abs() < TOL || (x - b[2]).abs() < TOL) && within_y
        || ((y - b[1]).abs() < TOL || (y - b[3]).abs() < TOL) && within_x
}

/// The sub-grid offset most pins share, as (x, y) in (-grid/2, grid/2].
fn common_offset(geometry: &KiSymbolUnit, grid: f64) -> (f64, f64) {
    let offset = |v: f64| {
        let r = v - (v / grid).floor() * grid; // [0, grid)
        let r = if r > grid / 2.0 + 1e-6 { r - grid } else { r };
        (r * 100.0).round() / 100.0
    };
    let mut counts: HashMap<(i64, i64), usize> = HashMap::new();
    for pin in &geometry.pins {
        let key = (
            (offset(pin.pos_x) * 100.0) as i64,
            (offset(pin.pos_y) * 100.0) as i64,
        );
        *counts.entry(key).or_default() += 1;
    }
    let best = counts
        .into_iter()
        .max_by_key(|&((x, y), n)| (n, -(x.abs() + y.abs())));
    best.map(|((x, y), _)| (x as f64 / 100.0, y as f64 / 100.0))
        .unwrap_or((0.0, 0.0))
}

fn translate_unit(unit: &mut KiSymbolUnit, dx: f64, dy: f64) {
    for pin in &mut unit.pins {
        pin.pos_x += dx;
        pin.pos_y += dy;
    }
    for rect in &mut unit.rectangles {
        rect.x1 += dx;
        rect.x2 += dx;
        rect.y1 += dy;
        rect.y2 += dy;
    }
    for circle in &mut unit.circles {
        circle.cx += dx;
        circle.cy += dy;
    }
    for arc in &mut unit.arcs {
        arc.start_x += dx;
        arc.mid_x += dx;
        arc.end_x += dx;
        arc.start_y += dy;
        arc.mid_y += dy;
        arc.end_y += dy;
    }
    for polyline in &mut unit.polylines {
        for point in &mut polyline.points {
            point.0 += dx;
            point.1 += dy;
        }
    }
    for text in &mut unit.texts {
        text.x += dx;
        text.y += dy;
    }
}

/// Puts every pin's connection point on Capture's 0.1" grid, where wires snap.
///
/// The edges of body rectangles that pins attach to move outward to the grid (other
/// edges keep their drawn position) and the pins slide along the edge to the nearest
/// grid point, keeping a whole-grid length. A pin
/// drawn without a body rectangle is lengthened to the next grid line; when it sits
/// between grid lines it moves onto one and a short jog joins it to the drawing.
/// Returns the number of jogs added.
fn align_to_grid(geometry: &mut KiSymbolUnit) -> usize {
    let grid = CAPTURE_GRID as f64;
    // Most EasyEDA symbols that are off the grid are off as a whole (drawn on a
    // 0.05" grid): move the whole drawing so the pins land on the grid, keeping
    // every pin where it meets the body and every line where it was.
    let (shift_x, shift_y) = common_offset(geometry, grid);
    if shift_x != 0.0 || shift_y != 0.0 {
        translate_unit(geometry, -shift_x, -shift_y);
    }
    let down = |v: f64| ((v / grid) + 1e-6).floor() * grid;
    let up = |v: f64| ((v / grid) - 1e-6).ceil() * grid;
    let starts: Vec<(f64, f64)> = geometry
        .pins
        .iter()
        .map(|pin| {
            let (dx, dy) = pin_direction(pin);
            let len = pin.length.abs();
            (pin.pos_x + len * dx, pin.pos_y + len * dy)
        })
        .collect();

    // Bodies: rectangles with pins on their edges, before and after snapping.
    // Rectangle index, drawn box, snapped box, and which edges carry pins (x1, y1,
    // x2, y2 order).
    let mut bodies: Vec<(usize, [f64; 4], [f64; 4], [bool; 4])> = Vec::new();
    for (index, rect) in geometry.rectangles.iter_mut().enumerate() {
        let old = [
            rect.x1.min(rect.x2),
            rect.y1.min(rect.y2),
            rect.x1.max(rect.x2),
            rect.y1.max(rect.y2),
        ];
        if !starts.iter().any(|&s| on_box_edge(s, old)) {
            continue;
        }
        // Only edges that carry pins move to the grid; the others keep the drawn
        // shape (a varistor's flat box stays flat), stretched just enough to
        // reach every pin row after the pins slide onto the grid.
        const TOL: f64 = 0.5;
        let mut new = old;
        let mut pinned = [false; 4];
        let (mut row_lo, mut row_hi) = (f64::MAX, f64::MIN);
        let (mut column_lo, mut column_hi) = (f64::MAX, f64::MIN);
        for (pin, &start) in geometry.pins.iter().zip(&starts) {
            if !on_box_edge(start, old) {
                continue;
            }
            let (dx, dy) = pin_direction(pin);
            if dx != 0.0 && dy == 0.0 {
                if (start.0 - old[0]).abs() < TOL {
                    new[0] = down(old[0]);
                    pinned[0] = true;
                } else if (start.0 - old[2]).abs() < TOL {
                    new[2] = up(old[2]);
                    pinned[2] = true;
                }
                let row = snap(start.1, grid);
                row_lo = row_lo.min(row);
                row_hi = row_hi.max(row);
            } else if dy != 0.0 && dx == 0.0 {
                if (start.1 - old[1]).abs() < TOL {
                    new[1] = down(old[1]);
                    pinned[1] = true;
                } else if (start.1 - old[3]).abs() < TOL {
                    new[3] = up(old[3]);
                    pinned[3] = true;
                }
                let column = snap(start.0, grid);
                column_lo = column_lo.min(column);
                column_hi = column_hi.max(column);
            }
        }
        new[0] = new[0].min(column_lo);
        new[2] = new[2].max(column_hi);
        new[1] = new[1].min(row_lo);
        new[3] = new[3].max(row_hi);
        rect.x1 = new[0];
        rect.y1 = new[1];
        rect.x2 = new[2];
        rect.y2 = new[3];
        bodies.push((index, old, new, pinned));
    }

    let mut used: std::collections::HashSet<(i64, i64)> = std::collections::HashSet::new();
    let mut stretched: Vec<(usize, (f64, f64))> = Vec::new();
    let mut jogs = Vec::new();
    for (pin, &start) in geometry.pins.iter_mut().zip(&starts) {
        let (dx, dy) = pin_direction(pin);
        if (dx == 0.0) == (dy == 0.0) {
            continue;
        }
        let horizontal = dx != 0.0;
        let body = bodies
            .iter()
            .find(|(_, old, _, _)| on_box_edge(start, *old));
        let (mut hot, mut new_start) = match body {
            Some((_, _, b, _)) => {
                let s = if horizontal {
                    (if dx > 0.0 { b[0] } else { b[2] }, snap(start.1, grid))
                } else {
                    (snap(start.0, grid), if dy > 0.0 { b[1] } else { b[3] })
                };
                let len = (pin.length.abs() / grid).round().max(1.0) * grid;
                ((s.0 - dx * len, s.1 - dy * len), s)
            }
            None => {
                let (hx, hy) = (pin.pos_x, pin.pos_y);
                // Outward is against the direction towards the body.
                let hot = if horizontal {
                    (if dx > 0.0 { down(hx) } else { up(hx) }, snap(hy, grid))
                } else {
                    (snap(hx, grid), if dy > 0.0 { down(hy) } else { up(hy) })
                };
                let s = if horizontal {
                    (start.0, hot.1)
                } else {
                    (hot.0, start.1)
                };
                let mut hot = hot;
                // Keep at least half a grid of visible pin.
                if ((hot.0 - s.0).abs() + (hot.1 - s.1).abs()) < grid / 2.0 {
                    hot = (hot.0 - dx * grid, hot.1 - dy * grid);
                }
                (hot, s)
            }
        };
        let key = |p: (f64, f64)| (p.0.round() as i64, p.1.round() as i64);
        let along = |p: (f64, f64), d: f64| {
            if horizontal {
                (p.0, p.1 + d)
            } else {
                (p.0 + d, p.1)
            }
        };
        let mut grow_body = false;
        if used.contains(&key(hot)) {
            match body {
                // Pins EasyEDA stacked on one spot (shield, GND) spread along their
                // edge: inside the edge first, then past an end whose side edge has
                // no pins (the body grows there). With no room they stay stacked.
                Some((_, _, b, pinned)) => {
                    let (lo, hi) = if horizontal {
                        (b[1], b[3])
                    } else {
                        (b[0], b[2])
                    };
                    let (lo_free, hi_free) = if horizontal {
                        (!pinned[1], !pinned[3])
                    } else {
                        (!pinned[0], !pinned[2])
                    };
                    let position = |p: (f64, f64)| if horizontal { p.1 } else { p.0 };
                    let mut chosen = None;
                    'search: for pass in 0..2 {
                        for step in 1..=16 {
                            for sign in [1.0, -1.0] {
                                let d = sign * step as f64 * grid;
                                let (h, s) = (along(hot, d), along(new_start, d));
                                let v = position(s);
                                let fits = if pass == 0 {
                                    v > lo + 1e-6 && v < hi - 1e-6
                                } else {
                                    (v >= lo - 1e-6 && v <= hi + 1e-6)
                                        || (v > hi && hi_free)
                                        || (v < lo && lo_free)
                                };
                                if fits && !used.contains(&key(h)) {
                                    chosen = Some((h, s, v < lo || v > hi));
                                    break 'search;
                                }
                            }
                        }
                    }
                    if let Some((h, s, outside)) = chosen {
                        hot = h;
                        new_start = s;
                        grow_body = outside;
                    }
                }
                None => {
                    let mut tries = 0;
                    while used.contains(&key(hot)) && tries < 8 {
                        hot = along(hot, grid);
                        new_start = along(new_start, grid);
                        tries += 1;
                    }
                }
            }
        }
        used.insert(key(hot));
        if body.is_none()
            && ((new_start.0 - start.0).abs() > 0.01 || (new_start.1 - start.1).abs() > 0.01)
        {
            jogs.push((start, new_start));
        }
        pin.pos_x = hot.0;
        pin.pos_y = hot.1;
        pin.length = ((hot.0 - new_start.0).abs() + (hot.1 - new_start.1).abs()).max(1.0);
        if let (Some((index, _, _, _)), true) = (body, grow_body) {
            stretched.push((*index, new_start));
        }
    }
    for (index, point) in stretched {
        let rect = &mut geometry.rectangles[index];
        let (x1, x2) = (rect.x1.min(rect.x2), rect.x1.max(rect.x2));
        let (y1, y2) = (rect.y1.min(rect.y2), rect.y1.max(rect.y2));
        let grow = |lo: f64, hi: f64, v: f64| (lo.min(v), hi.max(v));
        let ((x1, x2), (y1, y2)) = (grow(x1, x2, point.0), grow(y1, y2, point.1));
        rect.x1 = x1;
        rect.x2 = x2;
        rect.y1 = y1;
        rect.y2 = y2;
    }
    let count = jogs.len();
    for (a, b) in jogs {
        geometry.polylines.push(KiPolyline {
            points: vec![a, b],
            stroke_width: 0.0,
            fill: false,
        });
    }
    count
}

fn unit_has_content(unit: &KiSymbolUnit) -> bool {
    !unit.pins.is_empty()
        || !unit.rectangles.is_empty()
        || !unit.circles.is_empty()
        || !unit.arcs.is_empty()
        || !unit.polylines.is_empty()
        || !unit.texts.is_empty()
}

fn unit_bounds(unit: &KiSymbolUnit) -> Option<(f64, f64, f64, f64)> {
    let mut bounds = Bounds::default();
    for pin in &unit.pins {
        bounds.add(pin.pos_x, pin.pos_y);
    }
    for rect in &unit.rectangles {
        bounds.add(rect.x1, rect.y1);
        bounds.add(rect.x2, rect.y2);
    }
    for circle in &unit.circles {
        bounds.add(circle.cx - circle.radius, circle.cy - circle.radius);
        bounds.add(circle.cx + circle.radius, circle.cy + circle.radius);
    }
    for arc in &unit.arcs {
        bounds.add(arc.start_x, arc.start_y);
        bounds.add(arc.mid_x, arc.mid_y);
        bounds.add(arc.end_x, arc.end_y);
    }
    for polyline in &unit.polylines {
        for &(x, y) in &polyline.points {
            bounds.add(x, y);
        }
    }
    bounds.get()
}

fn append_translated(target: &mut KiSymbolUnit, source: &KiSymbolUnit, dx: f64) {
    for pin in &source.pins {
        let mut pin = pin.clone();
        pin.pos_x += dx;
        target.pins.push(pin);
    }
    for rect in &source.rectangles {
        let mut rect = rect.clone();
        rect.x1 += dx;
        rect.x2 += dx;
        target.rectangles.push(rect);
    }
    for circle in &source.circles {
        let mut circle = circle.clone();
        circle.cx += dx;
        target.circles.push(circle);
    }
    for arc in &source.arcs {
        let mut arc = arc.clone();
        arc.start_x += dx;
        arc.mid_x += dx;
        arc.end_x += dx;
        target.arcs.push(arc);
    }
    for polyline in &source.polylines {
        let mut polyline = polyline.clone();
        for point in &mut polyline.points {
            point.0 += dx;
        }
        target.polylines.push(polyline);
    }
    for text in &source.texts {
        let mut text = text.clone();
        text.x += dx;
        target.texts.push(text);
    }
}

/// Graphics XML, pins and body outline of one laid-out unit.
fn draw_unit(
    geometry: &KiSymbolUnit,
    layout: &CaptureLayout,
    warnings: &mut Vec<String>,
) -> (String, Vec<CapturePin>, IntBox) {
    layout.graphics.set(IntBox::empty());
    let mut graphics = String::new();
    for rect in &geometry.rectangles {
        write_rect(&mut graphics, layout, rect);
    }
    for circle in &geometry.circles {
        write_circle(&mut graphics, layout, circle);
    }
    for arc in &geometry.arcs {
        write_arc(&mut graphics, layout, arc);
    }
    for polyline in &geometry.polylines {
        write_polyline(&mut graphics, layout, polyline);
    }
    for text in &geometry.texts {
        write_comment_text(&mut graphics, layout, text);
    }
    let mut pins = capture_pins(&geometry.pins, layout, warnings);
    let bbox = layout.body_bbox(&mut pins, &mut graphics);
    (graphics, pins, bbox)
}

/// Maps EasyEDA px (Y up) to integer Capture units (Y down).
///
/// The translation puts the first pin's connection point exactly on the 0.1" grid
/// and the body near the origin, like symbols drawn in Capture itself.
struct CaptureLayout {
    dx: f64,
    dy: f64,
    /// Bounding box of everything drawn so far (excluding pins).
    graphics: Cell<IntBox>,
}

impl CaptureLayout {
    fn new(geometry: &KiSymbolUnit) -> Self {
        let grid = CAPTURE_GRID as f64;
        let (min_x, min_y) = unit_bounds(geometry)
            .map(|(min_x, _, _, max_y)| (min_x, -max_y))
            .unwrap_or((0.0, 0.0));
        let (pin_x, pin_y) = geometry
            .pins
            .first()
            .map(|pin| (pin.pos_x, -pin.pos_y))
            .unwrap_or((0.0, 0.0));
        // Shift the body towards the origin in whole grid steps, then add the
        // sub-grid correction that lands the reference pin on the grid.
        let dx = -snap(min_x, grid) + (snap(pin_x, grid) - pin_x);
        let dy = -snap(min_y, grid) + (snap(pin_y, grid) - pin_y);
        Self {
            dx,
            dy,
            graphics: Cell::new(IntBox::empty()),
        }
    }

    /// Capture coordinates before rounding to whole units.
    fn point_f(&self, x: f64, y_up: f64) -> (f64, f64) {
        (x + self.dx, -y_up + self.dy)
    }

    fn point(&self, x: f64, y_up: f64) -> (i64, i64) {
        (
            (x + self.dx).round() as i64,
            (-y_up + self.dy).round() as i64,
        )
    }

    /// The part body outline (`SymbolBBox`), laid out like Capture's own parts: on
    /// the 0.1" grid, around every graphic and pin start, with each pin starting on
    /// its edge. Capture's part editor keeps graphics inside this outline and snaps
    /// moves to the grid, so a tight, off-grid outline makes lines jump or refuse to
    /// move. A pin whose body end lay inside the outline is shortened to the edge and
    /// a lead line drawn from the edge to where it used to end; a pin whose tip would
    /// sit on or inside the outline is lengthened to one grid step outside it.
    fn body_bbox(&self, pins: &mut [CapturePin], graphics: &mut String) -> IntBox {
        let grid = CAPTURE_GRID;
        let mut bbox = self.graphics.get();
        for pin in pins.iter() {
            bbox.add(pin.start.0, pin.start.1);
        }
        if bbox.is_empty() {
            bbox.add(0, 0);
            bbox.add(grid, grid);
        }
        let down = |v: i64| v.div_euclid(grid) * grid;
        let up = |v: i64| (v + grid - 1).div_euclid(grid) * grid;
        let mut body = IntBox {
            x1: down(bbox.x1),
            y1: down(bbox.y1),
            x2: up(bbox.x2),
            y2: up(bbox.y2),
        };
        if body.x1 == body.x2 {
            body.x2 += grid;
        }
        if body.y1 == body.y2 {
            body.y2 += grid;
        }
        for pin in pins.iter_mut() {
            let ((hx, hy), (sx, sy)) = (pin.hot, pin.start);
            // The edge the pin leaves from, and its tip at least one grid step
            // outside it: a tip on or inside the outline would make a zero-length
            // pin, which Capture draws as a bare marker.
            let (edge, hot) = if hy == sy && hx < sx {
                ((body.x1, sy), (hx.min(body.x1 - grid), hy))
            } else if hy == sy && hx > sx {
                ((body.x2, sy), (hx.max(body.x2 + grid), hy))
            } else if hx == sx && hy < sy {
                ((sx, body.y1), (hx, hy.min(body.y1 - grid)))
            } else if hx == sx && hy > sy {
                ((sx, body.y2), (hx, hy.max(body.y2 + grid)))
            } else {
                continue;
            };
            if edge != pin.start {
                write_line(graphics, self, edge, pin.start);
                pin.start = edge;
            }
            pin.hot = hot;
        }
        body
    }

    fn record(&self, x: i64, y: i64) {
        let mut bbox = self.graphics.get();
        bbox.add(x, y);
        self.graphics.set(bbox);
    }
}

#[derive(Debug, Clone, Copy)]
struct IntBox {
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
}

impl IntBox {
    const fn empty() -> Self {
        Self {
            x1: i64::MAX,
            y1: i64::MAX,
            x2: i64::MIN,
            y2: i64::MIN,
        }
    }

    fn is_empty(&self) -> bool {
        self.x1 > self.x2
    }

    fn add(&mut self, x: i64, y: i64) {
        self.x1 = self.x1.min(x);
        self.y1 = self.y1.min(y);
        self.x2 = self.x2.max(x);
        self.y2 = self.y2.max(y);
    }
}

#[derive(Debug, Clone)]
struct CapturePin {
    name: String,
    number: String,
    hot: (i64, i64),
    start: (i64, i64),
    pin_type: u8,
    dot: bool,
    clock: bool,
}

fn capture_pins(
    pins: &[KiPin],
    layout: &CaptureLayout,
    warnings: &mut Vec<String>,
) -> Vec<CapturePin> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut off_grid = Vec::new();
    let mut out = Vec::with_capacity(pins.len());

    for pin in pins {
        let length = if pin.length.abs() < 1.0 {
            warnings.push(format!(
                "pin {} had zero length; using {} units",
                pin.number, CAPTURE_GRID
            ));
            CAPTURE_GRID as f64
        } else {
            pin.length.abs()
        };
        // KiCad orientation: direction from the connection point towards the body.
        let angle = (((180 + pin.rotation) % 360 + 360) % 360) as f64;
        let (sin, cos) = angle.to_radians().sin_cos();
        let hot = layout.point(pin.pos_x, pin.pos_y);
        let start = layout.point(pin.pos_x + length * cos, pin.pos_y + length * sin);
        if hot.0 % CAPTURE_GRID != 0 || hot.1 % CAPTURE_GRID != 0 {
            off_grid.push(pin.number.clone());
        }

        // `reconcile_pins` already made the numbers unique; this only guards callers
        // that draw a unit directly.
        let base_number = if pin.number.trim().is_empty() {
            (out.len() + 1).to_string()
        } else {
            pin.number.trim().to_string()
        };
        let count = seen.entry(base_number.clone()).or_insert(0);
        *count += 1;
        let number = if *count == 1 {
            base_number
        } else {
            let renamed = format!("{}_{}", base_number, count);
            warnings.push(format!(
                "duplicate pin number {} renamed to {}",
                base_number, renamed
            ));
            renamed
        };
        let name = if pin.name.trim().is_empty() {
            number.clone()
        } else {
            pin.name.trim().to_string()
        };

        out.push(CapturePin {
            name,
            number,
            hot,
            start,
            pin_type: capture_pin_type(pin.pin_type),
            dot: matches!(
                pin.style,
                PinStyle::Inverted
                    | PinStyle::InvertedClock
                    | PinStyle::InputLow
                    | PinStyle::OutputLow
            ),
            clock: matches!(
                pin.style,
                PinStyle::Clock
                    | PinStyle::InvertedClock
                    | PinStyle::ClockLow
                    | PinStyle::EdgeClockHigh
            ),
        });
    }

    if !off_grid.is_empty() {
        warnings.push(format!(
            "pins not on the 0.1\" grid (wires may not snap): {}",
            off_grid.join(", ")
        ));
    }
    out
}

fn capture_pin_type(pin_type: PinType) -> u8 {
    match pin_type {
        PinType::Input => 0,
        PinType::Bidirectional => 1,
        PinType::Output => 2,
        PinType::OpenCollector => 3,
        PinType::Passive | PinType::Unspecified | PinType::NoConnect => 4,
        PinType::TriState => 5,
        PinType::OpenEmitter => 6,
        PinType::PowerIn | PinType::PowerOut => 7,
    }
}

fn write_pin(out: &mut String, pin: &CapturePin, position: usize) {
    let _ = writeln!(out, "        <SymbolPinScalar>");
    let _ = writeln!(
        out,
        "          <Defn hotptX=\"{}\" hotptY=\"{}\" name=\"{}\" position=\"{}\" startX=\"{}\" startY=\"{}\" type=\"{}\" visible=\"1\"/>",
        pin.hot.0,
        pin.hot.1,
        xml_escape(&pin.name),
        position,
        pin.start.0,
        pin.start.1,
        pin.pin_type
    );
    write_flag(out, 10, "IsLong", true);
    write_flag(out, 10, "IsClock", pin.clock);
    write_flag(out, 10, "IsDot", pin.dot);
    write_flag(out, 10, "IsLeftPointing", false);
    write_flag(out, 10, "IsRightPointing", false);
    write_flag(out, 10, "IsNetStyle", false);
    write_flag(out, 10, "IsNoConnect", false);
    write_flag(out, 10, "IsGlobal", false);
    write_flag(out, 10, "IsNumberVisible", true);
    let _ = writeln!(out, "        </SymbolPinScalar>");
}

fn write_flag(out: &mut String, indent: usize, name: &str, value: bool) {
    let pad = " ".repeat(indent);
    let _ = writeln!(
        out,
        "{pad}<{name}>\n{pad}  <Defn val=\"{}\"/>\n{pad}</{name}>",
        u8::from(value)
    );
}

fn write_display_prop(out: &mut String, name: &str, x: i64, y: i64) {
    let _ = writeln!(
        out,
        "        <SymbolDisplayProp>\n          <Defn locX=\"{x}\" locY=\"{y}\" name=\"{name}\" rotation=\"0\" textJustification=\"0\"/>\n          <PropFont>\n            <Defn charset=\"0\" escapement=\"0\" height=\"-9\" italic=\"0\" name=\"\" orientation=\"0\" weight=\"400\" width=\"4\"/>\n          </PropFont>\n          <PropColor>\n            <Defn val=\"{SYMBOL_COLOR}\"/>\n          </PropColor>\n          <PropDispType>\n            <Defn ValueIfValueExist=\"0\" val=\"1\"/>\n          </PropDispType>\n        </SymbolDisplayProp>"
    );
}

fn write_rect(out: &mut String, layout: &CaptureLayout, rect: &KiRectangle) {
    let (ax, ay) = layout.point(rect.x1, rect.y1);
    let (bx, by) = layout.point(rect.x2, rect.y2);
    let (x1, x2) = (ax.min(bx), ax.max(bx));
    let (y1, y2) = (ay.min(by), ay.max(by));
    if x1 == x2 || y1 == y2 {
        write_line(out, layout, (x1, y1), (x2, y2));
        return;
    }
    layout.record(x1, y1);
    layout.record(x2, y2);
    // Body rectangles are left unfilled so pin names stay readable (Capture default).
    let _ = writeln!(
        out,
        "        <Rect>\n          <Defn fillStyle=\"1\" hatchStyle=\"0\" lineStyle=\"0\" lineWidth=\"0\" x1=\"{x1}\" x2=\"{x2}\" y1=\"{y1}\" y2=\"{y2}\"/>\n        </Rect>"
    );
}

fn write_line(out: &mut String, layout: &CaptureLayout, a: (i64, i64), b: (i64, i64)) {
    if a == b {
        return;
    }
    layout.record(a.0, a.1);
    layout.record(b.0, b.1);
    let _ = writeln!(
        out,
        "        <Line>\n          <Defn lineStyle=\"0\" lineWidth=\"0\" x1=\"{}\" x2=\"{}\" y1=\"{}\" y2=\"{}\"/>\n        </Line>",
        a.0, b.0, a.1, b.1
    );
}

fn write_polygon(out: &mut String, layout: &CaptureLayout, points: &[(i64, i64)], filled: bool) {
    let mut points: Vec<(i64, i64)> = dedup_points(points);
    if points.len() < 3 {
        if points.len() == 2 {
            write_line(out, layout, points[0], points[1]);
        }
        return;
    }
    // Capture closes polygons by repeating the first point.
    if points.first() != points.last() {
        points.push(points[0]);
    }
    let _ = writeln!(
        out,
        "        <Polygon>\n          <Defn fillStyle=\"{}\" hatchStyle=\"0\" lineStyle=\"0\" lineWidth=\"0\"/>",
        if filled { 0 } else { 1 }
    );
    for (x, y) in points {
        layout.record(x, y);
        let _ = writeln!(
            out,
            "          <PolygonPoint>\n            <Defn x=\"{x}\" y=\"{y}\"/>\n          </PolygonPoint>"
        );
    }
    let _ = writeln!(out, "        </Polygon>");
}

fn write_polyline_points(out: &mut String, layout: &CaptureLayout, points: &[(i64, i64)]) {
    let points = dedup_points(points);
    for pair in points.windows(2) {
        write_line(out, layout, pair[0], pair[1]);
    }
}

fn write_circle(out: &mut String, layout: &CaptureLayout, circle: &KiCircle) {
    // Native Capture ellipse (bounding box), as in olb.xsd; fillStyle 0 = solid, 1 = none.
    // Round the corner, then add the rounded diameter, so a circle keeps its size
    // (rounding both corners can shrink a small one by a whole unit).
    let diameter = (2.0 * circle.radius).round().max(1.0) as i64;
    let (x1, y1) = layout.point(circle.cx - circle.radius, circle.cy + circle.radius);
    let (x2, y2) = (x1 + diameter, y1 + diameter);
    // Keep tiny markers (e.g. pin-1 dots) visible after rounding to 0.01".
    let (x2, y2) = (x2.max(x1 + 1), y2.max(y1 + 1));
    layout.record(x1, y1);
    layout.record(x2, y2);
    let _ = writeln!(
        out,
        "        <Ellipse>\n          <Defn fillStyle=\"{}\" hatchStyle=\"0\" lineStyle=\"0\" lineWidth=\"0\" x1=\"{x1}\" x2=\"{x2}\" y1=\"{y1}\" y2=\"{y2}\"/>\n        </Ellipse>",
        if circle.fill { 0 } else { 1 }
    );
}

fn write_arc(out: &mut String, layout: &CaptureLayout, arc: &KiArc) {
    let start = (arc.start_x, arc.start_y);
    let mid = (arc.mid_x, arc.mid_y);
    let end = (arc.end_x, arc.end_y);
    let Some((cx, cy, radius)) = circumcircle(start, mid, end) else {
        let points = [start, mid, end].map(|(x, y)| layout.point(x, y));
        write_polyline_points(out, layout, &points);
        return;
    };

    let a0 = (start.1 - cy).atan2(start.0 - cx);
    let am = (mid.1 - cy).atan2(mid.0 - cx);
    let a1 = (end.1 - cy).atan2(end.0 - cx);
    let ccw = normalize_angle(am - a0) < normalize_angle(a1 - a0);
    let sweep = if ccw {
        normalize_angle(a1 - a0)
    } else {
        -normalize_angle(a0 - a1)
    };
    let segments = ((segments_for_radius(radius) as f64) * sweep.abs() / std::f64::consts::TAU)
        .ceil()
        .max(2.0) as usize;
    let points: Vec<(i64, i64)> = (0..=segments)
        .map(|index| {
            let angle = a0 + sweep * index as f64 / segments as f64;
            layout.point(cx + radius * angle.cos(), cy + radius * angle.sin())
        })
        .collect();
    // Arcs too small for whole Capture units stay line segments.
    if radius < 1.5 || sweep.abs() < 1e-3 {
        write_polyline_points(out, layout, &points);
        return;
    }
    for &(x, y) in &points {
        layout.record(x, y);
    }
    // Native Capture arc: the circle's bounding box plus start and end points; Capture
    // draws counter-clockwise on screen (decreasing angle with Y down) from start to
    // end, as its own Discrete.olb inductor does. Sweeps near a full turn are split.
    let pieces = if sweep.abs() > 1.5 * std::f64::consts::PI {
        2
    } else {
        1
    };
    // The bounding box is in whole units, so pick the representable circle that
    // follows the drawn arc best (rounding the box corners would squash and shift
    // small arcs such as inductor bumps).
    let samples: Vec<(f64, f64)> = (0..=8)
        .map(|i| {
            let angle = a0 + sweep * i as f64 / 8.0;
            layout.point_f(cx + radius * angle.cos(), cy + radius * angle.sin())
        })
        .collect();
    // The written end points are whole units and other lines meet them there: the
    // circle should pass through them.
    let ends = [layout.point(start.0, start.1), layout.point(end.0, end.1)]
        .map(|(x, y)| (x as f64, y as f64));
    let (fcx, fcy) = layout.point_f(cx, cy);
    let mut best = (f64::MAX, (fcx, fcy, radius));
    for half in [0.0, 0.5] {
        let near = |v: f64| (v - half).round() + half;
        for i in -2..=2 {
            for j in -2..=2 {
                for k in -2..=2 {
                    let (ccx, ccy, r) = (
                        near(fcx) + i as f64,
                        near(fcy) + j as f64,
                        near(radius) + k as f64,
                    );
                    if r < 1.0 {
                        continue;
                    }
                    let miss = |&(x, y): &(f64, f64)| ((x - ccx).hypot(y - ccy) - r).powi(2);
                    let err: f64 = samples.iter().map(miss).sum::<f64>()
                        + 4.0 * ends.iter().map(miss).sum::<f64>();
                    if err < best.0 {
                        best = (err, (ccx, ccy, r));
                    }
                }
            }
        }
    }
    let (bcx, bcy, br) = best.1;
    // Capture draws a native arc on its bounding-box circle; the lines that meet
    // the arc end on the whole-unit end points. When no representable circle
    // passes through them (small or elliptical corners, C141882's D-sub outline)
    // the arc would stop short of its lines: draw it as segments instead.
    let end_miss = ends
        .iter()
        .map(|&(x, y)| ((x - bcx).hypot(y - bcy) - br).abs())
        .fold(0.0, f64::max);
    if end_miss > 0.3 {
        write_polyline_points(out, layout, &points);
        return;
    }
    let (x1, y1) = ((bcx - br).round() as i64, (bcy - br).round() as i64);
    let (x2, y2) = ((bcx + br).round() as i64, (bcy + br).round() as i64);
    for piece in 0..pieces {
        let from = a0 + sweep * piece as f64 / pieces as f64;
        let to = a0 + sweep * (piece + 1) as f64 / pieces as f64;
        let at = |angle: f64| layout.point(cx + radius * angle.cos(), cy + radius * angle.sin());
        // Counter-clockwise in EasyEDA's Y-up frame is counter-clockwise on screen.
        let (first, last) = if sweep > 0.0 {
            (at(from), at(to))
        } else {
            (at(to), at(from))
        };
        let _ = writeln!(
            out,
            "        <Arc>\n          <Defn endX=\"{}\" endY=\"{}\" lineStyle=\"0\" lineWidth=\"0\" startX=\"{}\" startY=\"{}\" x1=\"{x1}\" x2=\"{x2}\" y1=\"{y1}\" y2=\"{y2}\"/>\n        </Arc>",
            last.0, last.1, first.0, first.1
        );
    }
}

fn write_polyline(out: &mut String, layout: &CaptureLayout, polyline: &KiPolyline) {
    let points: Vec<(i64, i64)> = polyline
        .points
        .iter()
        .map(|&(x, y)| layout.point(x, y))
        .collect();
    // A filled shape is closed whether or not its last point repeats the first
    // (EasyEDA's MOSFET arrows and diode triangles don't).
    if polyline.fill && dedup_points(&points).len() >= 3 {
        write_polygon(out, layout, &points, true);
    } else {
        write_polyline_points(out, layout, &points);
    }
}

fn write_comment_text(out: &mut String, layout: &CaptureLayout, text: &KiText) {
    let content = text.text.trim();
    if content.is_empty() {
        return;
    }
    // EasyEDA anchors text at its baseline; Capture at the top-left of the text box.
    let (x, baseline) = layout.point(text.x, text.y);
    let height = CAPTURE_GRID;
    let y = baseline - height;
    let width = (content.chars().count() as i64 * 5).max(5);
    layout.record(x, y);
    layout.record(x + width, baseline);
    let _ = writeln!(
        out,
        "        <CommentText>\n          <Defn locX=\"{x}\" locY=\"{y}\" name=\"{}\" textJustification=\"0\" x1=\"{x}\" x2=\"{}\" y1=\"{y}\" y2=\"{baseline}\"/>\n          <TextFont>\n            <Defn charset=\"0\" escapement=\"0\" height=\"-9\" italic=\"0\" name=\"Arial\" orientation=\"0\" weight=\"400\" width=\"4\"/>\n          </TextFont>\n        </CommentText>",
        xml_escape(content),
        x + width
    );
}

fn dedup_points(points: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(points.len());
    for &point in points {
        if out.last() != Some(&point) {
            out.push(point);
        }
    }
    out
}

fn segments_for_radius(radius: f64) -> usize {
    // Capture units are coarse (0.01"); more segments than this only adds rounding noise.
    (radius.abs() * 2.0).clamp(8.0, 36.0) as usize
}

fn circumcircle(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> Option<(f64, f64, f64)> {
    let d = 2.0 * (a.0 * (b.1 - c.1) + b.0 * (c.1 - a.1) + c.0 * (a.1 - b.1));
    if d.abs() < 1e-9 {
        return None;
    }
    let a2 = a.0 * a.0 + a.1 * a.1;
    let b2 = b.0 * b.0 + b.1 * b.1;
    let c2 = c.0 * c.0 + c.1 * c.1;
    let ux = (a2 * (b.1 - c.1) + b2 * (c.1 - a.1) + c2 * (a.1 - b.1)) / d;
    let uy = (a2 * (c.0 - b.0) + b2 * (a.0 - c.0) + c2 * (b.0 - a.0)) / d;
    let radius = ((a.0 - ux).powi(2) + (a.1 - uy).powi(2)).sqrt();
    Some((ux, uy, radius))
}

fn normalize_angle(angle: f64) -> f64 {
    angle.rem_euclid(std::f64::consts::TAU)
}

/// Nearest multiple of `grid`, halves rounding up, so pins half a grid off all move
/// the same way and keep their spacing.
fn snap(value: f64, grid: f64) -> f64 {
    (value / grid + 0.5 + 1e-9).floor() * grid
}

#[derive(Default)]
struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    any: bool,
}

impl Bounds {
    fn add(&mut self, x: f64, y: f64) {
        if self.any {
            self.min_x = self.min_x.min(x);
            self.min_y = self.min_y.min(y);
            self.max_x = self.max_x.max(x);
            self.max_y = self.max_y.max(y);
        } else {
            *self = Bounds {
                min_x: x,
                min_y: y,
                max_x: x,
                max_y: y,
                any: true,
            };
        }
    }

    fn get(&self) -> Option<(f64, f64, f64, f64)> {
        self.any
            .then_some((self.min_x, self.min_y, self.max_x, self.max_y))
    }
}

pub(crate) fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters are not allowed in XML 1.0 attributes.
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `DefaultValues` block copied from Capture 17.2's own Library XML exports.
fn default_values_xml() -> String {
    let mut xml = String::from("  <DefaultValues>\n    <Defn/>\n");
    for index in 0..24 {
        let (height, width) = if matches!(index, 3 | 4 | 17..=23) {
            ("8", "0")
        } else {
            ("-9", if index == 13 { "5" } else { "4" })
        };
        let name = if index == 13 { "Courier New" } else { "Arial" };
        let _ = writeln!(
            xml,
            "    <DefaultFont>\n      <Defn charset=\"0\" escapement=\"0\" height=\"{height}\" index=\"{index}\" italic=\"0\" name=\"{name}\" orientation=\"0\" weight=\"400\" width=\"{width}\"/>\n    </DefaultFont>"
        );
    }
    xml.push_str("    <DefaultPageRec>\n      <Defn ANSIGridRefs=\"1\" BorderDisplayed=\"1\" BorderPrinted=\"1\" GridRefDisplayed=\"1\" GridRefPrinted=\"1\" HorizontalLabelCount=\"5\" HorizontalLabelIsAscending=\"0\" HorizontalLabelIsChar=\"0\" HorizontalLabelWidth=\"2540\" IsMetric=\"1\" PinToPin=\"2540\" TitleBlockDisplayed=\"1\" TitleBlockPrinted=\"1\" VerticalLabelCount=\"4\" VerticalLabelIsAscending=\"0\" VerticalLabelIsChar=\"1\" VerticalLabelWidth=\"2540\"/>\n    </DefaultPageRec>\n");
    xml.push_str("    <DefaultPlacedInstIsPrimitive>\n      <Defn val=\"0\"/>\n    </DefaultPlacedInstIsPrimitive>\n");
    xml.push_str("    <DefaultDrawnInstIsPrimitive>\n      <Defn val=\"0\"/>\n    </DefaultDrawnInstIsPrimitive>\n");
    let fields = [
        "1ST PART FIELD",
        "2ND PART FIELD",
        "3RD PART FIELD",
        "4TH PART FIELD",
        "5TH PART FIELD",
        "6TH PART FIELD",
        "7TH PART FIELD",
        "PCB Footprint",
    ];
    for (index, field) in fields.iter().enumerate() {
        let _ = writeln!(
            xml,
            "    <DefaultPartFieldMapping>\n      <Defn index=\"{}\" val=\"{field}\"/>\n    </DefaultPartFieldMapping>",
            index + 1
        );
    }
    xml.push_str("  </DefaultValues>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(xml: &str, key: &str) -> Vec<f64> {
        xml.match_indices(&format!(" {key}=\""))
            .filter_map(|(at, m)| {
                let rest = &xml[at + m.len()..];
                rest[..rest.find('"')?].parse().ok()
            })
            .collect()
    }

    #[test]
    fn elliptical_corner_meets_its_lines() {
        // C141882's D-sub corner "M 380.0269 346.6524 A 4 3 0 0 0 385.4817 349.7866",
        // its lines ending at (380, 347) and (385, 350).
        let conv = crate::kicad::converter::Converter::new(crate::cli::KicadVersion::V6);
        let [s, m, e] = conv
            .svg_arc_points(
                (380.0269, 346.6524),
                (385.4817, 349.7866),
                (4.0, 3.0),
                0.0,
                false,
                false,
            )
            .unwrap();
        // Symbol geometry is Y-up.
        let arc = KiArc {
            start_x: s.0,
            start_y: -s.1,
            mid_x: m.0,
            mid_y: -m.1,
            end_x: e.0,
            end_y: -e.1,
            stroke_width: 1.0,
        };
        let layout = CaptureLayout {
            dx: 0.0,
            dy: 0.0,
            graphics: Cell::new(IntBox::empty()),
        };
        let mut xml = String::new();
        write_arc(&mut xml, &layout, &arc);
        let ends = [(380.0, 347.0), (385.0, 350.0)];
        if xml.contains("<Arc>") {
            let (x1, x2) = (numbers(&xml, "x1")[0], numbers(&xml, "x2")[0]);
            let (y1, y2) = (numbers(&xml, "y1")[0], numbers(&xml, "y2")[0]);
            let (cx, cy, r) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0, (x2 - x1) / 2.0);
            for (x, y) in ends {
                let miss = ((x - cx).hypot(y - cy) - r).abs();
                assert!(
                    miss <= 0.3,
                    "arc misses its end ({x}, {y}) by {miss}: {xml}"
                );
            }
        } else {
            let (xs, ys) = (numbers(&xml, "x1"), numbers(&xml, "y1"));
            let (xe, ye) = (numbers(&xml, "x2"), numbers(&xml, "y2"));
            let mut points: Vec<(f64, f64)> = xs.into_iter().zip(ys).collect();
            points.extend(xe.into_iter().zip(ye));
            for end in ends {
                assert!(points.contains(&end), "no segment ends at {end:?}: {xml}");
            }
        }
    }

    fn pin(number: &str, name: &str, y: f64, pin_type: PinType) -> KiPin {
        KiPin {
            number: number.to_string(),
            name: name.to_string(),
            pin_type,
            style: PinStyle::Line,
            pos_x: -10.0,
            pos_y: y,
            rotation: 180,
            length: 10.0,
        }
    }

    fn part(units: Vec<Vec<KiPin>>) -> KiSymbol {
        let body = KiRectangle {
            x1: 0.0,
            y1: 10.0,
            x2: 40.0,
            y2: -60.0,
            stroke_width: 1.0,
            fill: false,
        };
        let mut units: Vec<KiSymbolUnit> = units
            .into_iter()
            .map(|pins| KiSymbolUnit {
                pins,
                rectangles: vec![body.clone()],
                ..KiSymbolUnit::default()
            })
            .collect();
        let single = if units.len() == 1 { units.pop() } else { None }.unwrap_or_default();
        KiSymbol {
            name: "T".to_string(),
            reference: "U?".to_string(),
            value: "T".to_string(),
            description: String::new(),
            footprint: String::new(),
            datasheet: String::new(),
            manufacturer: String::new(),
            lcsc_id: String::new(),
            jlc_id: String::new(),
            extra_properties: Vec::new(),
            units,
            pins: single.pins,
            rectangles: single.rectangles,
            circles: Vec::new(),
            arcs: Vec::new(),
            polylines: Vec::new(),
            texts: Vec::new(),
        }
    }

    /// (number, name) of every pin of the part, in order.
    fn pins_of(xml: &str) -> Vec<(String, String)> {
        let attr = |line: &str, key: &str| {
            let start = line.find(&format!("{key}=\"")).unwrap() + key.len() + 2;
            line[start..start + line[start..].find('"').unwrap()].to_string()
        };
        let names = xml
            .lines()
            .filter(|line| line.contains("<Defn hotptX="))
            .map(|line| attr(line, "name"));
        let numbers = xml
            .lines()
            .filter(|line| line.contains("<Defn number="))
            .map(|line| attr(line, "number"));
        numbers.zip(names).collect()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn build(symbol: &KiSymbol, footprint: Option<&[&str]>) -> CapturePart {
        let footprint = footprint.map(strings);
        build_capture_part_for(
            symbol,
            "T",
            "t",
            PinLabels::default(),
            footprint.as_deref(),
            SymbolStyle::AsDrawn,
        )
    }

    fn assert_netlistable(part: &CapturePart) {
        let pins = pins_of(&part.xml);
        let mut numbers: Vec<&String> = pins.iter().map(|(number, _)| number).collect();
        let count = numbers.len();
        numbers.sort();
        numbers.dedup();
        assert_eq!(numbers.len(), count, "pin numbers repeat: {pins:?}");
    }

    #[test]
    fn pin_numbers_are_unique_across_sections() {
        // Supply pins repeated on both sub-parts, as EasyEDA draws them.
        let symbol = part(vec![
            vec![
                pin("1", "OUTA", 0.0, PinType::Output),
                pin("8", "VCC", -10.0, PinType::PowerIn),
                pin("4", "GND", -20.0, PinType::PowerIn),
            ],
            vec![
                pin("7", "OUTB", 0.0, PinType::Output),
                pin("8", "VCC", -10.0, PinType::PowerIn),
                pin("4", "GND", -20.0, PinType::PowerIn),
            ],
        ]);
        for footprint in [None, Some(&["1", "4", "7", "8"][..])] {
            let built = build(&symbol, footprint);
            assert_netlistable(&built);
            let numbers: Vec<String> = pins_of(&built.xml).into_iter().map(|p| p.0).collect();
            assert_eq!(numbers, strings(&["1", "8", "4", "7"]));
            assert!(
                built
                    .warnings
                    .iter()
                    .any(|w| w.contains("more than one section"))
            );
            assert!(!built.xml.contains("name=\"NC\""));
        }
    }

    #[test]
    fn duplicate_pin_names_are_made_unique_unless_power() {
        let symbol = part(vec![vec![
            pin("A4", "VBUS", 0.0, PinType::Passive),
            pin("B4", "VBUS", -10.0, PinType::Passive),
            pin("A1", "GND", -20.0, PinType::PowerIn),
            pin("B1", "GND", -30.0, PinType::PowerIn),
            pin("5", "NC", -40.0, PinType::Passive),
            pin("6", "nc", -50.0, PinType::NoConnect),
            pin("7", "NC_2", -60.0, PinType::Passive),
        ]]);
        let built = build(&symbol, None);
        let names: Vec<String> = pins_of(&built.xml).into_iter().map(|p| p.1).collect();
        assert_eq!(
            names,
            strings(&["VBUS", "VBUS_2", "GND", "GND", "NC", "nc_3", "NC_2"])
        );
        assert!(
            built
                .warnings
                .iter()
                .any(|w| w.contains("duplicate pin names"))
        );
    }

    #[test]
    fn pads_sharing_a_number_without_symbol_pins_become_no_connects() {
        // MIC4013: one symbol pin 2, four ground pads numbered 2.
        let symbol = part(vec![vec![
            pin("1", "+", 0.0, PinType::Passive),
            pin("2", "-", -10.0, PinType::Passive),
        ]]);
        let built = build(&symbol, Some(&["1", "2", "2_2", "2_3", "2_4"]));
        assert_netlistable(&built);
        assert!(
            built
                .xml
                .contains("<Defn name=\"NC\" val=\"2_2,2_3,2_4\"/>")
        );
        assert!(built.warnings.iter().any(|w| w.contains("NC property")));
        // A footprint that matches adds nothing.
        let built = build(&symbol, Some(&["1", "2"]));
        assert!(!built.xml.contains("name=\"NC\""));
        assert!(built.warnings.is_empty(), "{:?}", built.warnings);
    }

    #[test]
    fn repeated_symbol_pins_follow_the_footprint() {
        // Switch drawn with four legs numbered 1, 1, 2, 2.
        let symbol = part(vec![vec![
            pin("1", "1", 0.0, PinType::Passive),
            pin("1", "1", -10.0, PinType::Passive),
            pin("2", "2", -20.0, PinType::Passive),
            pin("2", "2", -30.0, PinType::Passive),
        ]]);
        // Four pads: every leg keeps its pin, numbered like the pads.
        let built = build(&symbol, Some(&["1", "1_2", "2", "2_2"]));
        assert_netlistable(&built);
        assert_eq!(
            pins_of(&built.xml),
            vec![
                ("1".to_string(), "1".to_string()),
                ("1_2".to_string(), "1_2".to_string()),
                ("2".to_string(), "2".to_string()),
                ("2_2".to_string(), "2_2".to_string()),
            ]
        );
        assert!(!built.xml.contains("name=\"NC\""));
        // Two pads: the second drawing of each pin goes.
        let built = build(&symbol, Some(&["1", "2"]));
        let numbers: Vec<String> = pins_of(&built.xml).into_iter().map(|p| p.0).collect();
        assert_eq!(numbers, strings(&["1", "2"]));
        assert!(built.warnings.iter().any(|w| w.contains("removed")));
    }

    #[test]
    fn pin_numbers_that_disagree_are_reported_not_guessed() {
        // Both pins numbered 1, pads 1 and 2: which pin is pad 2 is not known.
        let symbol = part(vec![vec![
            pin("1", "A", 0.0, PinType::Passive),
            pin("1", "K", -10.0, PinType::Passive),
        ]]);
        let built = build(&symbol, Some(&["1", "2"]));
        assert_netlistable(&built);
        assert_eq!(pins_of(&built.xml).len(), 2);
        assert!(!built.xml.contains("name=\"NC\""));
        assert!(built.warnings.iter().any(|w| w.contains("fix by hand")));
        // A symbol pin the footprint lacks is reported the same way.
        let symbol = part(vec![vec![
            pin("1", "A", 0.0, PinType::Passive),
            pin("EP", "EP", -10.0, PinType::Passive),
        ]]);
        let built = build(&symbol, Some(&["1", "9"]));
        assert!(!built.xml.contains("name=\"NC\""));
        assert!(built.warnings.iter().any(|w| w.contains("fix by hand")));
    }

    #[test]
    fn resistors_use_the_library_standard_symbol() {
        // EasyEDA's box resistor, pins named and numbered 2 then 1.
        let mut symbol = part(vec![vec![
            pin("2", "2", 0.0, PinType::Passive),
            pin("1", "1", -10.0, PinType::Passive),
        ]]);
        symbol.reference = "R".to_string();
        symbol.value = "10k".to_string();
        let labels = PinLabels::default();
        let footprint = strings(&["1", "2"]);
        let built = build_capture_part_for(
            &symbol,
            "R_X",
            "r0603",
            labels,
            Some(&footprint),
            SymbolStyle::Resistor,
        );
        let xml = &built.xml;
        assert!(built.warnings.is_empty(), "{:?}", built.warnings);
        assert_eq!(xml.matches("<Line>").count(), 7);
        assert_eq!(xml.matches("<Rect>").count(), 0);
        assert!(xml.contains("lineWidth=\"3\" x1=\"28\" x2=\"30\" y1=\"15\" y2=\"10\""));
        assert!(xml.contains("lineWidth=\"3\" x1=\"0\" x2=\"3\" y1=\"10\" y2=\"5\""));
        assert!(xml.contains("<Defn x1=\"0\" x2=\"30\" y1=\"0\" y2=\"20\"/>"));
        assert!(xml.contains(
            "hotptX=\"40\" hotptY=\"10\" name=\"2\" position=\"0\" startX=\"30\" startY=\"10\" type=\"4\""
        ));
        assert!(xml.contains(
            "hotptX=\"-10\" hotptY=\"10\" name=\"1\" position=\"1\" startX=\"0\" startY=\"10\" type=\"4\""
        ));
        assert_eq!(
            pins_of(xml),
            vec![
                ("2".to_string(), "2".to_string()),
                ("1".to_string(), "1".to_string())
            ]
        );
        assert!(xml.contains("locX=\"0\" locY=\"-4\" name=\"Part Reference\""));
        assert!(xml.contains("locX=\"15\" locY=\"16\" name=\"Value\""));
        assert!(xml.contains("<IsPinNumbersVisible>\n          <Defn val=\"0\"/>"));
        assert!(xml.contains("<IsPinNamesVisible>\n          <Defn val=\"0\"/>"));
        assert!(xml.contains("<Defn name=\"10k\"/>"));

        // A resistor network keeps its own drawing.
        let network = part(vec![vec![
            pin("1", "1", 0.0, PinType::Passive),
            pin("2", "2", -10.0, PinType::Passive),
            pin("3", "3", -20.0, PinType::Passive),
        ]]);
        let built =
            build_capture_part_for(&network, "RN", "x", labels, None, SymbolStyle::Resistor);
        assert_eq!(built.xml.matches("<Rect>").count(), 1);
        assert_eq!(pins_of(&built.xml).len(), 3);
    }

    #[test]
    fn capacitors_and_leds_use_the_library_standard_symbols() {
        let labels = PinLabels::default();
        let two = strings(&["1", "2"]);
        let cap = part(vec![vec![
            pin("1", "1", 0.0, PinType::Passive),
            pin("2", "2", -10.0, PinType::Passive),
        ]]);
        let built = build_capture_part_for(
            &cap,
            "C_X",
            "c0603",
            labels,
            Some(&two),
            SymbolStyle::Capacitor,
        );
        let xml = &built.xml;
        assert!(built.warnings.is_empty(), "{:?}", built.warnings);
        assert_eq!(xml.matches("<Line>").count(), 4);
        assert_eq!(xml.matches("<Rect>").count(), 0);
        assert!(xml.contains("lineWidth=\"0\" x1=\"8\" x2=\"8\" y1=\"18\" y2=\"2\""));
        assert!(xml.contains("<Defn x1=\"0\" x2=\"20\" y1=\"0\" y2=\"20\"/>"));
        assert!(
            xml.contains("hotptX=\"-10\" hotptY=\"10\" name=\"1\" position=\"0\" startX=\"0\"")
        );
        assert!(
            xml.contains("hotptX=\"30\" hotptY=\"10\" name=\"2\" position=\"1\" startX=\"20\"")
        );
        assert!(xml.contains("locX=\"-3\" locY=\"-9\" name=\"Part Reference\""));
        assert!(xml.contains("locX=\"7\" locY=\"20\" name=\"Value\""));

        // An LED numbered cathode-first: the anode goes left and keeps its number.
        let led = part(vec![vec![
            pin("1", "K", 0.0, PinType::Passive),
            pin("2", "A", -10.0, PinType::Passive),
        ]]);
        let built = build_capture_part_for(
            &led,
            "LED_X",
            "led0603",
            labels,
            Some(&two),
            SymbolStyle::Led,
        );
        let xml = &built.xml;
        assert!(built.warnings.is_empty(), "{:?}", built.warnings);
        assert_eq!(xml.matches("<Polygon>").count(), 3);
        assert_eq!(xml.matches("<Line>").count(), 5);
        assert!(xml.contains("<Defn x1=\"0\" x2=\"40\" y1=\"0\" y2=\"20\"/>"));
        assert!(xml.contains("hotptX=\"-10\" hotptY=\"10\" name=\"ANODE\" position=\"0\""));
        assert!(xml.contains("hotptX=\"50\" hotptY=\"10\" name=\"CATHODE\" position=\"1\""));
        assert_eq!(
            pins_of(xml),
            vec![
                ("2".to_string(), "ANODE".to_string()),
                ("1".to_string(), "CATHODE".to_string())
            ]
        );

        // Pin names that do not give the polarity: nothing is guessed.
        let unknown = part(vec![vec![
            pin("1", "1", 0.0, PinType::Passive),
            pin("2", "2", -10.0, PinType::Passive),
        ]]);
        let built =
            build_capture_part_for(&unknown, "LED_Y", "led0603", labels, None, SymbolStyle::Led);
        assert_eq!(built.xml.matches("<Rect>").count(), 1);
        assert!(built.warnings.iter().any(|w| w.contains("anode")));
    }
}
