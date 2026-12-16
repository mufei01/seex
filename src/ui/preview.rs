//! Canvas previews of the parsed KiCad symbols and footprints the viewer shows.
//!
//! Everything is drawn in screen pixels: the KiCad coordinates (millimetres,
//! Y up for symbols, Y down for footprints) are projected onto the preview box
//! once, and every shape becomes a polyline — circles included — so one drawing
//! path covers them all. Text is overlaid as positioned divs, because the canvas
//! cannot lay out glyphs.

use gpui::*;

use crate::library_view::{FootprintEntry, SymbolEntry};
use crate::ui::theme;

const ARC_SEGMENTS: usize = 28;
const CIRCLE_SEGMENTS: usize = 36;
/// Pins busier than this get no numbers: the labels would only collide.
const MAX_PIN_LABELS: usize = 40;

/// The copper colour a pad is painted in.
fn copper() -> Rgba {
    rgb(0xc87137)
}

/// Projects KiCad coordinates onto the preview box: `min_x/min_y/max_x/max_y`
/// are the drawing's bounds in KiCad units, `y_up` says whether Y grows upwards
/// (symbols do, footprints do not). The drawing is scaled to fit and centred.
struct Transform {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    min_y: f64,
    max_y: f64,
    y_up: bool,
}

impl Transform {
    fn new(
        min_x: f64,
        min_y: f64,
        max_x: f64,
        max_y: f64,
        width: f32,
        height: f32,
        y_up: bool,
    ) -> Self {
        let span_x = (max_x - min_x).max(1e-6);
        let span_y = (max_y - min_y).max(1e-6);
        let scale = ((width as f64) / span_x).min((height as f64) / span_y) * 0.9;
        Self {
            scale,
            offset_x: (width as f64 - span_x * scale) / 2.0 - min_x * scale,
            offset_y: (height as f64 - span_y * scale) / 2.0,
            min_y,
            max_y,
            y_up,
        }
    }

    fn px(&self, x: f64, y: f64) -> Point<Pixels> {
        let screen_y = if self.y_up {
            self.offset_y + (self.max_y - y) * self.scale
        } else {
            self.offset_y + (y - self.min_y) * self.scale
        };
        point(
            px((self.offset_x + x * self.scale) as f32),
            px(screen_y as f32),
        )
    }
}

/// One shape in screen pixels, ready to paint: a polyline, closed or open.
/// `fill` paints the body first; the stroke always runs over it.
struct PreviewItem {
    points: Vec<Point<Pixels>>,
    width: f32,
    fill: bool,
    fill_color: Rgba,
    stroke_color: Rgba,
}

impl PreviewItem {
    fn paint(&self, window: &mut Window) {
        if self.points.len() < 2 {
            return;
        }
        if self.fill {
            let mut path = PathBuilder::fill();
            path.add_polygon(&self.points, true);
            if let Ok(path) = path.build() {
                window.paint_path(path, self.fill_color);
            }
        }
        let mut path = PathBuilder::stroke(px(self.width.max(0.75)));
        path.move_to(self.points[0]);
        for next in &self.points[1..] {
            path.line_to(*next);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, self.stroke_color);
        }
    }
}

/// The frame every preview sits in: an ink outline around the paper the drawing
/// is printed on, with the canvas and the text overlay inside.
fn preview_frame(width: f32, height: f32, body: Div) -> AnyElement {
    div()
        .w(px(width))
        .h(px(height))
        .bg(theme::border())
        .rounded(px(theme::RADIUS_SM))
        .p(px(2.0))
        .child(
            div()
                .relative()
                .size_full()
                .bg(theme::row_bg())
                .rounded(px(theme::RADIUS_SM - 2.0))
                .overflow_hidden()
                .child(body),
        )
        .into_any_element()
}

/// A piece of text overlaid on the canvas, centred on its point as well as a
/// fixed-width glyph measure allows.
struct PreviewText {
    text: String,
    x: f32,
    y: f32,
    size: f32,
    color: Rgba,
    bold: bool,
}

impl PreviewText {
    fn element(&self) -> AnyElement {
        // Centre the text on its point: about 0.55 of the font size per glyph.
        let width = self.text.chars().count() as f32 * self.size * 0.55;
        div()
            .absolute()
            .left(px(self.x - width / 2.0))
            .top(px(self.y - self.size / 2.0))
            .whitespace_nowrap()
            .text_size(px(self.size))
            .font_weight(if self.bold {
                FontWeight::BOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(self.color)
            .child(self.text.clone())
            .into_any_element()
    }
}

/// The symbol drawing, scaled to `width × height`.
pub fn symbol_preview(symbol: &SymbolEntry, width: f32, height: f32) -> AnyElement {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    let mut extend = |x: f64, y: f64| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };

    for rect in &symbol.rectangles {
        extend(rect.x1.min(rect.x2), rect.y1.min(rect.y2));
        extend(rect.x1.max(rect.x2), rect.y1.max(rect.y2));
    }
    for circle in &symbol.circles {
        extend(circle.cx - circle.radius, circle.cy - circle.radius);
        extend(circle.cx + circle.radius, circle.cy + circle.radius);
    }
    for arc in &symbol.arcs {
        extend(arc.start_x, arc.start_y);
        extend(arc.mid_x, arc.mid_y);
        extend(arc.end_x, arc.end_y);
    }
    for polyline in &symbol.polylines {
        for (x, y) in &polyline.points {
            extend(*x, *y);
        }
    }
    for pin in &symbol.pins {
        extend(pin.pos_x, pin.pos_y);
        let (end_x, end_y) = pin_endpoint(pin);
        extend(end_x, end_y);
    }
    for text in &symbol.texts {
        extend(text.x, text.y);
    }

    if min_x > max_x {
        return preview_frame(
            width,
            height,
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(theme::muted())
                .child("—"),
        );
    }

    let transform = Transform::new(min_x, min_y, max_x, max_y, width, height, true);
    let items = symbol_items(symbol, &transform);
    let texts = symbol_texts(symbol, &transform);

    let canvas = canvas(
        |bounds, _window, _cx| bounds,
        move |bounds, _element_bounds, window, _cx| {
            for item in &items {
                let shifted = PreviewItem {
                    points: item
                        .points
                        .iter()
                        .map(|point| bounds.origin + *point)
                        .collect(),
                    width: item.width,
                    fill: item.fill,
                    fill_color: item.fill_color,
                    stroke_color: item.stroke_color,
                };
                shifted.paint(window);
            }
        },
    );

    let mut body = div().size_full().child(canvas);
    for text in texts {
        body = body.child(text.element());
    }
    preview_frame(width, height, body)
}

/// The footprint drawing, scaled to `width × height`.
pub fn footprint_preview(footprint: &FootprintEntry, width: f32, height: f32) -> AnyElement {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    let mut extend = |x: f64, y: f64| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };

    for pad in &footprint.pads {
        let drill = pad
            .drill
            .as_ref()
            .map(|drill| drill.diameter / 2.0)
            .unwrap_or(0.0);
        let half_x = (pad.size_x / 2.0).max(drill);
        let half_y = (pad.size_y / 2.0).max(drill);
        extend(pad.pos_x - half_x, pad.pos_y - half_y);
        extend(pad.pos_x + half_x, pad.pos_y + half_y);
    }
    for line in &footprint.lines {
        extend(line.start_x, line.start_y);
        extend(line.end_x, line.end_y);
    }
    for circle in &footprint.circles {
        let radius = (circle.end_x - circle.center_x).hypot(circle.end_y - circle.center_y);
        extend(circle.center_x - radius, circle.center_y - radius);
        extend(circle.center_x + radius, circle.center_y + radius);
    }
    for arc in &footprint.arcs {
        extend(arc.start_x, arc.start_y);
        extend(arc.mid_x, arc.mid_y);
        extend(arc.end_x, arc.end_y);
    }
    for text in &footprint.texts {
        extend(text.pos_x, text.pos_y);
    }

    if min_x > max_x {
        return preview_frame(
            width,
            height,
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(theme::muted())
                .child("—"),
        );
    }

    let transform = Transform::new(min_x, min_y, max_x, max_y, width, height, false);
    let items = footprint_items(footprint, &transform);
    let texts = footprint_texts(footprint, &transform);

    let canvas = canvas(
        |bounds, _window, _cx| bounds,
        move |bounds, _element_bounds, window, _cx| {
            for item in &items {
                let shifted = PreviewItem {
                    points: item
                        .points
                        .iter()
                        .map(|point| bounds.origin + *point)
                        .collect(),
                    width: item.width,
                    fill: item.fill,
                    fill_color: item.fill_color,
                    stroke_color: item.stroke_color,
                };
                shifted.paint(window);
            }
        },
    );

    let mut body = div().size_full().child(canvas);
    for text in texts {
        body = body.child(text.element());
    }
    preview_frame(width, height, body)
}

/// The end of a pin's drawn length: KiCad pins run from their connection point
/// towards the body, in the direction of their orientation (0° = +X, 90° = +Y).
fn pin_endpoint(pin: &crate::kicad::KiPin) -> (f64, f64) {
    let angle = (pin.rotation as f64).to_radians();
    (
        pin.pos_x + angle.cos() * pin.length,
        pin.pos_y + angle.sin() * pin.length,
    )
}

fn symbol_items(symbol: &SymbolEntry, transform: &Transform) -> Vec<PreviewItem> {
    let mut items = Vec::new();
    let stroke = theme::text_color();
    let body_fill = theme::white();

    for rect in &symbol.rectangles {
        let points = rectangle_points(rect.x1, rect.y1, rect.x2, rect.y2, transform);
        items.push(PreviewItem {
            points,
            width: stroke_px(rect.stroke_width, transform),
            fill: rect.fill,
            fill_color: body_fill,
            stroke_color: stroke,
        });
    }
    for circle in &symbol.circles {
        let points = circle_points(circle.cx, circle.cy, circle.radius, transform);
        items.push(PreviewItem {
            points,
            width: stroke_px(circle.stroke_width, transform),
            fill: circle.fill,
            fill_color: body_fill,
            stroke_color: stroke,
        });
    }
    for polyline in &symbol.polylines {
        let points: Vec<Point<Pixels>> = polyline
            .points
            .iter()
            .map(|(x, y)| transform.px(*x, *y))
            .collect();
        items.push(PreviewItem {
            points,
            width: stroke_px(polyline.stroke_width, transform),
            fill: polyline.fill,
            fill_color: body_fill,
            stroke_color: stroke,
        });
    }
    for arc in &symbol.arcs {
        let points = arc_points(
            arc.start_x,
            arc.start_y,
            arc.mid_x,
            arc.mid_y,
            arc.end_x,
            arc.end_y,
            transform,
        );
        items.push(PreviewItem {
            points,
            width: stroke_px(arc.stroke_width, transform),
            fill: false,
            fill_color: body_fill,
            stroke_color: stroke,
        });
    }
    for pin in &symbol.pins {
        let (end_x, end_y) = pin_endpoint(pin);
        items.push(PreviewItem {
            points: vec![
                transform.px(pin.pos_x, pin.pos_y),
                transform.px(end_x, end_y),
            ],
            width: 1.5,
            fill: false,
            fill_color: body_fill,
            stroke_color: stroke,
        });
    }
    items
}

fn symbol_texts(symbol: &SymbolEntry, transform: &Transform) -> Vec<PreviewText> {
    let mut texts = Vec::new();
    if symbol.pins.len() <= MAX_PIN_LABELS {
        for pin in &symbol.pins {
            if pin.number.trim().is_empty() {
                continue;
            }
            // Just outside the connection point, away from the body.
            let angle = (pin.rotation as f64).to_radians();
            let x = pin.pos_x - angle.cos() * 1.4;
            let y = pin.pos_y - angle.sin() * 1.4;
            let point = transform.px(x, y);
            texts.push(PreviewText {
                text: pin.number.clone(),
                x: point.x.as_f32(),
                y: point.y.as_f32(),
                size: 10.0,
                color: theme::muted(),
                bold: false,
            });
        }
    }
    for text in &symbol.texts {
        let point = transform.px(text.x, text.y);
        texts.push(PreviewText {
            text: text.text.clone(),
            x: point.x.as_f32(),
            y: point.y.as_f32(),
            size: 12.0,
            color: theme::text_color(),
            bold: true,
        });
    }
    texts
}

fn footprint_items(footprint: &FootprintEntry, transform: &Transform) -> Vec<PreviewItem> {
    let mut items = Vec::new();
    let ink = theme::text_color();
    let copper_fill = copper();

    for pad in &footprint.pads {
        let points = match pad.shape {
            crate::kicad::PadShape::Circle => circle_points(
                pad.pos_x,
                pad.pos_y,
                (pad.size_x.max(pad.size_y) / 2.0).max(0.05),
                transform,
            ),
            _ => rotated_rectangle_points(
                pad.pos_x,
                pad.pos_y,
                pad.size_x,
                pad.size_y,
                pad.rotation,
                transform,
            ),
        };
        items.push(PreviewItem {
            points,
            width: 1.0,
            fill: true,
            fill_color: copper_fill,
            stroke_color: ink,
        });
        // The drill shows as a hole through the pad.
        if let Some(drill) = &pad.drill {
            let radius = (drill.diameter / 2.0).max(0.05);
            items.push(PreviewItem {
                points: circle_points(pad.pos_x, pad.pos_y, radius, transform),
                width: 1.0,
                fill: true,
                fill_color: theme::row_bg(),
                stroke_color: ink,
            });
        }
    }

    for line in &footprint.lines {
        let color = if line.layer.eq_ignore_ascii_case("F.Fab") {
            theme::muted()
        } else {
            ink
        };
        items.push(PreviewItem {
            points: vec![
                transform.px(line.start_x, line.start_y),
                transform.px(line.end_x, line.end_y),
            ],
            width: stroke_px(line.width, transform),
            fill: false,
            fill_color: ink,
            stroke_color: color,
        });
    }
    for circle in &footprint.circles {
        let radius = (circle.end_x - circle.center_x).hypot(circle.end_y - circle.center_y);
        let color = if circle.layer.eq_ignore_ascii_case("F.Fab") {
            theme::muted()
        } else {
            ink
        };
        items.push(PreviewItem {
            points: circle_points(circle.center_x, circle.center_y, radius, transform),
            width: stroke_px(circle.width, transform),
            fill: circle.fill,
            fill_color: color,
            stroke_color: color,
        });
    }
    for arc in &footprint.arcs {
        let color = if arc.layer.eq_ignore_ascii_case("F.Fab") {
            theme::muted()
        } else {
            ink
        };
        items.push(PreviewItem {
            points: arc_points(
                arc.start_x,
                arc.start_y,
                arc.mid_x,
                arc.mid_y,
                arc.end_x,
                arc.end_y,
                transform,
            ),
            width: stroke_px(arc.width, transform),
            fill: false,
            fill_color: ink,
            stroke_color: color,
        });
    }
    items
}

fn footprint_texts(footprint: &FootprintEntry, transform: &Transform) -> Vec<PreviewText> {
    let mut texts = Vec::new();
    for pad in &footprint.pads {
        if pad.number.trim().is_empty() {
            continue;
        }
        let point = transform.px(pad.pos_x, pad.pos_y);
        texts.push(PreviewText {
            text: pad.number.clone(),
            x: point.x.as_f32(),
            y: point.y.as_f32(),
            size: 11.0,
            color: theme::white(),
            bold: true,
        });
    }
    for text in &footprint.texts {
        let point = transform.px(text.pos_x, text.pos_y);
        let color = match text.layer.as_str() {
            "F.Fab" => theme::muted(),
            _ => theme::text_color(),
        };
        texts.push(PreviewText {
            text: text.text.clone(),
            x: point.x.as_f32(),
            y: point.y.as_f32(),
            size: 12.0,
            color,
            bold: false,
        });
    }
    texts
}

fn stroke_px(width_mm: f64, transform: &Transform) -> f32 {
    (width_mm * transform.scale).max(0.75) as f32
}

fn rectangle_points(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    transform: &Transform,
) -> Vec<Point<Pixels>> {
    let left = x1.min(x2);
    let right = x1.max(x2);
    let top = y1.min(y2);
    let bottom = y1.max(y2);
    vec![
        transform.px(left, top),
        transform.px(right, top),
        transform.px(right, bottom),
        transform.px(left, bottom),
        transform.px(left, top),
    ]
}

fn rotated_rectangle_points(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    rotation: f64,
    transform: &Transform,
) -> Vec<Point<Pixels>> {
    let angle = rotation.to_radians();
    let (sin, cos) = angle.sin_cos();
    let half_x = width / 2.0;
    let half_y = height / 2.0;
    let corner = |dx: f64, dy: f64| transform.px(x + dx * cos - dy * sin, y + dx * sin + dy * cos);
    vec![
        corner(-half_x, -half_y),
        corner(half_x, -half_y),
        corner(half_x, half_y),
        corner(-half_x, half_y),
        corner(-half_x, -half_y),
    ]
}

fn circle_points(cx: f64, cy: f64, radius: f64, transform: &Transform) -> Vec<Point<Pixels>> {
    let mut points = Vec::with_capacity(CIRCLE_SEGMENTS + 1);
    for index in 0..=CIRCLE_SEGMENTS {
        let angle = index as f64 * 2.0 * std::f64::consts::PI / CIRCLE_SEGMENTS as f64;
        points.push(transform.px(cx + radius * angle.cos(), cy + radius * angle.sin()));
    }
    points
}

/// Samples the arc through its start, mid and end points: the circle the three
/// points sit on, swept the way that passes through the middle point.
fn arc_points(
    start_x: f64,
    start_y: f64,
    mid_x: f64,
    mid_y: f64,
    end_x: f64,
    end_y: f64,
    transform: &Transform,
) -> Vec<Point<Pixels>> {
    let two = 2.0_f64;
    let denominator =
        two * (start_x * (mid_y - end_y) + mid_x * (end_y - start_y) + end_x * (start_y - mid_y));
    if denominator.abs() < 1e-9 {
        // Collinear: the "arc" is a straight line through the three points.
        return vec![
            transform.px(start_x, start_y),
            transform.px(mid_x, mid_y),
            transform.px(end_x, end_y),
        ];
    }
    let norm_start = start_x * start_x + start_y * start_y;
    let norm_mid = mid_x * mid_x + mid_y * mid_y;
    let norm_end = end_x * end_x + end_y * end_y;
    let center_x = (norm_start * (mid_y - end_y)
        + norm_mid * (end_y - start_y)
        + norm_end * (start_y - mid_y))
        / denominator;
    let center_y = (norm_start * (end_x - mid_x)
        + norm_mid * (start_x - end_x)
        + norm_end * (mid_x - start_x))
        / denominator;
    let radius = (start_x - center_x).hypot(start_y - center_y);

    let angle_of = |x: f64, y: f64| (y - center_y).atan2(x - center_x);
    let start_angle = angle_of(start_x, start_y);
    let mid_angle = angle_of(mid_x, mid_y);
    let end_angle = angle_of(end_x, end_y);
    let full = std::f64::consts::TAU;
    let normalize = |angle: f64| angle.rem_euclid(full);

    let counter_clockwise =
        normalize(mid_angle - start_angle) <= normalize(end_angle - start_angle);
    let sweep = if counter_clockwise {
        normalize(end_angle - start_angle)
    } else {
        -normalize(start_angle - end_angle)
    };

    let mut points = Vec::with_capacity(ARC_SEGMENTS + 1);
    for index in 0..=ARC_SEGMENTS {
        let angle = start_angle + sweep * index as f64 / ARC_SEGMENTS as f64;
        points.push(transform.px(
            center_x + radius * angle.cos(),
            center_y + radius * angle.sin(),
        ));
    }
    points
}
