use crate::cadence::allegro::{allegro_identifier, build_allegro_footprint, footprint_name_for};
use crate::cadence::capture::{
    CAPTURE_GRID, build_capture_part, capture_identifier, render_library_xml,
};
use crate::kicad::footprint::{
    Drill, KiArc as FpArc, KiCircle as FpCircle, KiFootprint, KiLine, KiPad, PadShape, PadType,
};
use crate::kicad::symbol::{
    KiCircle, KiPin, KiPolyline, KiRectangle, KiSymbol, KiSymbolUnit, PinStyle, PinType,
};

fn pin(number: &str, name: &str, x: f64, y: f64, rotation: i32, pin_type: PinType) -> KiPin {
    KiPin {
        number: number.to_string(),
        name: name.to_string(),
        pin_type,
        style: PinStyle::Line,
        pos_x: x,
        pos_y: y,
        rotation,
        length: 10.0,
    }
}

/// Op-amp style symbol in the shared model (EasyEDA px, Y up), body 40x40.
pub(crate) fn sample_symbol() -> KiSymbol {
    KiSymbol {
        name: "LM321_C7950".to_string(),
        reference: "U?".to_string(),
        value: "LM321 <op-amp> & \"rail\"".to_string(),
        description: "Single op-amp".to_string(),
        footprint: String::new(),
        datasheet: "https://example.test/ds?a=1&b=2".to_string(),
        manufacturer: "TI".to_string(),
        lcsc_id: "C7950".to_string(),
        jlc_id: String::new(),
        extra_properties: Vec::new(),
        units: Vec::new(),
        pins: vec![
            // Left side pins point right (KiCad orientation 0 => EasyEDA rotation 180).
            pin("3", "+IN", -10.0, 10.0, 180, PinType::Input),
            pin("4", "-IN", -10.0, -10.0, 180, PinType::Input),
            // Right side pin.
            pin("1", "OUT", 50.0, 0.0, 0, PinType::Output),
            // Top / bottom power pins (KiCad orientation 270 / 90 => EasyEDA 90 / 270).
            pin("5", "V+", 20.0, 30.0, 90, PinType::PowerIn),
            pin("2", "V-", 20.0, -30.0, 270, PinType::PowerIn),
        ],
        rectangles: vec![KiRectangle {
            x1: 0.0,
            y1: 20.0,
            x2: 40.0,
            y2: -20.0,
            stroke_width: 1.0,
            fill: true,
        }],
        circles: vec![KiCircle {
            cx: 35.0,
            cy: 0.0,
            radius: 2.0,
            stroke_width: 1.0,
            fill: false,
        }],
        arcs: Vec::new(),
        polylines: vec![KiPolyline {
            points: vec![(5.0, 15.0), (30.0, 0.0), (5.0, -15.0), (5.0, 15.0)],
            stroke_width: 1.0,
            fill: true,
        }],
        texts: Vec::new(),
    }
}

fn attr(xml: &str, element_start: usize, name: &str) -> String {
    let rest = &xml[element_start..];
    let key = format!(" {name}=\"");
    let start = rest.find(&key).expect("attribute present") + key.len();
    let end = rest[start..].find('"').unwrap() + start;
    rest[start..end].to_string()
}

#[test]
fn capture_pins_land_on_grid_and_point_away_from_body() {
    let part = build_capture_part(&sample_symbol(), "LM321_C7950", "c7950_lm321");
    let xml = &part.xml;
    let mut count = 0;
    for (index, _) in xml.match_indices("<SymbolPinScalar>") {
        count += 1;
        let hx: i64 = attr(xml, index, "hotptX").parse().unwrap();
        let hy: i64 = attr(xml, index, "hotptY").parse().unwrap();
        let sx: i64 = attr(xml, index, "startX").parse().unwrap();
        let sy: i64 = attr(xml, index, "startY").parse().unwrap();
        assert_eq!(hx % CAPTURE_GRID, 0, "hotptX on grid");
        assert_eq!(hy % CAPTURE_GRID, 0, "hotptY on grid");
        assert_eq!((hx - sx).abs() + (hy - sy).abs(), 10, "pin length kept");
        match attr(xml, index, "name").as_str() {
            "+IN" | "-IN" => assert!(sx > hx, "left pins extend right into the body"),
            "OUT" => assert!(sx < hx, "right pin extends left into the body"),
            // Capture Y grows downwards: V+ is on top so its body end is below it.
            "V+" => assert!(sy > hy),
            "V-" => assert!(sy < hy),
            other => panic!("unexpected pin {other}"),
        }
    }
    assert_eq!(count, 5);
    assert!(part.warnings.is_empty(), "{:?}", part.warnings);
}

#[test]
fn capture_part_has_capture_structure_and_metadata() {
    let part = build_capture_part(&sample_symbol(), "LM321_C7950", "c7950_lm321");
    let xml = &part.xml;
    assert!(xml.contains("refdesPrefix=\"U\""));
    assert!(xml.contains("pcbFootprint=\"c7950_lm321\""));
    assert!(xml.contains("<Defn name=\"LM321 &lt;op-amp&gt; &amp; &quot;rail&quot;\"/>"));
    assert!(xml.contains("val=\"https://example.test/ds?a=1&amp;b=2\""));
    assert!(xml.contains("<Defn name=\"LCSC Part\" val=\"C7950\"/>"));
    // Pin types: input 0, output 2, power 7.
    assert!(xml.contains("name=\"+IN\" position=\"0\""));
    assert!(xml.contains("type=\"7\""));
    assert!(xml.contains("type=\"2\""));
    // Physical pin numbers map positions to package pins.
    assert!(xml.contains("<Defn number=\"3\" position=\"0\"/>"));
    assert!(xml.contains("<Defn number=\"2\" position=\"4\"/>"));
    // Body rectangle unfilled, triangle polygon filled.
    assert!(xml.contains("<Rect>\n          <Defn fillStyle=\"1\""));
    assert!(xml.contains("<Polygon>\n          <Defn fillStyle=\"0\""));
    // Order inside NormalView follows Capture's own exports.
    let order = [
        "<SymbolDisplayProp>",
        "<SymbolUserProp>",
        "<SymbolColor>",
        "<SymbolBBox>",
        "<IsPinNumbersVisible>",
        "<PartValue>",
        "<Reference>",
        "<Rect>",
        "<SymbolPinScalar>",
        "</NormalView>",
        "<PhysicalPart>",
    ];
    let positions: Vec<usize> = order.iter().map(|tag| xml.find(tag).unwrap()).collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn capture_renames_duplicate_pin_numbers() {
    let mut symbol = sample_symbol();
    symbol.pins[1].number = "3".to_string();
    let part = build_capture_part(&symbol, "X", "x");
    assert!(part.xml.contains("<Defn number=\"3_2\""));
    assert!(
        part.warnings
            .iter()
            .any(|w| w.contains("duplicate pin number 3"))
    );
}

#[test]
fn sub_parts_become_sections_of_a_heterogeneous_package() {
    let mut symbol = sample_symbol();
    let unit = KiSymbolUnit {
        pins: symbol.pins.clone(),
        rectangles: symbol.rectangles.clone(),
        ..KiSymbolUnit::default()
    };
    let mut second = unit.clone();
    for pin in &mut second.pins {
        pin.number = format!("{}{}", pin.number, 0);
    }
    symbol.units = vec![unit, second];
    symbol.pins.clear();
    symbol.rectangles.clear();
    symbol.circles.clear();
    symbol.polylines.clear();

    let part = build_capture_part(&symbol, "DUAL", "dual");
    let xml = &part.xml;
    // As Capture stores MAX628 in MiscPower.olb: one LibPart per section, named
    // after the package plus the section letter.
    assert!(xml.contains("isHomogeneous=\"0\""));
    assert_eq!(xml.matches("<LibPart>").count(), 2);
    assert!(xml.contains("<Defn CellName=\"DUALA\"/>"));
    assert!(xml.contains("<Defn CellName=\"DUALB\"/>"));
    assert_eq!(xml.matches("<PhysicalPart>").count(), 2);
    assert_eq!(xml.matches("<SymbolPinScalar>").count(), 10);
    // Each section is drawn on its own, at the origin, with its own pin numbers.
    let sections: Vec<&str> = xml.split("<LibPart>").skip(1).collect();
    for section in &sections {
        assert_eq!(section.matches("<Rect>").count(), 1);
        assert_capture_body_rules(&format!("<LibPart>{section}"));
    }
    assert!(sections[0].contains("number=\"1\""));
    assert!(sections[1].contains("number=\"10\""));
    assert!(!sections[1].contains("number=\"1\" "));
    // Pins never share a connection point.
    for section in &sections {
        let mut hot: Vec<(i64, i64)> = pin_points(section)
            .into_iter()
            .map(|(_, x, y, _, _)| (x, y))
            .collect();
        let count = hot.len();
        hot.sort();
        hot.dedup();
        assert_eq!(hot.len(), count);
    }
}

#[test]
fn single_symbols_stay_homogeneous() {
    let part = build_capture_part(&sample_symbol(), "LM321_C7950", "c7950_lm321");
    assert!(part.xml.contains("isHomogeneous=\"1\""));
    assert_eq!(part.xml.matches("<LibPart>").count(), 1);
    assert!(part.xml.contains("<Defn CellName=\"LM321_C7950\"/>"));
}

#[test]
fn library_xml_wraps_packages() {
    let part = build_capture_part(&sample_symbol(), "LM321_C7950", "c7950_lm321");
    let xml = render_library_xml("seex.olb", &[part.xml.clone(), part.xml]);
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\""));
    assert_eq!(xml.matches("<Package>").count(), 2);
    assert_eq!(xml.matches("<DefaultFont>").count(), 24);
    assert!(xml.trim_end().ends_with("</Lib>"));
}

#[test]
fn identifiers_are_tool_safe() {
    assert_eq!(
        capture_identifier("STM32F103C8T6 (LQFP-48)"),
        "STM32F103C8T6_LQFP-48"
    );
    assert_eq!(capture_identifier("中文"), "PART");
    assert_eq!(allegro_identifier("SOP-8_L4.9", 31), "sop-8_l4_9");
    let long = footprint_name_for("C2040", "RP2040 very long package title that keeps going");
    assert!(long.len() <= 31);
    assert!(long.starts_with("c2040_"));
}

fn smd_pad(number: &str, x: f64, y: f64, w: f64, h: f64, rotation: f64) -> KiPad {
    KiPad {
        number: number.to_string(),
        pad_type: PadType::Smd,
        shape: PadShape::Rect,
        pos_x: x,
        pos_y: y,
        size_x: w,
        size_y: h,
        rotation,
        layers: vec!["F.Cu".into(), "F.Paste".into(), "F.Mask".into()],
        drill: None,
        polygon: None,
    }
}

/// SOIC-like footprint with every pad flavour the converter can emit (EasyEDA px, Y down).
pub(crate) fn sample_footprint() -> KiFootprint {
    let mut pads = vec![
        smd_pad("1", -10.0, -15.0, 6.0, 2.4, 0.0),
        smd_pad("2", -10.0, 15.0, 6.0, 2.4, 0.0),
        smd_pad("2", 10.0, 15.0, 6.0, 2.4, 90.0),
    ];
    pads.push(KiPad {
        number: "3".into(),
        pad_type: PadType::ThroughHole,
        shape: PadShape::Oval,
        pos_x: 20.0,
        pos_y: 0.0,
        size_x: 8.0,
        size_y: 5.0,
        rotation: 0.0,
        layers: vec!["*.Cu".into(), "*.Mask".into()],
        drill: Some(Drill {
            diameter: 5.0,
            width: Some(3.0),
            offset_x: 0.0,
            offset_y: 0.0,
        }),
        polygon: None,
    });
    pads.push(KiPad {
        number: "4".into(),
        pad_type: PadType::ThroughHole,
        shape: PadShape::Circle,
        pos_x: 30.0,
        pos_y: 0.0,
        size_x: 6.0,
        size_y: 6.0,
        rotation: 0.0,
        layers: vec!["*.Cu".into(), "*.Mask".into()],
        drill: Some(Drill {
            diameter: 4.0,
            width: None,
            offset_x: 0.0,
            offset_y: 0.0,
        }),
        polygon: None,
    });
    pads.push(KiPad {
        number: "EP".into(),
        pad_type: PadType::Smd,
        shape: PadShape::Custom,
        pos_x: 0.0,
        pos_y: 0.0,
        size_x: 0.01,
        size_y: 0.01,
        rotation: 0.0,
        layers: vec!["F.Cu".into(), "F.Paste".into(), "F.Mask".into()],
        drill: None,
        polygon: Some(
            "\n\t\t(primitives \n\t\t\t(gr_poly \n\t\t\t\t(pts (xy -1.00 -0.50) (xy 1.00 -0.50) (xy 1.00 0.50) (xy -1.00 0.50)\n\t\t\t\t) \n\t\t\t\t(width 0.1) \n\t\t\t)\n\t\t)\n\t"
                .into(),
        ),
    });
    // Via (unnumbered plated) and a mounting hole (NPTH).
    pads.push(KiPad {
        number: String::new(),
        pad_type: PadType::ThroughHole,
        shape: PadShape::Circle,
        pos_x: 0.0,
        pos_y: 0.0,
        size_x: 2.4,
        size_y: 2.4,
        rotation: 0.0,
        layers: vec!["*.Cu".into(), "*.Mask".into()],
        drill: Some(Drill {
            diameter: 1.2,
            width: None,
            offset_x: 0.0,
            offset_y: 0.0,
        }),
        polygon: None,
    });
    pads.push(KiPad {
        number: String::new(),
        pad_type: PadType::NpThroughHole,
        shape: PadShape::Circle,
        pos_x: -30.0,
        pos_y: 0.0,
        size_x: 12.0,
        size_y: 12.0,
        rotation: 0.0,
        layers: vec!["*.Cu".into(), "*.Mask".into()],
        drill: Some(Drill {
            diameter: 12.0,
            width: None,
            offset_x: 0.0,
            offset_y: 0.0,
        }),
        polygon: None,
    });

    let line = |x1: f64, y1: f64, x2: f64, y2: f64, layer: &str| KiLine {
        start_x: x1,
        start_y: y1,
        end_x: x2,
        end_y: y2,
        width: 0.6,
        layer: layer.into(),
    };
    KiFootprint {
        name: "test".into(),
        pads,
        tracks: Vec::new(),
        circles: vec![FpCircle {
            center_x: -14.0,
            center_y: -20.0,
            end_x: -13.0,
            end_y: -20.0,
            width: 0.2,
            layer: "F.SilkS".into(),
            fill: true,
        }],
        arcs: vec![FpArc {
            start_x: -5.0,
            start_y: -20.0,
            mid_x: 0.0,
            mid_y: -15.0,
            end_x: 5.0,
            end_y: -20.0,
            width: 0.6,
            layer: "F.SilkS".into(),
        }],
        texts: Vec::new(),
        lines: vec![
            line(-20.0, -20.0, 20.0, -20.0, "F.SilkS"),
            line(-20.0, 20.0, 20.0, 20.0, "F.Fab"),
            line(-40.0, -25.0, 40.0, -25.0, "F.CrtYd"),
            line(40.0, -25.0, 40.0, 25.0, "F.CrtYd"),
            line(40.0, 25.0, -40.0, 25.0, "F.CrtYd"),
            line(-40.0, 25.0, -40.0, -25.0, "F.CrtYd"),
            line(0.0, 0.0, 5.0, 5.0, "Cmts.User"),
        ],
        model_3d: None,
    }
}

#[test]
fn allegro_script_creates_shared_padstacks_and_pins() {
    let fp = build_allegro_footprint(&sample_footprint(), "c1_test", "U?");
    let script = &fp.script;

    // 6 x 2.4 px = 1.524 x 0.6096 mm -> one shared SMD padstack for pads 1 and both 2s.
    assert!(
        fp.padstacks.contains(&"sx_sr152x61".to_string()),
        "{:?}",
        fp.padstacks
    );
    assert_eq!(script.matches("seex_padstack(\"sx_sr152x61\"").count(), 1);
    // Duplicate pad number renamed, rotation preserved.
    assert!(script.contains("seex_pin(\"sx_sr152x61\" \"2_2\" 2.5400 -3.8100 90.0000)"));
    // Y is flipped: EasyEDA y = -15 px (up on screen) -> +3.81 mm in Allegro.
    assert!(script.contains("seex_pin(\"sx_sr152x61\" \"1\" -2.5400 3.8100 0.0000)"));
    // Oblong pad with an oval slot, plated.
    assert!(script.contains("seex_slot(1.2700 0.7620 t)"));
    assert!(script.contains("'OBLONG"));
    // Round plated pad keeps the DEFAULT_INTERNAL layer with a fallback without it.
    assert!(script.contains("seex_padstack(\"sx_tc152d102\" seex_drill(1.0160 t)"));
    // Mechanical hole: non-plated, no pin number.
    assert!(script.contains("seex_padstack(\"sx_h305\" seex_drill(3.0480 nil)"));
    assert!(script.contains("seex_pin(\"sx_h305\" nil -7.6200 0.0000 0.0000)"));
    // Custom polygon pad: a padstack of shape symbols (copper/paste and a grown
    // mask), made before the padstacks, and no loose copper shapes.
    let ep = fp
        .drawing
        .pads
        .iter()
        .find(|p| p.number.as_deref() == Some("EP"))
        .expect("EP pad");
    assert_eq!(ep.figure, "SHAPE");
    assert_eq!(ep.outline.as_ref().map(Vec::len), Some(4));
    let symbol = ep.padstack.replacen("sx_sp", "sx_p", 1);
    assert!(ep.padstack.starts_with("sx_sp"), "{}", ep.padstack);
    let body = &script[script.find("when( seex_begin(").expect("main block")..];
    let made = body
        .find(&format!("seex_shape_symbol(\"{symbol}\""))
        .expect("copper shape symbol");
    assert!(script.contains(&format!("seex_shape_symbol(\"{symbol}m\"")));
    assert!(made < body.find("seex_shape_symbols_done()").unwrap());
    assert!(body.find("seex_shape_symbols_done()").unwrap() < body.find("seex_padstack(").unwrap());
    assert!(script.contains(&format!("seex_spad(\"TOP\" \"{symbol}\"")));
    assert!(script.contains(&format!("seex_spad(\"SOLDERMASK_TOP\" \"{symbol}m\"")));
    assert!(script.contains(&format!("seex_spad(\"PASTEMASK_TOP\" \"{symbol}\"")));
    assert!(!script.contains("seex_shape(\"ETCH/TOP\""));
    assert!(!script.contains("seex_shape(\"PACKAGE GEOMETRY/PASTEMASK_TOP\""));
    // Courtyard becomes the place bound (80 x 50 px = 20.32 x 12.7 mm).
    assert!(script.contains(
        "seex_place_bound(\"PACKAGE GEOMETRY/PLACE_BOUND_TOP\" -10.1600 -6.3500 10.1600 6.3500)"
    ));
    assert!(script.contains("\"REF DES/SILKSCREEN_TOP\" \"U*\""));
    // Silkscreen / assembly graphics, arc, filled dot.
    assert!(script.contains("seex_line(\"PACKAGE GEOMETRY/SILKSCREEN_TOP\""));
    // The component frame is the silkscreen: no assembly outline.
    assert!(!script.contains("seex_line(\"PACKAGE GEOMETRY/ASSEMBLY_TOP\""));
    assert!(script.contains("seex_text(\"REF DES/ASSEMBLY_TOP\""));
    assert!(script.contains("seex_arc(\"PACKAGE GEOMETRY/SILKSCREEN_TOP\""));
    assert!(script.contains("seex_circle(\"PACKAGE GEOMETRY/SILKSCREEN_TOP\""));

    let joined = fp.warnings.join("\n");
    assert!(joined.contains("1 unnumbered via"), "{joined}");
    assert!(joined.contains("2_2"));
    assert!(joined.contains("custom polygon"));
    assert!(joined.contains("Cmts.User"));
}

#[test]
fn footprint_pin_numbers_match_the_built_footprint() {
    // What the Capture part is checked against is what the footprint really has.
    let footprint = sample_footprint();
    let built = build_allegro_footprint(&footprint, "fp", "U");
    let drawn: Vec<String> = built
        .drawing
        .pads
        .iter()
        .filter_map(|pad| pad.number.clone())
        .collect();
    let listed = crate::cadence::allegro::footprint_pin_numbers(&footprint);
    assert_eq!(listed, drawn);
    assert!(listed.contains(&"2_2".to_string()));
}

#[test]
fn allegro_script_parentheses_balance() {
    let fp = build_allegro_footprint(&sample_footprint(), "c1_test", "R");
    let mut depth = 0i64;
    let mut in_string = false;
    let mut in_comment = false;
    let mut escaped = false;
    for ch in fp.script.chars() {
        if in_comment {
            in_comment = ch != '\n';
            continue;
        }
        if in_string {
            match (escaped, ch) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            ';' => in_comment = true,
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                assert!(depth >= 0, "unbalanced ')'");
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0);
    assert!(!in_string);
}

#[test]
fn allegro_names_long_padstacks_with_hash() {
    let mut footprint = sample_footprint();
    footprint.pads = vec![KiPad {
        number: "1".into(),
        pad_type: PadType::ThroughHole,
        shape: PadShape::Oval,
        pos_x: 0.0,
        pos_y: 0.0,
        size_x: 123.4,
        size_y: 98.7,
        rotation: 0.0,
        layers: vec!["*.Cu".into()],
        drill: Some(Drill {
            diameter: 77.7,
            width: Some(55.5),
            offset_x: 0.0,
            offset_y: 0.0,
        }),
        polygon: None,
    }];
    let fp = build_allegro_footprint(&footprint, "big", "J");
    assert_eq!(fp.padstacks.len(), 1);
    assert!(fp.padstacks[0].len() <= 20, "{}", fp.padstacks[0]);
    assert!(fp.padstacks[0].starts_with("sx_to"));
}

#[test]
fn square_smd_pads_use_allegro_square_figure() {
    let mut footprint = sample_footprint();
    footprint.pads.truncate(1);
    footprint.pads[0].size_x = 3.15;
    footprint.pads[0].size_y = 3.15;
    let fp = build_allegro_footprint(&footprint, "c2286_led", "LED?");
    assert!(
        fp.padstacks.contains(&"sx_sq80".to_string()),
        "{:?}",
        fp.padstacks
    );
    assert!(fp.script.contains("'SQUARE"));
    assert!(
        !fp.script
            .contains("seex_pad(\"TOP\" 'RECTANGLE 0.8001 0.8001)")
    );
}

#[test]
fn allegro_script_maps_step_model() {
    let fp = crate::cadence::allegro::build_allegro_footprint_with(
        &sample_footprint(),
        "c1_test",
        "U",
        Some(crate::cadence::allegro::StepModel {
            file: "c1_test.step",
            dir: std::path::Path::new("E:\\Libs\\3D\\Package_SO"),
            transform: crate::cadence::step_place::StepTransform {
                rotation: [0.0, 0.0, 90.0],
                offset: [0.0, -0.127, 0.7],
            },
        }),
    );
    assert!(
        fp.script.contains(
            "  seex_step(\"c1_test.step\" \"E:/Libs/3D/Package_SO\" 0.0000 0.0000 90.0000 0.0000 -0.1270 0.7000)\n  seex_end(\"c1_test\")"
        ),
        "{}",
        fp.script
    );
    assert!(
        !build_allegro_footprint(&sample_footprint(), "c1_test", "U")
            .script
            .contains("  seex_step(")
    );
}

#[test]
fn footprints_are_named_after_the_package() {
    use crate::cadence::allegro::package_footprint_name as name;
    let cases = [
        ("R0402", "r0402"),
        ("C0603", "c0603"),
        ("LED-SMD_L1.6-W0.8-R-RD", "led0603"),
        ("SOT-23-5_L2.9-W1.6-P0.95-LS2.8-BR", "sot23-5"),
        ("SOT-23-5_L2.9-W1.6-P0.95-LS2.8-BL", "sot23-5"),
        ("SOT-23-3_L2.9-W1.4-P1.91-LS2.6-BR", "sot23-3"),
        ("SOT-23-6_L2.9-W1.6-P0.95-LS2.8-BL", "sot23-6"),
        ("SOD-323_L1.7-W1.3-LS2.6-RD-1", "sod323"),
        ("SOD-523_L1.2-W0.8-LS1.6-RD", "sod523"),
        ("LQFP-48_L7.0-W7.0-P0.50-LS9.0-BL", "lqfp48_7x7"),
        ("QFN-56_L7.0-W7.0-P0.40-BL-EP3.2", "qfn56_7x7"),
        ("SOP-8_L4.9-W3.9-P1.27-LS6.0-BL", "sop8_4p9x3p9"),
        ("SOT-223-4_L6.5-W3.4-P2.30-LS7.0-BR", "sot223-4"),
        ("USB-C-SMD_TYPE-C-31-M-12", "usb-c-smd_type-c-31-m-12"),
    ];
    for (package, expected) in cases {
        assert_eq!(name(package).as_deref(), Some(expected), "{package}");
    }
    assert_eq!(name("  "), None);
    let long = name("SW-SMD_4P-L5.1-W5.1-P3.70-LS6.5-TL-2-FREE-EXTRA").unwrap();
    assert!(long.len() <= 31, "{long}");
    assert_ne!(
        long,
        name("SW-SMD_4P-L5.1-W5.1-P3.70-LS6.5-TL-2-FREE-OTHER").unwrap()
    );
}

#[test]
fn padstacks_carry_every_required_layer_and_are_checked() {
    let footprint = sample_footprint();
    let fp = build_allegro_footprint(&footprint, "test_tht", "J");
    // Plated holes: regular, anti-pad and thermal relief on outer and internal layers.
    for layer in ["TOP", "DEFAULT_INTERNAL", "BOTTOM"] {
        for kind in ["ANTI", "THERMAL"] {
            assert!(
                fp.script
                    .contains(&format!("seex_padt(\"{layer}\" '{kind} ")),
                "{layer} {kind} missing:\n{}",
                fp.script
            );
        }
    }
    assert!(fp.script.contains("seex_pad(\"SOLDERMASK_BOTTOM\" "));
    // Every padstack is read back and checked.
    for stack in &fp.padstacks {
        assert!(
            fp.script
                .contains(&format!("seex_check_padstack(\"{stack}\" ")),
            "{stack} not checked"
        );
    }
    assert!(fp.script.contains("list(\"ETCH/TOP\" \"THERMAL\")"));

    let mut smd = sample_footprint();
    smd.pads.truncate(1);
    smd.pads[0].pad_type = PadType::Smd;
    smd.pads[0].drill = None;
    smd.pads[0].layers = vec!["F.Cu".into(), "F.Paste".into(), "F.Mask".into()];
    let fp = build_allegro_footprint(&smd, "test_smd", "R");
    assert!(fp.script.contains("seex_pad(\"PASTEMASK_TOP\" "));
    assert!(fp.script.contains(
        "list(list(\"ETCH/TOP\" \"REGULAR\") list(\"PIN/SOLDERMASK_TOP\" \"REGULAR\") list(\"PIN/PASTEMASK_TOP\" \"REGULAR\")) nil)"
    ));
}

#[test]
fn model_root_is_the_parent_of_category_folders() {
    use crate::cadence::{CadenceLayout, CadencePaths};
    let paths = CadencePaths {
        models: Some("E:\\Libs\\3D\\{model_category}".to_string()),
        ..CadencePaths::default()
    };
    let layout = CadenceLayout::resolve(std::path::Path::new("E:\\out"), "Lib", &paths);
    assert_eq!(
        layout.model_root_for_tests(),
        std::path::PathBuf::from("E:\\Libs\\3D")
    );
}

#[test]
fn footprint_drawing_mirrors_the_script() {
    let fp = build_allegro_footprint(&sample_footprint(), "c1_test", "U?");
    let script = &fp.script;
    let drawing = &fp.drawing;
    assert_eq!(
        drawing.pads.len(),
        script.matches("\n  seex_pin(\"").count()
    );
    assert_eq!(
        drawing.lines.len(),
        script.matches("\n  seex_line(\"").count() + script.matches("\n  seex_arc(\"").count()
    );
    assert_eq!(
        drawing.circles.len(),
        script.matches("\n  seex_circle(\"").count()
    );
    assert_eq!(
        drawing.shapes.len(),
        script.matches("\n  seex_shape(\"").count()
    );
    assert_eq!(
        drawing.texts.len(),
        script.matches("\n  seex_text(\"").count()
    );
    assert_eq!(
        drawing.place_bound.is_some(),
        script.contains("\n  seex_place_bound(\"")
    );
    for pad in &drawing.pads {
        assert!(script.contains(&format!("seex_pin(\"{}\"", pad.padstack)));
        assert!(!pad.layers.is_empty());
    }
}

#[test]
fn capture_preview_reads_back_the_exported_part() {
    let symbol = sample_symbol();
    let part = crate::cadence::capture::build_capture_part(&symbol, "LM321_C7950", "sot23-5");
    let drawing = crate::cadence::preview::parse_capture_package(&part.xml);
    assert_eq!(drawing.pcb_footprint, "sot23-5");
    assert_eq!(
        drawing.pins.len(),
        part.xml.matches("<SymbolPinScalar>").count()
    );
    assert!(drawing.pins.iter().all(|pin| !pin.number.is_empty()));
    assert_eq!(drawing.rects.len(), part.xml.matches("<Rect>").count());
    assert_eq!(
        drawing.polygons.len(),
        part.xml.matches("<Polygon>").count()
    );
}

/// Real export into a scratch folder (needs network and Cadence):
/// `set SEEX_SCRATCH=<dir>` then `cargo test -- --ignored export_to_scratch_folder`.
/// `SEEX_SCRATCH_OLB=<file.olb>` merges into that library (and the numbered category
/// libraries next to it); `SEEX_SCRATCH_SYMBOLS=1` exports symbols only.
#[test]
#[ignore]
fn export_to_scratch_folder() {
    let Ok(output) = std::env::var("SEEX_SCRATCH") else {
        return;
    };
    let ids = std::env::var("SEEX_SCRATCH_IDS").unwrap_or_else(|_| "C25744 C2286".to_string());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let summary = runtime
        .block_on(crate::cadence::export_cadence_batch(
            crate::cadence::CadenceBatchOptions {
                ids: ids.split_whitespace().map(str::to_string).collect(),
                output: output.into(),
                library_name: "scratch".to_string(),
                export: crate::cadence::CadenceExportOptions {
                    full: std::env::var("SEEX_SCRATCH_SYMBOLS").is_err(),
                    symbol: true,
                    ..Default::default()
                },
                english_metadata: false,
                parallel: 2,
                continue_on_error: true,
                progress: None,
                cadence_root: None,
                allegro_product: None,
                paths: crate::cadence::CadencePaths {
                    olb: std::env::var("SEEX_SCRATCH_OLB").ok(),
                    ..Default::default()
                },
                custom: Default::default(),
            },
        ))
        .unwrap();
    println!("{summary:#?}");
    for line in &summary.placements {
        println!("PLACED {line}");
    }
    assert_eq!(summary.failed, 0, "{:?}", summary.failure_details);
}

/// Grid and IPC-7351 audit of real parts (needs network):
/// `set SEEX_AUDIT_IDS=C25744 ...` then `cargo test -- --ignored audit_parts --nocapture`.
#[test]
#[ignore]
fn audit_parts() {
    use crate::cadence::allegro::build_allegro_footprint_with;
    use crate::cadence::library_models::LibraryModels;
    use crate::cadence::preview::pad_outline;
    let Ok(ids) = std::env::var("SEEX_AUDIT_IDS") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let api = crate::easyeda::EasyedaApi::new();
    let catalog = crate::lcsc::LcscClient::new();
    let layout = crate::cadence::CadenceLayout::resolve(
        std::path::Path::new("C:/seex_audit_unused"),
        "audit",
        &Default::default(),
    );
    let models = LibraryModels::default();
    for id in ids.split_whitespace() {
        let part = match runtime.block_on(crate::cadence::workflow::prepare_part(
            &api,
            None,
            &catalog,
            &layout,
            &models,
            id,
            &Default::default(),
        )) {
            Ok(part) => part,
            Err(err) => {
                println!("AUDIT {id}: error {err}");
                continue;
            }
        };
        println!(
            "AUDIT {id} {} package={} footprint={}",
            part.title, part.component.package, part.footprint_name
        );
        if let Ok(symbol) = &part.symbol {
            let capture = crate::cadence::capture::build_capture_part_with(
                symbol,
                &part.part_name,
                &part.footprint_name,
                part.labels,
            );
            let drawing = crate::cadence::preview::parse_capture_package(&capture.xml);
            let off_pins = drawing
                .pins
                .iter()
                .filter(|p| p.hot.0 % 10 != 0 || p.hot.1 % 10 != 0)
                .count();
            let lens: Vec<i64> = drawing
                .pins
                .iter()
                .map(|p| (p.hot.0 - p.start.0).abs() + (p.hot.1 - p.start.1).abs())
                .collect();
            let body_off = drawing
                .rects
                .iter()
                .any(|r| r.0 % 10 != 0 || r.1 % 10 != 0 || r.2 % 10 != 0 || r.3 % 10 != 0);
            println!(
                "  symbol: pins {} off-grid {} lengths {:?} rects {} body-off-grid {} lines {} polys {} pins {:?} rects {:?}",
                drawing.pins.len(),
                off_pins,
                lens,
                drawing.rects.len(),
                body_off,
                drawing.lines.len(),
                drawing.polygons.len(),
                drawing
                    .pins
                    .iter()
                    .map(|p| (p.number.clone(), p.hot, p.start))
                    .collect::<Vec<_>>(),
                drawing.rects,
            );
            for w in &capture.warnings {
                println!("  symbol warning: {w}");
            }
            if std::env::var("SEEX_AUDIT_VERBOSE").is_ok() {
                let units = std::iter::once((
                    &symbol.pins,
                    &symbol.rectangles,
                    &symbol.circles,
                    &symbol.arcs,
                    &symbol.polylines,
                ))
                .chain(
                    symbol
                        .units
                        .iter()
                        .map(|u| (&u.pins, &u.rectangles, &u.circles, &u.arcs, &u.polylines)),
                );
                for (pins, rects, circles, arcs, polylines) in units {
                    println!(
                        "  src pins {:?}",
                        pins.iter()
                            .map(|p| (p.number.clone(), p.pos_x, p.pos_y, p.rotation, p.length))
                            .collect::<Vec<_>>()
                    );
                    println!("  src rects {} circles {}", rects.len(), circles.len());
                    for a in arcs {
                        println!(
                            "  src arc ({}, {}) ({}, {}) ({}, {})",
                            a.start_x, a.start_y, a.mid_x, a.mid_y, a.end_x, a.end_y
                        );
                    }
                    for p in polylines {
                        println!("  src polyline fill={} {:?}", p.fill, p.points);
                    }
                }
                println!("{}", capture.xml);
            }
            let problems = capture_body_problems(&capture.xml);
            println!(
                "  OUTLINE {id} {}",
                if problems.is_empty() {
                    "ok".to_string()
                } else {
                    problems.join("; ")
                }
            );
        }
        let Ok(ki) = &part.ki_footprint else {
            println!("  footprint: error");
            continue;
        };
        let fab = ki.lines.iter().filter(|l| l.layer.contains("Fab")).count();
        let crt = ki
            .lines
            .iter()
            .filter(|l| l.layer.contains("CrtYd"))
            .count();
        let fp = build_allegro_footprint_with(ki, &part.footprint_name, "U", None);
        let d = &fp.drawing;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for pad in &d.pads {
            for (x, y) in pad_outline(pad) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
        let pin1 = d
            .pads
            .iter()
            .find(|p| p.number.as_deref() == Some("1"))
            .map(|p| (p.x, p.y));
        // Silk clearance: nearest distance from silk line edges to pad copper.
        let mut min_clear = f64::MAX;
        for (layer, width, pts) in &d.lines {
            if !layer.contains("SILKSCREEN_TOP") {
                continue;
            }
            for seg in pts.windows(2) {
                for pad in &d.pads {
                    let poly = pad_outline(pad);
                    let dist = segment_polygon_distance(seg[0], seg[1], &poly) - width / 2.0;
                    min_clear = min_clear.min(dist);
                }
            }
        }
        let silk_widths: std::collections::BTreeSet<String> = d
            .lines
            .iter()
            .filter(|(l, _, _)| l.contains("SILKSCREEN"))
            .map(|(_, w, _)| format!("{w:.3}"))
            .collect();
        println!(
            "  footprint: pads {} land-centre ({:.3},{:.3}) pin1 {:?} fab-lines {} courtyard-lines {} place-bound {:?} silk-widths {:?} silk-to-pad min {:.3}",
            d.pads.len(),
            (x0 + x1) / 2.0,
            (y0 + y1) / 2.0,
            pin1,
            fab,
            crt,
            d.place_bound,
            silk_widths,
            if min_clear == f64::MAX {
                f64::NAN
            } else {
                min_clear
            },
        );
        for pad in &d.pads {
            println!(
                "    pad {:?} {} {:.3}x{:.3} at ({:.3},{:.3}) rot {:.0} drill {:?}",
                pad.number,
                pad.figure,
                pad.width,
                pad.height,
                pad.x,
                pad.y,
                pad.rotation,
                pad.drill
            );
        }
    }
}

#[cfg(test)]
fn segment_polygon_distance(a: (f64, f64), b: (f64, f64), poly: &[(f64, f64)]) -> f64 {
    fn seg_point(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> f64 {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 == 0.0 {
            0.0
        } else {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
        };
        ((a.0 + t * dx - p.0).powi(2) + (a.1 + t * dy - p.1).powi(2)).sqrt()
    }
    fn inside(p: (f64, f64), poly: &[(f64, f64)]) -> bool {
        let mut c = false;
        let n = poly.len();
        for i in 0..n {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                c = !c;
            }
        }
        c
    }
    if inside(a, poly) || inside(b, poly) {
        return 0.0;
    }
    let n = poly.len();
    let mut best = f64::MAX;
    let cross = |o: (f64, f64), p: (f64, f64), q: (f64, f64)| {
        (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0)
    };
    for i in 0..n {
        let (c, d) = (poly[i], poly[(i + 1) % n]);
        if cross(a, b, c).signum() != cross(a, b, d).signum()
            && cross(c, d, a).signum() != cross(c, d, b).signum()
        {
            return 0.0;
        }
        best = best
            .min(seg_point(a, b, c))
            .min(seg_point(c, d, a))
            .min(seg_point(c, d, b));
    }
    best
}

fn pin_points(xml: &str) -> Vec<(String, i64, i64, i64, i64)> {
    xml.match_indices("<SymbolPinScalar>")
        .map(|(index, _)| {
            (
                attr(xml, index, "name"),
                attr(xml, index, "hotptX").parse().unwrap(),
                attr(xml, index, "hotptY").parse().unwrap(),
                attr(xml, index, "startX").parse().unwrap(),
                attr(xml, index, "startY").parse().unwrap(),
            )
        })
        .collect()
}

#[test]
fn off_grid_symbols_are_snapped_to_the_grid() {
    // EasyEDA symbol drawn on a 0.05" grid: the body and the right pins sit half a
    // grid off, and a free-standing pin (no body) is off in both directions.
    let mut symbol = sample_symbol();
    symbol.rectangles[0].x2 = 45.0;
    symbol.pins[2].pos_x = 55.0; // OUT, on the moved right edge
    symbol.pins[2].pos_y = 5.0;
    symbol
        .pins
        .push(pin("6", "NC", 72.5, -15.0, 0, PinType::NoConnect));
    let part = build_capture_part(&symbol, "T_C1", "t");
    for (name, hx, hy, sx, sy) in pin_points(&part.xml) {
        assert_eq!(hx % CAPTURE_GRID, 0, "{name} hotptX {hx}");
        assert_eq!(hy % CAPTURE_GRID, 0, "{name} hotptY {hy}");
        assert!(
            (hx - sx).abs() + (hy - sy).abs() >= 5,
            "{name} keeps a visible pin"
        );
    }
    // The body grew to the grid.
    let rect = part.xml.find("<Rect>").unwrap();
    for key in ["x1", "x2", "y1", "y2"] {
        let v: i64 = attr(&part.xml, rect, key).parse().unwrap();
        assert_eq!(v % CAPTURE_GRID, 0, "body {key} {v}");
    }
}

/// Capture's own parts (all of Discrete.olb) keep the body outline on the 0.1"
/// grid with its top-left corner at the part origin, start every pin on it and draw
/// everything inside it; the part editor relies on that to move graphics and pins.
fn assert_capture_body_rules(xml: &str) {
    let problems = capture_body_problems(xml);
    assert!(problems.is_empty(), "{problems:?}");
}

fn capture_body_problems(xml: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(bbox) = xml.find("<SymbolBBox>") else {
        return vec!["no SymbolBBox".to_string()];
    };
    let get = |key: &str| attr(xml, bbox, key).parse::<i64>().unwrap();
    let (x1, x2, y1, y2) = (get("x1"), get("x2"), get("y1"), get("y2"));
    if [x1, x2, y1, y2].iter().any(|v| v % CAPTURE_GRID != 0) || x1 >= x2 || y1 >= y2 {
        problems.push(format!("outline {x1} {x2} {y1} {y2} off grid"));
    }
    if (x1, y1) != (0, 0) {
        problems.push(format!(
            "outline starts at ({x1}, {y1}), not at the part origin"
        ));
    }
    for (name, hx, hy, sx, sy) in pin_points(xml) {
        if (hx - sx).abs() + (hy - sy).abs() < CAPTURE_GRID {
            problems.push(format!(
                "pin {name} is shorter than 0.1\" ({hx}, {hy}) to ({sx}, {sy})"
            ));
        }
        let on_edge = ((sx == x1 || sx == x2) && (y1..=y2).contains(&sy))
            || ((sy == y1 || sy == y2) && (x1..=x2).contains(&sx));
        if !on_edge {
            problems.push(format!(
                "pin {name} starts at ({sx}, {sy}), off the outline {x1} {x2} {y1} {y2}"
            ));
        }
    }
    let mut at = 0;
    while let Some(found) = xml[at..].find("<Line>") {
        let index = at + found;
        for (kx, ky) in [("x1", "y1"), ("x2", "y2")] {
            let x: i64 = attr(xml, index, kx).parse().unwrap();
            let y: i64 = attr(xml, index, ky).parse().unwrap();
            if !((x1..=x2).contains(&x) && (y1..=y2).contains(&y)) {
                problems.push(format!(
                    "line point ({x}, {y}) outside the outline {x1} {x2} {y1} {y2}"
                ));
            }
        }
        at = index + 6;
    }
    problems
}

#[test]
fn filled_shapes_are_closed_polygons() {
    // EasyEDA's MOSFET arrow: three points, filled, last point not repeated.
    let mut symbol = sample_symbol();
    symbol.polylines = vec![KiPolyline {
        points: vec![(0.0, 0.0), (-6.0, 2.0), (-6.0, -2.0)],
        stroke_width: 1.0,
        fill: true,
    }];
    let part = build_capture_part(&symbol, "T_Q2", "t");
    let polygon = part
        .xml
        .find("<Polygon>")
        .expect("filled triangle is a polygon");
    assert_eq!(attr(&part.xml, polygon, "fillStyle"), "0", "solid fill");
    let end = polygon + part.xml[polygon..].find("</Polygon>").unwrap();
    assert_eq!(
        part.xml[polygon..end].matches("<PolygonPoint>").count(),
        4,
        "closed: 3 corners + first again"
    );
}

#[test]
fn drawn_symbols_get_a_capture_style_outline() {
    // Schottky diode as EasyEDA draws it: bar and triangle between 0.05" grid lines,
    // pins ending on the drawing rather than on a body box.
    let mut symbol = sample_symbol();
    symbol.rectangles.clear();
    symbol.circles.clear();
    symbol.pins = vec![
        pin("1", "K", -20.0, 0.0, 180, PinType::Passive),
        pin("2", "A", 20.0, 0.0, 0, PinType::Passive),
    ];
    symbol.pins[0].length = 15.0;
    symbol.pins[1].length = 15.0;
    symbol.polylines = vec![
        KiPolyline {
            points: vec![(-5.0, 6.0), (-5.0, -6.0)],
            stroke_width: 1.0,
            fill: false,
        },
        KiPolyline {
            points: vec![(5.0, 6.0), (-5.0, 0.0), (5.0, -6.0), (5.0, 6.0)],
            stroke_width: 1.0,
            fill: true,
        },
    ];
    let part = build_capture_part(&symbol, "T_D1", "t");
    assert_capture_body_rules(&part.xml);
    // The pins still reach the drawing: lead lines close the gap to the bar/triangle.
    assert!(part.xml.matches("<Line>").count() >= 3, "{}", part.xml);

    // MOSFET gate: a 0.05" pin whose tip falls on the outline once it is on the grid
    // must not become a zero-length pin.
    let mut mosfet = symbol.clone();
    mosfet.pins[0].pos_x = -10.0;
    mosfet.pins[0].length = 5.0;
    let part = build_capture_part(&mosfet, "T_Q1", "t");
    assert_capture_body_rules(&part.xml);

    // Box symbols already follow the rules and keep their pins.
    let part = build_capture_part(&sample_symbol(), "LM321_C7950", "c7950_lm321");
    assert_capture_body_rules(&part.xml);
}

#[test]
fn bodies_keep_their_shape_on_edges_without_pins() {
    // Varistor: a flat 0.2" x 0.08" box with pins left and right and a diagonal
    // that crosses it. Only the pin edges may move to the grid.
    let mut symbol = sample_symbol();
    symbol.pins = vec![
        pin("1", "1", -20.0, 0.0, 180, PinType::Passive),
        pin("2", "2", 30.0, 0.0, 0, PinType::Passive),
    ];
    symbol.rectangles[0] = KiRectangle {
        x1: -10.0,
        y1: 4.0,
        x2: 20.0,
        y2: -4.0,
        stroke_width: 1.0,
        fill: false,
    };
    symbol.circles.clear();
    symbol.polylines = vec![KiPolyline {
        points: vec![(-10.0, -8.0), (-5.0, -8.0), (15.0, 8.0)],
        stroke_width: 1.0,
        fill: false,
    }];
    let part = build_capture_part(&symbol, "T_RV1", "t");
    let rect = part.xml.find("<Rect>").unwrap();
    let get = |key: &str| attr(&part.xml, rect, key).parse::<i64>().unwrap();
    assert_eq!(
        (get("y2") - get("y1")).abs(),
        8,
        "the box stays 0.08\" tall"
    );
    assert_eq!((get("x2") - get("x1")).abs(), 30);
    for (name, hx, hy, _, _) in pin_points(&part.xml) {
        assert_eq!(hx % CAPTURE_GRID, 0, "{name}");
        assert_eq!(hy % CAPTURE_GRID, 0, "{name}");
    }
}

#[test]
fn only_box_symbols_are_redrawn() {
    use crate::cadence::symbol_layout::is_box_symbol;
    let mut symbol = sample_symbol();
    // The op-amp triangle shows the function: keep it.
    assert!(!is_box_symbol(&symbol));
    symbol.polylines.clear();
    // A box with a pin-1 dot is a plain box.
    assert!(is_box_symbol(&symbol));
    // A relay coil drawn as an arc is not.
    symbol.arcs.push(crate::kicad::symbol::KiArc {
        start_x: 0.0,
        start_y: 0.0,
        mid_x: 5.0,
        mid_y: 5.0,
        end_x: 10.0,
        end_y: 0.0,
        stroke_width: 1.0,
    });
    assert!(!is_box_symbol(&symbol));
}

#[test]
fn half_grid_symbols_move_as_a_whole() {
    // A two-pin header drawn on the 0.05" grid: both pins sit half a grid off.
    // The whole drawing moves, so the pins stay 0.1" apart and on the body.
    let mut symbol = sample_symbol();
    symbol.pins = vec![
        pin("1", "1", -20.0, 5.0, 180, PinType::Passive),
        pin("2", "2", -20.0, -5.0, 180, PinType::Passive),
    ];
    symbol.rectangles[0] = KiRectangle {
        x1: -10.0,
        y1: 25.0,
        x2: 20.0,
        y2: -15.0,
        stroke_width: 1.0,
        fill: false,
    };
    symbol.polylines.clear();
    let part = build_capture_part(&symbol, "T_J1", "t");
    let pins = pin_points(&part.xml);
    let ys: Vec<i64> = pins.iter().map(|p| p.2).collect();
    assert_eq!((ys[0] - ys[1]).abs(), 10, "{pins:?}");
    assert!(
        part.warnings.iter().all(|w| !w.contains("jog")),
        "{:?}",
        part.warnings
    );
    let rect = part.xml.find("<Rect>").unwrap();
    let get = |key: &str| attr(&part.xml, rect, key).parse::<i64>().unwrap();
    assert_eq!((get("y2") - get("y1")).abs(), 40);
}

#[test]
fn stacked_pins_stay_on_the_body() {
    // Three shield pins EasyEDA put on one spot under the body: they are spread
    // along the bottom edge and the body widens to keep them attached.
    let mut symbol = sample_symbol();
    symbol.pins = vec![
        pin("1", "VBUS", -10.0, 10.0, 180, PinType::Passive),
        pin("6", "SH", 10.0, -10.0, 270, PinType::Passive),
        pin("7", "SH", 10.0, -10.0, 270, PinType::Passive),
        pin("8", "SH", 10.0, -10.0, 270, PinType::Passive),
    ];
    symbol.rectangles[0] = KiRectangle {
        x1: 0.0,
        y1: 20.0,
        x2: 20.0,
        y2: 0.0,
        stroke_width: 1.0,
        fill: false,
    };
    symbol.polylines.clear();
    symbol.circles.clear();
    let part = build_capture_part(&symbol, "T_J2", "t");
    let rect = part.xml.find("<Rect>").unwrap();
    let get = |key: &str| attr(&part.xml, rect, key).parse::<i64>().unwrap();
    let (x1, x2) = (get("x1").min(get("x2")), get("x1").max(get("x2")));
    let bottom = get("y1").max(get("y2"));
    let mut xs = Vec::new();
    for (name, hx, _, sx, sy) in pin_points(&part.xml) {
        // Passive pins may not share a name in a netlist: SH, SH_2, SH_3.
        if name.starts_with("SH") {
            assert_eq!(sy, bottom, "attached to the bottom edge");
            assert!(sx >= x1 && sx <= x2, "{sx} within {x1}..{x2}");
            xs.push(hx);
        }
    }
    xs.sort();
    xs.dedup();
    assert_eq!(xs.len(), 3, "spread apart");
}

#[test]
fn small_arcs_stay_round_in_capture() {
    // Inductor bumps of radius 3.9 drawn half a unit off: Capture's whole-unit
    // bounding box must stay square and the bumps must still meet.
    let mut symbol = sample_symbol();
    symbol.pins = vec![
        pin("1", "1", -20.0, 0.0, 180, PinType::Passive),
        pin("2", "2", 20.0, 0.0, 0, PinType::Passive),
    ];
    symbol.rectangles.clear();
    symbol.circles.clear();
    symbol.polylines.clear();
    symbol.arcs = (0..2)
        .map(|i| {
            let x0 = -8.0 + 8.0 * i as f64;
            crate::kicad::symbol::KiArc {
                start_x: x0,
                start_y: -0.06,
                mid_x: x0 + 4.0,
                mid_y: 3.5,
                end_x: x0 + 8.0,
                end_y: -0.06,
                stroke_width: 1.0,
            }
        })
        .collect();
    let part = build_capture_part(&symbol, "T_L1", "t");
    let drawing = crate::cadence::preview::parse_capture_package(&part.xml);
    assert_eq!(drawing.arcs.len(), 2);
    for ((x1, y1, x2, y2), start, end) in &drawing.arcs {
        assert_eq!(x2 - x1, y2 - y1, "square box");
        assert_eq!(x2 - x1, 8);
        assert_eq!(start.1, end.1);
    }
    let a = drawing.arcs[0];
    let b = drawing.arcs[1];
    // Bumps meet: one ends where the next starts.
    let ends_a = [a.1, a.2];
    assert!(
        ends_a.contains(&b.1) || ends_a.contains(&b.2),
        "{a:?} {b:?}"
    );
}

#[test]
fn ic_symbols_follow_ipc_2612_1() {
    let mut symbol = sample_symbol();
    symbol
        .pins
        .push(pin("6", "GND", 30.0, -30.0, 270, PinType::PowerIn));
    symbol
        .pins
        .push(pin("7", "EN", 50.0, 10.0, 0, PinType::Input));
    let note = crate::cadence::symbol_layout::ipc2612_layout(&mut symbol).unwrap();
    assert!(note.contains("IPC-2612-1"));
    let side = |name: &str| {
        let p = symbol.pins.iter().find(|p| p.name == name).unwrap();
        (p.rotation, p.pos_x, p.pos_y, p.length)
    };
    // Inputs left (EN moved over from the right), output right, supplies on top,
    // ground at the bottom.
    assert_eq!(side("+IN").0, 180);
    assert_eq!(side("EN").0, 180);
    assert_eq!(side("OUT").0, 0);
    assert_eq!(side("V+").0, 90);
    assert_eq!(side("GND").0, 270);
    for p in &symbol.pins {
        assert_eq!(p.pos_x % 10.0, 0.0);
        assert_eq!(p.pos_y % 10.0, 0.0);
        assert_eq!(p.length, 30.0);
    }
    assert_eq!(symbol.rectangles.len(), 1);
    assert!(symbol.polylines.is_empty() && symbol.circles.is_empty());
    let part = build_capture_part(&symbol, "T_C1", "t");
    assert!(part.warnings.is_empty(), "{:?}", part.warnings);
    for (_, hx, hy, _, _) in pin_points(&part.xml) {
        assert_eq!(hx % CAPTURE_GRID, 0);
        assert_eq!(hy % CAPTURE_GRID, 0);
    }
}

/// Prints what the export would make of real parts (needs network):
/// `set SEEX_PREVIEW_IDS=C25744 C2286` and optionally `SEEX_PREVIEW_MODELS=<3D dir>`,
/// then `cargo test -- --ignored preview_real_parts --nocapture`.
#[test]
#[ignore]
fn preview_real_parts() {
    let Ok(ids) = std::env::var("SEEX_PREVIEW_IDS") else {
        return;
    };
    let paths = crate::cadence::CadencePaths {
        models: std::env::var("SEEX_PREVIEW_MODELS").ok(),
        ..Default::default()
    };
    let context = crate::cadence::preview::PreviewContext::new(
        &std::env::temp_dir().join("seex_preview_test"),
        "preview",
        &paths,
        false,
        false,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    for id in ids.split_whitespace() {
        let part = runtime
            .block_on(crate::cadence::preview::preview_part(&context, id, |_| {}))
            .unwrap();
        println!(
            "== {id} {} [{}] -> {}",
            part.title, part.package, part.footprint_name
        );
        println!(
            "   {}",
            part.land_pattern.as_deref().unwrap_or("EasyEDA lands")
        );
        println!(
            "   model {:?} {} {:?}",
            part.model_source, part.model_file, part.model_transform
        );
        if let Ok(fp) = &part.footprint {
            for pad in &fp.pads {
                println!(
                    "   pad {:>4} {:>8.3} {:>8.3} {:>6.3} x {:<6.3} {}",
                    pad.number.as_deref().unwrap_or("-"),
                    pad.x,
                    pad.y,
                    pad.width,
                    pad.height,
                    pad.padstack
                );
            }
            println!("   place bound {:?}", fp.place_bound);
        }
        if let Some(symbol) = part.symbol.as_ref().ok().and_then(|s| s.first()) {
            let off = symbol
                .pins
                .iter()
                .filter(|p| p.hot.0 % 10 != 0 || p.hot.1 % 10 != 0)
                .count();
            println!(
                "   symbol pins {} off-grid {off} body {:?} value {:?} arcs {} lines {}",
                symbol.pins.len(),
                symbol.body,
                symbol.value,
                symbol.arcs.len(),
                symbol.lines.len()
            );
            assert_eq!(off, 0, "{id}: pins off the grid");
        }
        for note in &part.notes {
            println!("   note: {note}");
        }
        if let Ok(dir) = std::env::var("SEEX_PREVIEW_OUT") {
            use crate::cadence::preview::{Camera, board_scene, render};
            let (scene, focus) =
                board_scene(part.footprint.as_ref().ok(), part.model.as_ref().ok(), true);
            for (view, camera) in [
                (
                    "top",
                    Camera {
                        yaw: 0.0,
                        pitch: 1.57,
                        ..Camera::default()
                    },
                ),
                ("iso", Camera::default()),
            ] {
                let (w, h) = (480, 360);
                let rgba = render(&scene, Some(focus), &camera, w, h, 2, [30, 32, 38]);
                let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
                for px in rgba.chunks(4) {
                    ppm.extend_from_slice(&px[..3]);
                }
                std::fs::write(format!("{dir}/{id}_{view}.ppm"), ppm).unwrap();
            }
        }
    }
}

/// Downloads EasyEDA models and reports what the logo removal does (needs network):
/// `set SEEX_DUMP_IDS=C224065` `set SEEX_DUMP_OUT=<dir>`, then
/// `cargo test -- --ignored dump_easyeda_models --nocapture`.
#[test]
#[ignore]
fn dump_easyeda_models() {
    let (Ok(ids), Ok(out)) = (
        std::env::var("SEEX_DUMP_IDS"),
        std::env::var("SEEX_DUMP_OUT"),
    ) else {
        return;
    };
    let api = crate::easyeda::EasyedaApi::new();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    for id in ids.split_whitespace() {
        let component = match runtime.block_on(api.get_component_data(id)) {
            Ok(component) => component,
            Err(err) => {
                println!("{id}: {err}");
                continue;
            }
        };
        let Some(model) = &component.model_3d else {
            println!("{id}: no model");
            continue;
        };
        let data = match runtime.block_on(api.download_3d_step(&model.uuid)) {
            Ok(data) => data,
            Err(err) => {
                println!("{id}: {err}");
                continue;
            }
        };
        std::fs::write(format!("{out}/{id}.step"), data.as_slice()).unwrap();
        if std::env::var("SEEX_DUMP_VERBOSE").is_ok() {
            for line in crate::easyeda::step_logo::describe_pieces(&data) {
                println!("  piece {line}");
            }
            for line in crate::easyeda::step_logo::describe_loops(&data) {
                println!("  loop {line}");
            }
        }
        match crate::easyeda::step_logo::plain_model(&data) {
            Some((clean, r)) => {
                std::fs::write(format!("{out}/{id}_plain.step"), &clean).unwrap();
                println!(
                    "{id} [{}]: logo {} pieces, {} faces; markings {}",
                    component.package, r.pieces, r.faces, r.markings
                )
            }
            None => println!("{id} [{}]: nothing removed", component.package),
        }
    }
}

/// Logo removal on STEP files already downloaded by `dump_easyeda_models`:
/// `set SEEX_DUMP_DIR=<dir>` then `cargo test -- --ignored logo_on_saved_models --nocapture`.
#[test]
#[ignore]
fn logo_on_saved_models() {
    let Ok(dir) = std::env::var("SEEX_DUMP_DIR") else {
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|e| e == "step")
                && !p.file_stem().unwrap().to_string_lossy().ends_with("_plain")
        })
        .collect();
    files.sort();
    for path in files {
        let id = path.file_stem().unwrap().to_string_lossy().to_string();
        let data = std::fs::read(&path).unwrap();
        if std::env::var("SEEX_DUMP_VERBOSE").is_ok() {
            for line in crate::easyeda::step_logo::describe_pieces(&data) {
                println!("  piece {line}");
            }
        }
        match crate::easyeda::step_logo::plain_model(&data) {
            Some((clean, r)) => {
                std::fs::write(path.with_file_name(format!("{id}_plain.step")), &clean).unwrap();
                println!(
                    "{id}: logo {} pieces, {} faces; markings {}",
                    r.pieces, r.faces, r.markings
                )
            }
            None => println!("{id}: nothing removed"),
        }
    }
}

/// Side-by-side material for reviewing real parts (needs network): for every id in
/// `SEEX_GALLERY_IDS`, writes `<id>.txt` to `SEEX_GALLERY_OUT` with the EasyEDA
/// symbol as drawn ("raw", Y down) and the exported Capture symbol ("cap"), plus a
/// 3D render `<id>_iso.ppm`; prints body size changes for review.
#[test]
#[ignore]
fn symbol_gallery() {
    use std::fmt::Write as _;
    let (Ok(ids), Ok(out)) = (
        std::env::var("SEEX_GALLERY_IDS"),
        std::env::var("SEEX_GALLERY_OUT"),
    ) else {
        return;
    };
    let out = std::path::PathBuf::from(out);
    std::fs::create_dir_all(&out).unwrap();
    let paths = crate::cadence::CadencePaths {
        models: std::env::var("SEEX_PREVIEW_MODELS").ok(),
        ..Default::default()
    };
    let context = crate::cadence::preview::PreviewContext::new(
        &std::env::temp_dir().join("seex_gallery_test"),
        "gallery",
        &paths,
        false,
        false,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let api = crate::easyeda::EasyedaApi::new();
    for id in ids.split_whitespace() {
        let part =
            match runtime.block_on(crate::cadence::preview::preview_part(&context, id, |_| {})) {
                Ok(part) => part,
                Err(err) => {
                    println!("== {id} FAILED {err}");
                    continue;
                }
            };
        let mut text = String::new();
        let _ = writeln!(
            text,
            "I {id} | {} | {} | {}",
            part.title, part.package, part.category
        );
        // EasyEDA's own drawing, before any seex change.
        if let Ok(data) = runtime.block_on(api.get_component_data(id)) {
            if let Ok(raw) = crate::kicad::build_ki_symbol(&data, "raw", String::new()) {
                let mut units = vec![KiSymbolUnit {
                    pins: raw.pins.clone(),
                    rectangles: raw.rectangles.clone(),
                    circles: raw.circles.clone(),
                    arcs: raw.arcs.clone(),
                    polylines: raw.polylines.clone(),
                    texts: raw.texts.clone(),
                }];
                units.extend(raw.units.iter().cloned());
                let mut dx = 0.0;
                for unit in &units {
                    let mut max_x = f64::MIN;
                    let mut put = |x: f64| max_x = max_x.max(x);
                    for r in &unit.rectangles {
                        let _ = writeln!(
                            text,
                            "raw R {} {} {} {}",
                            r.x1 + dx,
                            -r.y1,
                            r.x2 + dx,
                            -r.y2
                        );
                        put(r.x1);
                        put(r.x2);
                    }
                    for c in &unit.circles {
                        let _ = writeln!(text, "raw C {} {} {}", c.cx + dx, -c.cy, c.radius);
                        put(c.cx + c.radius);
                    }
                    for a in &unit.arcs {
                        let _ = writeln!(
                            text,
                            "raw A {} {} {} {} {} {}",
                            a.start_x + dx,
                            -a.start_y,
                            a.mid_x + dx,
                            -a.mid_y,
                            a.end_x + dx,
                            -a.end_y
                        );
                        put(a.start_x.max(a.end_x).max(a.mid_x));
                    }
                    for p in &unit.polylines {
                        let points: Vec<String> = p
                            .points
                            .iter()
                            .map(|q| format!("{} {}", q.0 + dx, -q.1))
                            .collect();
                        let _ = writeln!(text, "raw L {}", points.join(" "));
                        for q in &p.points {
                            put(q.0);
                        }
                    }
                    for t in &unit.texts {
                        let _ = writeln!(text, "raw T {} {} {}", t.x + dx, -t.y, t.text);
                    }
                    for pin in &unit.pins {
                        let angle = ((180 + pin.rotation) as f64).to_radians();
                        let (bx, by) = (
                            pin.pos_x + pin.length * angle.cos(),
                            pin.pos_y + pin.length * angle.sin(),
                        );
                        let _ = writeln!(
                            text,
                            "raw P {} {} {} {} {}",
                            pin.pos_x + dx,
                            -pin.pos_y,
                            bx + dx,
                            -by,
                            pin.number
                        );
                        put(pin.pos_x);
                    }
                    dx += (max_x - dx).max(0.0) + 40.0;
                }
            }
        }
        match part.symbol.as_ref().map(|s| &s[0]) {
            Ok(s) => {
                let _ = writeln!(text, "V {}", s.value);
                for r in &s.rects {
                    let _ = writeln!(text, "cap R {} {} {} {}", r.0, r.1, r.2, r.3);
                }
                for (a, b) in &s.lines {
                    let _ = writeln!(text, "cap L {} {} {} {}", a.0, a.1, b.0, b.1);
                }
                for (points, _) in &s.polygons {
                    let mut p: Vec<String> =
                        points.iter().map(|q| format!("{} {}", q.0, q.1)).collect();
                    if let Some(first) = p.first().cloned() {
                        p.push(first);
                    }
                    let _ = writeln!(text, "cap L {}", p.join(" "));
                }
                for e in &s.ellipses {
                    let _ = writeln!(text, "cap E {} {} {} {}", e.0, e.1, e.2, e.3);
                }
                for arc in &s.arcs {
                    let p: Vec<String> = crate::cadence::preview::arc_points(arc, 32)
                        .iter()
                        .map(|q| format!("{} {}", q.0, q.1))
                        .collect();
                    let _ = writeln!(text, "cap L {}", p.join(" "));
                }
                for t in &s.texts {
                    let _ = writeln!(text, "cap T {} {} {}", t.0, t.1, t.2);
                }
                for pin in &s.pins {
                    let _ = writeln!(
                        text,
                        "cap P {} {} {} {} {}",
                        pin.hot.0, pin.hot.1, pin.start.0, pin.start.1, pin.name
                    );
                }
                let off = s
                    .pins
                    .iter()
                    .filter(|p| p.hot.0 % 10 != 0 || p.hot.1 % 10 != 0)
                    .count();
                println!(
                    "== {id} {} [{}] {} value {:?} pins {} off-grid {off} rects {:?}",
                    part.title,
                    part.package,
                    part.category,
                    s.value,
                    s.pins.len(),
                    s.rects
                );
            }
            Err(err) => println!("== {id} {} symbol error {err}", part.title),
        }
        if let Err(err) = &part.model {
            println!("   model error {err}");
        }
        for note in &part.notes {
            println!("   note: {note}");
        }
        std::fs::write(out.join(format!("{id}.txt")), text).unwrap();
        use crate::cadence::preview::{Camera, board_scene, render};
        let (scene, focus) =
            board_scene(part.footprint.as_ref().ok(), part.model.as_ref().ok(), true);
        let (w, h) = (400, 300);
        let rgba = render(
            &scene,
            Some(focus),
            &Camera::default(),
            w,
            h,
            2,
            [30, 32, 38],
        );
        let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
        for px in rgba.chunks(4) {
            ppm.extend_from_slice(&px[..3]);
        }
        std::fs::write(out.join(format!("{id}_iso.ppm")), ppm).unwrap();
    }
}

/// Renders STEP files from several sides (review of model clean-up):
/// `set SEEX_RENDER_FILES=a.step;b.step` then
/// `cargo test -- --ignored render_step_files --nocapture`; writes `<file>_<view>.ppm`.
#[test]
#[ignore]
fn render_step_files() {
    use crate::cadence::preview::{Camera, render};
    let Ok(files) = std::env::var("SEEX_RENDER_FILES") else {
        return;
    };
    for file in files.split(';').filter(|f| !f.is_empty()) {
        let data = std::fs::read(file).unwrap();
        let Some(mesh) = crate::cadence::step_mesh::tessellate(&data) else {
            println!("{file}: not tessellated");
            continue;
        };
        for (view, yaw, pitch, zoom) in [
            ("iso", -0.6, 0.75, 1.0),
            ("side", 0.0, 0.0, 1.0),
            ("side2", 1.57, 0.0, 1.0),
            ("side3", -1.57, 0.0, 1.0),
            ("side4", std::f32::consts::PI, 0.0, 1.0),
            ("bottom", 0.0, -1.57, 1.0),
            ("under", -0.6, -0.75, 1.0),
        ] {
            let camera = Camera {
                yaw,
                pitch,
                zoom,
                ..Camera::default()
            };
            let (w, h) = (480, 360);
            let rgba = render(&mesh, None, &camera, w, h, 2, [30, 32, 38]);
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            for px in rgba.chunks(4) {
                ppm.extend_from_slice(&px[..3]);
            }
            std::fs::write(format!("{file}_{view}.ppm"), ppm).unwrap();
        }
    }
}

/// EasyEDA's footprint graphics and pads of real parts, in mm (Y up):
/// `set SEEX_SILK_IDS=C25744 C1525` then
/// `cargo test -- --ignored print_easyeda_silkscreen --nocapture`.
#[test]
#[ignore]
fn print_easyeda_silkscreen() {
    let Ok(ids) = std::env::var("SEEX_SILK_IDS") else {
        return;
    };
    const PX: f64 = 0.254;
    let api = crate::easyeda::EasyedaApi::new();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    for id in ids.split_whitespace() {
        let component = match runtime.block_on(api.get_component_data(id)) {
            Ok(component) => component,
            Err(err) => {
                println!("{id}: {err}");
                continue;
            }
        };
        let fp = crate::kicad::build_ki_footprint(&component, id).unwrap();
        println!("== {id} {}", component.package);
        for pad in &fp.pads {
            println!(
                "pad {} at ({:.3}, {:.3}) size {:.3} x {:.3} rot {}",
                pad.number,
                pad.pos_x * PX,
                -pad.pos_y * PX,
                pad.size_x * PX,
                pad.size_y * PX,
                pad.rotation
            );
        }
        for l in &fp.lines {
            println!(
                "line {} w {:.3}: ({:.3}, {:.3}) - ({:.3}, {:.3})",
                l.layer,
                l.width * PX,
                l.start_x * PX,
                -l.start_y * PX,
                l.end_x * PX,
                -l.end_y * PX
            );
        }
        for a in &fp.arcs {
            println!("arc {} w {:.3}", a.layer, a.width * PX);
        }
        for c in &fp.circles {
            println!(
                "circle {} at ({:.3}, {:.3})",
                c.layer,
                c.center_x * PX,
                -c.center_y * PX
            );
        }
    }
}

#[test]
fn silkscreen_strokes_keep_their_minimum() {
    use crate::cadence::allegro::silk_stroke;
    assert!((silk_stroke(1.0) - 0.15).abs() < 1e-9);
    assert!((silk_stroke(0.6) - 0.10).abs() < 1e-9);
}

/// A quarter-ring custom pad (the ground pads of 4013 electret mics): its bounding
/// box centre is off the copper, so the pin must move onto the ring.
#[test]
fn custom_arc_pad_pin_sits_on_its_copper() {
    let mut footprint = sample_footprint();
    let mut points = String::new();
    for i in 0..=20 {
        let a = (3.46_f64 + (86.54 - 3.46) * i as f64 / 20.0).to_radians();
        points.push_str(&format!(
            "(xy {:.4} {:.4}) ",
            1.654 * a.cos(),
            -1.654 * a.sin()
        ));
    }
    for i in 0..=20 {
        let a = (85.03_f64 - (85.03 - 4.97) * i as f64 / 20.0).to_radians();
        points.push_str(&format!(
            "(xy {:.4} {:.4}) ",
            1.155 * a.cos(),
            -1.155 * a.sin()
        ));
    }
    footprint.pads = vec![KiPad {
        number: "2".into(),
        pad_type: PadType::Smd,
        shape: PadShape::Custom,
        pos_x: 0.0,
        pos_y: 0.0,
        size_x: 6.1,
        size_y: 6.1,
        rotation: 0.0,
        layers: vec!["F.Cu".into(), "F.Paste".into(), "F.Mask".into()],
        drill: None,
        polygon: Some(format!("(primitives (gr_poly (pts {points}) (width 0)))")),
    }];
    let fp = build_allegro_footprint(&footprint, "arc_test", "U?");
    let pad = &fp.drawing.pads[0];
    let r = (pad.x * pad.x + pad.y * pad.y).sqrt();
    assert!(
        (r - 1.4045).abs() < 0.03,
        "pin at ({}, {}), r = {r}",
        pad.x,
        pad.y
    );
    assert!(
        pad.x > 0.0 && pad.y > 0.0,
        "Y up: the ring quarter is upper right"
    );
    // The outline is pin-relative: back in footprint coordinates it is the ring.
    for (x, y) in crate::cadence::preview::pad_outline(pad) {
        let r = (x * x + y * y).sqrt();
        assert!(r > 1.15 && r < 1.66, "outline point r = {r}");
    }
    assert!(fp.script.contains(&format!(
        "seex_pin(\"{}\" \"2\" {} {} 0.0000)",
        pad.padstack,
        crate::cadence::allegro::f(pad.x),
        crate::cadence::allegro::f(pad.y)
    )));
}

/// Build a footprint from datasheet dimensions with Allegro (needs Cadence):
/// `SEEX_DATASHEET` names a JSON spec, `SEEX_SCRATCH` the output folder.
///
/// ```json
/// {"name": "sot23-8_p0p8", "prefix": "SOT", "pins": 8, "pitch": 0.8,
///  "span": [2.8, 3.0], "terminal": [0.32, 0.48], "width": [0.30, 0.40],
///  "body": [1.6, 3.25], "height": 1.30, "refdes": "U",
///  "model": "D:/Libraries/3D_Models/06_Transistors_Discretes/SOT23-8_P0P8.step"}
/// ```
///
/// Dual rows only (pins down the left, then up the right); the model must be in
/// IPC-7351B zero orientation, like KiCad's.
#[test]
#[ignore]
fn datasheet_footprint() {
    use crate::cadence::ipc7351::{self, Dim, Layout, Package};
    let (Ok(spec), Ok(output)) = (
        std::env::var("SEEX_DATASHEET"),
        std::env::var("SEEX_SCRATCH"),
    ) else {
        return;
    };
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(spec).unwrap()).unwrap();
    let num = |key: &str| spec[key].as_f64().unwrap_or_else(|| panic!("{key}"));
    let dim = |key: &str| {
        Dim::new(
            spec[key][0].as_f64().unwrap(),
            spec[key][1].as_f64().unwrap(),
        )
    };
    let name = spec["name"].as_str().unwrap().to_string();
    let pins = spec["pins"].as_u64().unwrap() as usize;
    let pitch = num("pitch");
    let per_side = pins / 2;
    let left: Vec<f64> = (0..per_side)
        .map(|i| (((per_side as f64 - 1.0) / 2.0 - i as f64) * pitch * 100.0).round() / 100.0)
        .collect();
    let right: Vec<f64> = left.iter().rev().copied().collect();
    let package = Package {
        prefix: Box::leak(
            spec["prefix"]
                .as_str()
                .unwrap()
                .to_string()
                .into_boxed_str(),
        ),
        layout: Layout::Dual { left, right },
        pitch,
        span: dim("span"),
        terminal: dim("terminal"),
        width: dim("width"),
        tab: None,
        body: (
            spec["body"][0].as_f64().unwrap(),
            spec["body"][1].as_f64().unwrap(),
        ),
        height: num("height"),
        exposed_pad: None,
        goals: if pitch > 0.625 {
            ipc7351::GULL_WING
        } else {
            ipc7351::GULL_WING_FINE
        },
        polarized: false,
        source: "the datasheet",
        kicad: Vec::new(),
    };
    let pattern = ipc7351::datasheet_land_pattern(package).unwrap();
    println!("{}", pattern.summary());
    let model = spec["model"].as_str().map(std::path::PathBuf::from);
    let model_file = model
        .as_ref()
        .and_then(|m| m.file_name())
        .map(|f| f.to_string_lossy().to_string());
    let model_dir = model
        .as_ref()
        .and_then(|m| m.parent())
        .map(|d| d.to_path_buf());
    let step = match (&model_file, &model_dir) {
        (Some(file), Some(dir)) => {
            assert!(dir.join(file).exists(), "model {file} not found");
            Some(crate::cadence::allegro::StepModel {
                file,
                dir,
                transform: Default::default(),
            })
        }
        _ => None,
    };
    let refdes = spec["refdes"].as_str().unwrap_or("U");
    let fp = crate::cadence::allegro::build_allegro_footprint_with(
        &pattern.footprint,
        &name,
        refdes,
        step,
    );
    for warning in &fp.warnings {
        println!("warning: {warning}");
    }
    let output = std::path::PathBuf::from(output);
    let tools = crate::cadence::tools::CadenceTools::locate(None, None).unwrap();
    let (dir, notes) = tools
        .build_footprint(&name, &fp.script, &output.join("work"))
        .unwrap();
    for note in &notes {
        println!("note: {note}");
    }
    crate::cadence::tools::collect_footprint_files(
        &dir,
        &name,
        &output.join("footprints"),
        &output.join("padstacks"),
    )
    .unwrap();
    println!("built {name} in {}", output.display());
}
