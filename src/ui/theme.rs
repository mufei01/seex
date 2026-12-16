//! The seex palette and font plumbing, in the soft light theme.
//!
//! Every colour and corner radius the pages ask for comes through here, so the
//! whole window — panels, rows, buttons, chips and the window chrome — shares
//! one calm look: a light neutral page, white cards, thin hairlines instead of
//! ink outlines, soft shadows and low-saturation accents.
//!
//! Six muted accent themes are offered: mist blue, pine green, wisteria purple,
//! amber, slate and clay.

use gpui::*;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// egui drew at 24pt for a 32px row; GPUI measures in pixels, so keep the same
/// reduction the old UI applied to every font size it asked for. The result is
/// rounded to whole pixels: a fractional size rasterises with blurry stems.
pub const FONT_SCALE_FROM_CURRENT: f32 = 0.75;

static DARK_MODE: AtomicBool = AtomicBool::new(false);
static THEME_PRESET: AtomicU8 = AtomicU8::new(0);

/// Corner radii: a gentle rounding that does not fight the flat chrome.
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 8.0;
pub const RADIUS_LG: f32 = 12.0;

/// Width of the hairline every panel and control carries.
pub const BORDER: f32 = 1.0;
/// Width of the outline list rows and chips carry.
pub const BORDER_SM: f32 = 1.0;
/// The window itself is a flat card with a one-pixel hairline.
pub const WINDOW_RADIUS: f32 = 10.0;
pub const WINDOW_BORDER: f32 = 1.0;

/// The soft theme is the app's look on this branch: it restyles the whole
/// window, not just the accent colour.
pub fn is_comic() -> bool {
    true
}

pub fn set_dark_mode(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
}

pub fn is_dark_mode() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn detect_dark_mode() -> bool {
    matches!(dark_light::detect(), Ok(dark_light::Mode::Dark))
}

/// One of the six muted accent themes: the id the config stores and the two
/// colours it carries — the primary accent and the pale wash used for chips
/// and secondary surfaces.
struct SoftTheme {
    id: &'static str,
    primary: [u8; 3],
    accent: [u8; 3],
}

const THEMES: [SoftTheme; 6] = [
    SoftTheme {
        id: "blue",
        primary: [74, 110, 158],
        accent: [176, 196, 220],
    },
    SoftTheme {
        id: "green",
        primary: [63, 123, 102],
        accent: [178, 205, 190],
    },
    SoftTheme {
        id: "purple",
        primary: [122, 107, 158],
        accent: [196, 186, 220],
    },
    SoftTheme {
        id: "amber",
        primary: [160, 122, 64],
        accent: [220, 200, 160],
    },
    SoftTheme {
        id: "slate",
        primary: [90, 102, 114],
        accent: [200, 206, 212],
    },
    SoftTheme {
        id: "clay",
        primary: [154, 112, 98],
        accent: [220, 196, 184],
    },
];

/// The six themes as `(id, English label, Chinese label)`, for the preset grid
/// on the More page.
pub const PRESETS: [(&str, &str, &str); 6] = [
    ("blue", "Mist blue", "雾蓝"),
    ("green", "Pine green", "松绿"),
    ("purple", "Wisteria", "藤紫"),
    ("amber", "Amber", "琥珀"),
    ("slate", "Slate", "石墨"),
    ("clay", "Clay", "陶土"),
];

/// The canonical theme id for a stored name. The loud comic preset names and
/// older aliases fold onto the nearest soft accent, so settings saved before
/// this palette still select a sensible theme (the old default `pink` becomes
/// the default mist blue).
pub fn normalize_theme_name(theme: &str) -> String {
    match theme.to_ascii_lowercase().as_str() {
        "blue" | "royal" | "ocean" | "cobalt" | "indigo" | "pink" => "blue",
        "green" | "forest" | "mint" | "neon" | "teal" => "green",
        "purple" | "mauve" | "violet" => "purple",
        "amber" | "sunset" => "amber",
        "slate" | "graphite" => "slate",
        "clay" | "crimson" | "coral" | "rose" => "clay",
        _ => "blue",
    }
    .to_string()
}

pub fn theme_index(theme: &str) -> u8 {
    let normalized = normalize_theme_name(theme);
    THEMES
        .iter()
        .position(|entry| entry.id == normalized)
        .unwrap_or(0) as u8
}

pub fn set_theme_index(index: u8) {
    THEME_PRESET.store(index, Ordering::Relaxed);
}

pub fn current_theme_index() -> u8 {
    THEME_PRESET.load(Ordering::Relaxed)
}

fn current_theme() -> &'static SoftTheme {
    &THEMES[(current_theme_index() as usize).min(THEMES.len() - 1)]
}

pub fn scaled_font(size: f32) -> f32 {
    (size * FONT_SCALE_FROM_CURRENT).round()
}

fn rgb8(r: u8, g: u8, b: u8) -> Rgba {
    rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32)
}

fn blend(over: Rgba, under: Rgba, amount: f32) -> Rgba {
    let mix = |a: f32, b: f32| a * (1.0 - amount) + b * amount;
    Rgba {
        r: mix(over.r, under.r),
        g: mix(over.g, under.g),
        b: mix(over.b, under.b),
        a: 1.0,
    }
}

/// The text ink the soft skin uses: a dark slate, not pure black.
pub fn ink() -> Rgba {
    rgb8(0x24, 0x29, 0x2f)
}

/// The light neutral page the cards sit on.
pub fn paper() -> Rgba {
    rgb8(0xF3, 0xF5, 0xF8)
}

/// The white cards and panels.
pub fn card() -> Rgba {
    rgb8(0xFF, 0xFF, 0xFF)
}

/// The pale wash of the current theme (chips, secondary surfaces).
pub fn accent() -> Rgba {
    let color = current_theme().accent;
    rgb8(color[0], color[1], color[2])
}

pub fn primary() -> Rgba {
    let color = current_theme().primary;
    rgb8(color[0], color[1], color[2])
}

pub fn app_bg() -> Rgba {
    paper()
}

pub fn surface() -> Rgba {
    card()
}

pub fn row_bg() -> Rgba {
    rgb8(0xFB, 0xFC, 0xFD)
}

/// The hairline around panels and controls: a soft grey, not ink.
pub fn border() -> Rgba {
    rgb8(0xD5, 0xDB, 0xE2)
}

pub fn subtle_border() -> Rgba {
    rgb8(0xE3, 0xE8, 0xED)
}

pub fn success() -> Rgba {
    rgb8(0x2E, 0x8B, 0x62)
}

pub fn danger() -> Rgba {
    rgb8(0xB8, 0x4A, 0x4A)
}

pub fn muted() -> Rgba {
    rgb8(0x6B, 0x72, 0x80)
}

pub fn text_color() -> Rgba {
    ink()
}

pub fn field_bg() -> Rgba {
    rgb8(0xF7, 0xF9, 0xFB)
}

pub fn widget_hover_bg() -> Rgba {
    blend(primary(), white(), 0.86)
}

pub fn top_bar_button_bg() -> Rgba {
    rgb8(0xF7, 0xF9, 0xFB)
}

pub fn top_bar_hover() -> Rgba {
    blend(primary(), white(), 0.86)
}

/// A pastel wash for chips: mostly white with a hint of the chip's colour.
pub fn chip_bg(color: Rgba) -> Rgba {
    let wash = |channel: f32| channel * 0.22 + 0.78;
    Rgba {
        r: wash(color.r),
        g: wash(color.g),
        b: wash(color.b),
        a: 1.0,
    }
}

/// The filled part of a progress bar: strong enough to read as progress, light
/// enough that the message printed over it stays legible.
pub fn progress_fill() -> Rgba {
    Rgba {
        a: 0.85,
        ..primary()
    }
}

pub fn white() -> Rgba {
    rgb(0xffffff)
}

/// A faint drop shadow under buttons, chips, rows and inputs: blurred and
/// barely visible so the chrome reads as flat and calm.
pub fn shadow_sm() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: Rgba { a: 0.07, ..ink() }.into(),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// The soft lifted shadow for the floating editor windows and the modal card.
pub fn hard_shadow(_offset: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: Rgba { a: 0.18, ..ink() }.into(),
        offset: point(px(0.0), px(8.0)),
        blur_radius: px(24.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// A `#RRGGBB` triple as the `Hsla` the colour picker works in.
pub fn hsla_of(color: [u8; 3]) -> Hsla {
    let packed = ((color[0] as u32) << 16) | ((color[1] as u32) << 8) | color[2] as u32;
    rgb(packed).into()
}

/// The reverse, dropping the alpha: the exporter and the config both store
/// three opaque bytes.
pub fn rgb_of(color: Hsla) -> [u8; 3] {
    let rgba: Rgba = color.into();
    let channel = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
    [channel(rgba.r), channel(rgba.g), channel(rgba.b)]
}
