//! The Libraries page: open one library file, see what is inside it, and edit
//! it.
//!
//! KiCad libraries are parsed and previewed. The Altium `.SchLib` and
//! `.PcbLib` are read through the merge reader and edited in place — devices and
//! footprints with their parameters, deletion included — so no other EDA has to
//! be opened. A Cadence `.olb` stays binary: listed, opened, or deleted.

use std::path::{Path, PathBuf};

use gpui::*;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::ScrollableElement;

use crate::altium::merge;
use crate::kicad::KiPad;
use crate::library_view::{self, FootprintEntry};
use crate::ui::app::{FileDialogKind, HintArea, InputSlot, LibraryAction, ParamRowInputs, SeexUi};
use crate::ui::{components, locale, preview, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;
const LIST_WIDTH: f32 = 300.0;
const PREVIEW_WIDTH: f32 = 420.0;
const PREVIEW_HEIGHT: f32 = 280.0;

/// Score a name against a search query. Contiguous substrings rank above
/// in-order subsequence matches, and multiple whitespace-separated tokens must
/// all match. Matching is case-insensitive, so `rp40` finds `RP2040`.
fn fuzzy_name_score(query: &str, name: &str) -> Option<i64> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let lowered_name = name.to_lowercase();
    let mut total = 0i64;
    for token in query.split_whitespace() {
        if let Some(position) = lowered_name.find(token) {
            let start_bonus = if position == 0 { 400 } else { 0 };
            total += 1000 - (position as i64).min(500) + start_bonus;
            continue;
        }
        // Not a contiguous substring: accept the characters in order with
        // gaps (fzf-style fuzzy matching).
        let mut cursor = 0usize;
        let mut previous = 0usize;
        let mut gaps = 0i64;
        let mut matched = 0usize;
        for ch in token.chars() {
            let relative = lowered_name.get(cursor..)?.find(ch)?;
            let at = cursor + relative;
            if matched > 0 {
                gaps += at.saturating_sub(previous + 1) as i64;
            }
            previous = at;
            cursor = at + ch.len_utf8();
            matched += 1;
        }
        total += 200 - gaps.min(150);
    }
    Some(total)
}

/// Returns `(original_index, name)` pairs so filtering never changes the
/// selection index of the library entry behind a visible row.
fn fuzzy_filter_names(names: &[String], query: &str) -> Vec<(usize, String)> {
    if query.trim().is_empty() {
        return names
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, name)| (index, name))
            .collect();
    }
    let mut matches: Vec<(i64, usize, String)> = names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            fuzzy_name_score(query, name).map(|score| (score, index, name.clone()))
        })
        .collect();
    matches.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    matches
        .into_iter()
        .map(|(_, index, name)| (index, name))
        .collect()
}

/// What the open library is, from the file the user picked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenedKind {
    /// A `.kicad_sym` schematic library.
    SymbolLibrary,
    /// A footprint library: the `.kicad_mod` files of the picked file's folder.
    FootprintLibrary,
    /// An Altium `.SchLib`: its devices, read and edited through the merge reader.
    AltiumSchLib,
    /// An Altium `.PcbLib`: its footprints, read and edited through the merge reader.
    AltiumPcbLib,
    /// An Altium `.IntLib` integrated library: its embedded schematic devices and
    /// footprint library, read through the merge reader.
    AltiumIntLib,
    /// A binary library seex cannot parse (a Cadence `.olb`): listed as it is.
    Binary,
}

/// One entry of an Altium library, as the viewer shows and edits it.
#[derive(Debug, Clone, Default)]
pub struct AltiumEntry {
    pub name: String,
    pub description: String,
    /// The `.SchLib` device's designator and comment texts.
    pub designator: String,
    pub comment: String,
    /// The parameter rows: device parameters (`.SchLib`) or the footprint's
    /// Parameters stream rows (`.PcbLib`).
    pub parameters: Vec<(String, String)>,
    /// The footprint the device links to (the PCBLIB implementation record's
    /// MODELNAME), when it has one.
    pub footprint: Option<String>,
}

/// The library the viewer has open.
#[derive(Clone)]
pub struct OpenedLibrary {
    /// The file the user picked.
    pub path: PathBuf,
    pub kind: OpenedKind,
    /// The symbols of a `.kicad_sym` library, in file order.
    pub symbols: Vec<library_view::SymbolEntry>,
    /// The footprints of the library around the picked file.
    pub footprints: Vec<FootprintEntry>,
    /// The devices (`.SchLib`) or footprints (`.PcbLib`) of an Altium library.
    pub altium_entries: Vec<AltiumEntry>,
    /// The footprints of an `.IntLib`'s embedded footprint library, each carrying
    /// its parameters; a device links to one through its `PackageReference`.
    pub intlib_footprints: Vec<AltiumEntry>,
}

/// One footprint of the matched footprint library.
#[derive(Debug, Clone)]
pub struct MatchedFootprintEntry {
    pub name: String,
    /// The file carrying it in a `.pretty` directory; `None` for a component of
    /// a `.PcbLib` file, which is deleted by name from that file.
    pub file: Option<PathBuf>,
}

/// The footprint library matched against the schematic library: deleting a
/// device also deletes the footprint of the same name from it.
#[derive(Debug, Clone)]
pub struct MatchedFootprint {
    /// The `.pretty` directory or the `.PcbLib` file.
    pub path: PathBuf,
    pub entries: Vec<MatchedFootprintEntry>,
}

/// The footprint library of the same folder as a schematic library file — the
/// "integrated" pair: `NAME.SchLib` beside `NAME.PcbLib`, `Lib.kicad_sym` beside
/// `Lib.pretty`. Picking the schematic library matches it without another pick.
fn auto_matched_footprint(sch_path: &Path) -> Option<PathBuf> {
    let dir = sch_path.parent()?;
    let stem = sch_path.file_stem()?.to_string_lossy().to_string();
    let extension = sch_path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match extension.as_str() {
        "schlib" => {
            let candidate = dir.join(format!("{stem}.PcbLib"));
            candidate.is_file().then_some(candidate)
        }
        "kicad_sym" => {
            let candidate = dir.join(format!("{stem}.pretty"));
            candidate.is_dir().then_some(candidate)
        }
        _ => None,
    }
}

/// The schematic library going with a footprint library file: the `.SchLib`
/// of the same stem beside a `.PcbLib`, or the `.kicad_sym` beside the
/// `.pretty` folder that holds a `.kicad_mod`.
fn companion_schematic_library(footprint_path: &Path) -> Option<PathBuf> {
    let extension = footprint_path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match extension.as_str() {
        "pcblib" => {
            let dir = footprint_path.parent()?;
            let stem = footprint_path.file_stem()?.to_string_lossy().to_string();
            [format!("{stem}.SchLib"), format!("{stem}.schlib")]
                .into_iter()
                .map(|name| dir.join(name))
                .find(|candidate| candidate.is_file())
        }
        "kicad_mod" => {
            let pretty = footprint_path.parent()?;
            let stem = pretty.file_stem()?.to_string_lossy().to_string();
            let candidate = pretty.parent()?.join(format!("{stem}.kicad_sym"));
            candidate.is_file().then_some(candidate)
        }
        _ => None,
    }
}

/// Reads a footprint library — a `.PcbLib` file or a `.pretty` directory — into
/// the match a device deletion cascades into.
fn load_matched_footprint(path: &Path) -> Option<MatchedFootprint> {
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if extension == "pcblib" {
        let entries = merge::read_pcblib_entries(path).ok()?;
        return Some(MatchedFootprint {
            path: path.to_path_buf(),
            entries: entries
                .into_iter()
                .map(|entry| MatchedFootprintEntry {
                    name: entry.name,
                    file: None,
                })
                .collect(),
        });
    }
    // A `.pretty` directory, or the directory around a picked `.kicad_mod`.
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let footprints = library_view::footprints_in_directory(&dir).ok()?;
    Some(MatchedFootprint {
        path: dir,
        entries: footprints
            .into_iter()
            .map(|footprint| MatchedFootprintEntry {
                name: footprint.name,
                file: Some(footprint.path),
            })
            .collect(),
    })
}

/// The footprint an Altium device references through its parameters: the
/// library writes it as `Footprint` (seex) or `PackageReference` (Altium's own
/// libraries). An exported device is not always named after its footprint, so
/// this is what a deletion cascades on.
fn referenced_footprint(parameters: &[(String, String)]) -> Option<String> {
    for key in ["Footprint", "PackageReference"] {
        if let Some((_, value)) = parameters
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
        {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// KiCad references a footprint as `Lib:FootprintName`; the footprint library
/// carries the name alone.
fn footprint_reference_name(value: &str) -> String {
    let value = value.trim();
    match value.rsplit_once(':') {
        Some((_, name)) => name.trim().to_string(),
        None => value.to_string(),
    }
}

/// A label for a pad's shape in the footprint's chip list.
fn pad_shape_label(pad: &KiPad) -> &'static str {
    match pad.shape {
        crate::kicad::PadShape::Circle => "circle",
        crate::kicad::PadShape::Rect => "rect",
        crate::kicad::PadShape::Oval => "oval",
        crate::kicad::PadShape::Trapezoid => "trapezoid",
        crate::kicad::PadShape::RoundRect => "roundrect",
        crate::kicad::PadShape::Custom => "custom",
    }
}

impl SeexUi {
    /// Loads the schematic library file the user picked: the viewer shows its
    /// devices, and the footprint library of the same folder is matched against
    /// it automatically — the "integrated" pair, so one pick is enough.
    pub fn pick_schlib_file(&mut self, path: &Path) {
        self.reset_view_state();
        self.library_sch_path = crate::monitor::normalize_path_string(&path.to_string_lossy());
        // A freshly picked schematic library starts without a match; the
        // auto-match below re-establishes it when the folder holds one.
        self.matched_footprint = None;
        self.library_fp_path = String::new();

        if let Err(error) = self.load_schlib(path) {
            self.library_open = None;
            self.show_toast_error(error.to_string());
            return;
        }
        self.library_show_footprints = false;

        if let Some(matched_path) = auto_matched_footprint(path) {
            if let Some(matched) = load_matched_footprint(&matched_path) {
                self.matched_footprint = Some(matched);
                self.library_fp_path =
                    crate::monitor::normalize_path_string(&matched_path.to_string_lossy());
            }
        }
    }

    /// Loads the footprint library file the user picked: the viewer shows its
    /// footprints, and it becomes the library device deletions cascade into.
    ///
    /// When an `.IntLib` was the schematic selection it cannot pair with a
    /// separately picked footprint library: the schematic library of the same
    /// name is opened instead, and when there is none the IntLib is dropped.
    pub fn pick_footprint_file(&mut self, path: &Path) {
        let previous_was_intlib = self
            .library_sch_path
            .trim()
            .to_ascii_lowercase()
            .ends_with(".intlib");
        self.reset_view_state();
        self.library_fp_path = crate::monitor::normalize_path_string(&path.to_string_lossy());
        match self.load_footprint(path) {
            Ok(selected) => {
                self.library_show_footprints = true;
                self.library_selected = selected;
            }
            Err(error) => {
                self.library_open = None;
                self.show_toast_error(error.to_string());
            }
        }
        if previous_was_intlib {
            match companion_schematic_library(path) {
                Some(schlib_path) => {
                    let text =
                        crate::monitor::normalize_path_string(&schlib_path.to_string_lossy());
                    match self.load_schlib(&schlib_path) {
                        Ok(()) => {
                            self.library_sch_path = text;
                            self.library_show_footprints = false;
                        }
                        Err(error) => {
                            self.library_sch_path.clear();
                            self.show_toast_error(error.to_string());
                        }
                    }
                }
                None => self.library_sch_path.clear(),
            }
        }
    }

    /// Reads the schematic library at `path` into the open view.
    fn load_schlib(&mut self, path: &Path) -> crate::error::Result<()> {
        let extension = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        match extension.as_str() {
            "kicad_sym" => {
                let symbols = library_view::parse_symbol_library(path)?;
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::SymbolLibrary,
                    symbols,
                    footprints: Vec::new(),
                    altium_entries: Vec::new(),
                    intlib_footprints: Vec::new(),
                });
            }
            "schlib" => {
                let devices = merge::read_schlib_devices(path)?;
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::AltiumSchLib,
                    symbols: Vec::new(),
                    footprints: Vec::new(),
                    altium_entries: devices
                        .into_iter()
                        .map(|device| AltiumEntry {
                            name: device.name,
                            description: device.description,
                            designator: device.designator,
                            comment: device.comment,
                            parameters: device.parameters,
                            footprint: device.footprint,
                        })
                        .collect(),
                    intlib_footprints: Vec::new(),
                });
            }
            "olb" => {
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::Binary,
                    symbols: Vec::new(),
                    footprints: Vec::new(),
                    altium_entries: Vec::new(),
                    intlib_footprints: Vec::new(),
                });
            }
            "intlib" => {
                let contents = merge::read_intlib(path)?;
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::AltiumIntLib,
                    symbols: Vec::new(),
                    footprints: Vec::new(),
                    altium_entries: contents
                        .devices
                        .into_iter()
                        .map(|device| AltiumEntry {
                            name: device.name,
                            description: device.description,
                            designator: device.designator,
                            comment: device.comment,
                            parameters: device.parameters,
                            footprint: device.footprint,
                        })
                        .collect(),
                    intlib_footprints: contents
                        .footprints
                        .into_iter()
                        .map(|footprint| AltiumEntry {
                            name: footprint.name,
                            description: String::new(),
                            designator: String::new(),
                            comment: String::new(),
                            parameters: footprint.parameters,
                            footprint: None,
                        })
                        .collect(),
                });
            }
            _ => {
                return Err(crate::error::AppError::Other(
                    locale::t(
                        "The schematic library file must be a .kicad_sym, .SchLib, .IntLib or .olb",
                        "原理图库文件必须是 .kicad_sym、.SchLib、.IntLib 或 .olb",
                    )
                    .to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Reads the footprint library at `path` into the open view and the match.
    /// Returns the index of the picked file when `path` is one of its footprints.
    fn load_footprint(&mut self, path: &Path) -> crate::error::Result<Option<usize>> {
        let extension = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        match extension.as_str() {
            "pcblib" => {
                let entries = merge::read_pcblib_entries(path)?;
                self.matched_footprint = Some(MatchedFootprint {
                    path: path.to_path_buf(),
                    entries: entries
                        .iter()
                        .map(|entry| MatchedFootprintEntry {
                            name: entry.name.clone(),
                            file: None,
                        })
                        .collect(),
                });
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::AltiumPcbLib,
                    symbols: Vec::new(),
                    footprints: Vec::new(),
                    altium_entries: entries
                        .into_iter()
                        .map(|entry| AltiumEntry {
                            name: entry.name,
                            description: String::new(),
                            designator: String::new(),
                            comment: String::new(),
                            parameters: entry.parameters,
                            footprint: None,
                        })
                        .collect(),
                    intlib_footprints: Vec::new(),
                });
            }
            "kicad_mod" => {
                let dir = path.parent().ok_or_else(|| {
                    crate::error::AppError::Other(
                        locale::t("The footprint file has no folder", "封装文件没有所在目录")
                            .to_string(),
                    )
                })?;
                let footprints = library_view::footprints_in_directory(dir)?;
                let selected = footprints
                    .iter()
                    .position(|footprint| footprint.path == path);
                self.matched_footprint = Some(MatchedFootprint {
                    path: dir.to_path_buf(),
                    entries: footprints
                        .iter()
                        .map(|footprint| MatchedFootprintEntry {
                            name: footprint.name.clone(),
                            file: Some(footprint.path.clone()),
                        })
                        .collect(),
                });
                self.library_open = Some(OpenedLibrary {
                    path: path.to_path_buf(),
                    kind: OpenedKind::FootprintLibrary,
                    symbols: Vec::new(),
                    footprints,
                    altium_entries: Vec::new(),
                    intlib_footprints: Vec::new(),
                });
                return Ok(selected);
            }
            _ => {
                return Err(crate::error::AppError::Other(
                    locale::t(
                        "The footprint library file must be a .PcbLib or a .kicad_mod",
                        "封装库文件必须是 .PcbLib 或 .kicad_mod",
                    )
                    .to_string(),
                ));
            }
        }
        Ok(None)
    }

    /// Shows the schematic view again (the toggle).
    fn show_schlib_view(&mut self, cx: &mut Context<Self>) {
        if self.library_sch_path.is_empty() {
            return;
        }
        self.reset_view_state();
        let path = PathBuf::from(&self.library_sch_path);
        if self.load_schlib(&path).is_err() {
            self.library_open = None;
        }
        self.library_show_footprints = false;
        cx.notify();
    }

    /// Shows the footprint view again (the toggle).
    fn show_footprint_view(&mut self, cx: &mut Context<Self>) {
        if self.library_fp_path.is_empty() {
            return;
        }
        self.reset_view_state();
        let path = PathBuf::from(&self.library_fp_path);
        if self.load_footprint(&path).is_err() {
            self.library_open = None;
        }
        self.library_show_footprints = true;
        cx.notify();
    }

    /// Deletes the footprint a device references from the matched footprint
    /// library. The device's own name and the footprint it references through its
    /// `Footprint` / `PackageReference` (KiCad: `footprint`) property are both
    /// tried, because an exported device is not always named after its footprint.
    /// Returns the footprint's name when it was deleted.
    fn cascade_footprint_deletion(
        &mut self,
        device_name: &str,
        reference: Option<&str>,
    ) -> Option<String> {
        let matched = self.matched_footprint.clone()?;
        let entry = matched.entries.iter().find(|entry| {
            reference.is_some_and(|name| entry.name.eq_ignore_ascii_case(name))
                || entry.name.eq_ignore_ascii_case(device_name)
        })?;
        let result = if let Some(file) = &entry.file {
            library_view::delete_file(file)
        } else {
            merge::delete_pcblib_footprint(&matched.path, &entry.name)
        };
        match result {
            Ok(()) => Some(entry.name.clone()),
            Err(error) => {
                self.show_toast_error(error.to_string());
                None
            }
        }
    }

    /// Re-reads the matched footprint library from its file, after a deletion.
    fn refresh_matched(&mut self) {
        if self.library_fp_path.is_empty() {
            self.matched_footprint = None;
            return;
        }
        self.matched_footprint = load_matched_footprint(Path::new(&self.library_fp_path));
    }

    /// Clears the selection, the pending action and both editors.
    fn reset_view_state(&mut self) {
        self.library_selected = None;
        self.library_action = None;
        self.refresh_input(InputSlot::LibrarySearch);
        self.device_edit_open = false;
        self.device_edit_rows.clear();
        self.device_edit_inputs.clear();
        self.altium_edit_open = false;
        self.altium_edit_rows.clear();
        self.altium_edit_inputs.clear();
    }

    /// Re-reads the open Altium library from its file, after an edit or a
    /// deletion.
    fn reload_altium_entries(&mut self) {
        let Some(library) = self.library_open.clone() else {
            return;
        };
        match library.kind {
            OpenedKind::AltiumSchLib => {
                if let Ok(devices) = merge::read_schlib_devices(&library.path) {
                    if let Some(open) = &mut self.library_open {
                        open.altium_entries = devices
                            .into_iter()
                            .map(|device| AltiumEntry {
                                name: device.name,
                                description: device.description,
                                designator: device.designator,
                                comment: device.comment,
                                parameters: device.parameters,
                                footprint: device.footprint,
                            })
                            .collect();
                    }
                }
            }
            OpenedKind::AltiumPcbLib => {
                if let Ok(entries) = merge::read_pcblib_entries(&library.path) {
                    if let Some(open) = &mut self.library_open {
                        open.altium_entries = entries
                            .into_iter()
                            .map(|entry| AltiumEntry {
                                name: entry.name,
                                description: String::new(),
                                designator: String::new(),
                                comment: String::new(),
                                parameters: entry.parameters,
                                footprint: None,
                            })
                            .collect();
                    }
                }
            }
            _ => {}
        }
    }

    /// Re-reads the open KiCad library from its file, after an edit or a
    /// deletion.
    fn reload_opened_library(&mut self) {
        let kind = self.library_open.as_ref().map(|library| library.kind);
        let path = self
            .library_open
            .as_ref()
            .map(|library| library.path.clone());
        let (Some(kind), Some(path)) = (kind, path) else {
            return;
        };
        match kind {
            OpenedKind::SymbolLibrary => {
                if let Ok(symbols) = library_view::parse_symbol_library(&path) {
                    if let Some(open) = &mut self.library_open {
                        open.symbols = symbols;
                    }
                }
            }
            OpenedKind::FootprintLibrary => {
                if let Some(dir) = path.parent() {
                    if let Ok(footprints) = library_view::footprints_in_directory(dir) {
                        if let Some(open) = &mut self.library_open {
                            open.footprints = footprints;
                        }
                    }
                }
            }
            OpenedKind::AltiumSchLib | OpenedKind::AltiumPcbLib => {
                self.reload_altium_entries();
            }
            OpenedKind::AltiumIntLib => {
                if let Ok(contents) = merge::read_intlib(&path) {
                    if let Some(open) = &mut self.library_open {
                        open.altium_entries = contents
                            .devices
                            .into_iter()
                            .map(|device| AltiumEntry {
                                name: device.name,
                                description: device.description,
                                designator: device.designator,
                                comment: device.comment,
                                parameters: device.parameters,
                                footprint: device.footprint,
                            })
                            .collect();
                        open.intlib_footprints = contents
                            .footprints
                            .into_iter()
                            .map(|footprint| AltiumEntry {
                                name: footprint.name,
                                description: String::new(),
                                designator: String::new(),
                                comment: String::new(),
                                parameters: footprint.parameters,
                                footprint: None,
                            })
                            .collect();
                    }
                }
            }
            OpenedKind::Binary => {}
        }
    }

    pub(crate) fn libraries_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The page fills the central area: without these two the content grows
        // past the window and paints outside it on a small window.
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .gap(px(10.0))
            .relative();

        // The two pickers: the schematic library file, then the footprint
        // library file the device deletions cascade into.
        let sch_path = self.library_sch_path.clone();
        let fp_path = self.library_fp_path.clone();
        let search_input = self.input(InputSlot::LibrarySearch, window, cx);
        body = body.child(
            components::section(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap(px(10.0))
                    .child(components::section_header(
                        locale::t("Libraries", "库查看"),
                        locale::t(
                            "Pick the schematic library file, then the footprint library file — the two are matched, and deleting a device deletes its footprint too. An integrated pair (NAME.SchLib + NAME.PcbLib, Lib.kicad_sym + Lib.pretty) matches with one pick. With only the schematic library picked, deleting removes the device alone.",
                            "先选原理图库文件，再选封装库文件 —— 两者匹配，删除器件时连同其封装一起删除。集成库对（NAME.SchLib + NAME.PcbLib、Lib.kicad_sym + Lib.pretty）选一次即自动匹配。只选原理图库时，删除只移除器件。",
                        ),
                    ))
                    .child(self.library_picker_row(
                        locale::t("Schematic library file:", "原理图库文件:"),
                        &sch_path,
                        locale::t("Not picked", "未选择"),
                        "browse-schlib",
                        FileDialogKind::PickSchLibFile,
                        cx,
                    ))
                    .child(self.library_picker_row(
                        locale::t("Footprint library file:", "封装库文件:"),
                        &fp_path,
                        locale::t(
                            "Not picked — deleting a device removes the device only",
                            "未选择 —— 删除器件时只移除器件",
                        ),
                        "browse-footprint-lib",
                        FileDialogKind::PickFootprintLibFile,
                        cx,
                    ))
                    .child(self.library_view_toggle(cx)),
            ),
        );

        // The entry list and the detail side by side, filling what is left; the
        // divider between them can be dragged left or right to resize the list.
        body = body.child(components::section_fill(
            div()
                .flex()
                .flex_row()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                    if let Some((start_x, start_width)) = this.library_split_drag {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let delta = event.position.x.as_f32() - start_x;
                            this.library_list_width = (start_width + delta).clamp(180.0, 720.0);
                            cx.notify();
                        } else {
                            this.library_split_drag = None;
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseUpEvent, _window, _cx| {
                        this.library_split_drag = None;
                    }),
                )
                .child(self.entry_list_pane(&search_input, cx))
                .child(
                    div()
                        .id("library-splitter")
                        .w(px(10.0))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_col_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                this.library_split_drag =
                                    Some((event.position.x.as_f32(), this.library_list_width));
                                cx.notify();
                            }),
                        )
                        .child(div().w(px(2.0)).h_full().bg(theme::border()).rounded_full()),
                )
                .child(self.detail_pane(window, cx)),
        ));

        if self.library_action.is_some() {
            body = body.child(self.delete_confirm_overlay(cx));
        }

        body.into_any_element()
    }

    /// One picker row: the label, the path box, and the browse button.
    fn library_picker_row(
        &mut self,
        label: impl Into<SharedString>,
        path: &str,
        placeholder: impl Into<String>,
        button_id: &'static str,
        kind: FileDialogKind,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_placeholder = path.trim().is_empty();
        let box_text = if is_placeholder {
            placeholder.into()
        } else {
            path.to_string()
        };
        let open_path = path.to_string();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .child(components::fixed_label(label))
            .child(
                div()
                    .id(format!("library-path-box-{button_id}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .bg(theme::field_bg())
                    .border(px(theme::BORDER_SM))
                    .border_color(theme::border())
                    .rounded(px(theme::RADIUS_SM))
                    // Drop a file from the file manager onto the box to pick it.
                    .on_drop(
                        cx.listener(move |this, paths: &ExternalPaths, _window, cx| {
                            let Some(path) = paths.paths().first() else {
                                return;
                            };
                            match kind {
                                FileDialogKind::PickSchLibFile => this.pick_schlib_file(path),
                                FileDialogKind::PickFootprintLibFile => {
                                    this.pick_footprint_file(path)
                                }
                                _ => return,
                            }
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(SMALL))
                            .text_color(if is_placeholder {
                                theme::muted()
                            } else {
                                theme::text_color()
                            })
                            .child(box_text),
                    ),
            )
            .child(components::button(
                button_id,
                locale::t("Browse…", "浏览…"),
                true,
                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.start_file_dialog(kind, cx);
                    cx.notify();
                }),
            ))
            .child(components::hint(
                components::button(
                    format!("open-{button_id}-folder"),
                    locale::t("Open folder", "打开目录"),
                    true,
                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.open_path_box(&open_path, true, cx);
                    }),
                ),
                locale::t(
                    "Open the folder containing the library file entered in the box",
                    "在文件管理器中打开路径框中输入的库文件所在目录",
                ),
                HintArea::StatusBar,
                cx,
            ))
    }

    /// The toggle between the schematic and the footprint view, shown once both
    /// libraries are picked.
    fn library_view_toggle(&mut self, cx: &mut Context<Self>) -> Div {
        if self.library_open.is_none()
            || self.library_sch_path.is_empty()
            || self.library_fp_path.is_empty()
        {
            return div();
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(self.view_toggle_button(
                "view-schlib",
                locale::t("Schematic library", "原理图库"),
                !self.library_show_footprints,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.show_schlib_view(cx);
                }),
            ))
            .child(self.view_toggle_button(
                "view-footprint",
                locale::t("Footprint library", "封装库"),
                self.library_show_footprints,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.show_footprint_view(cx);
                }),
            ))
    }

    /// One half of the view toggle: the active side filled with the accent.
    fn view_toggle_button(
        &mut self,
        id: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        components::button(id, label, true, on_click)
            .bg(if active {
                theme::primary()
            } else {
                theme::field_bg()
            })
            .text_color(if active {
                theme::white()
            } else {
                theme::text_color()
            })
    }

    /// The left pane: the fuzzy name search and the open library's entries.
    fn entry_list_pane(
        &mut self,
        search_input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.library_selected;
        let query = search_input.read(cx).value().to_string();
        let filtered = !query.trim().is_empty();
        let mut rows = div().flex().flex_col().gap(px(6.0)).w_full();

        match self.library_open.as_ref() {
            None => {
                rows = rows.child(components::empty_state(locale::t(
                    "Open a library file first.",
                    "请先打开一个库文件。",
                )));
            }
            Some(library) => match library.kind {
                OpenedKind::SymbolLibrary => {
                    let names: Vec<String> = library
                        .symbols
                        .iter()
                        .map(|symbol| symbol.name.clone())
                        .collect();
                    let matches = fuzzy_filter_names(&names, &query);
                    rows = self.entry_rows(&matches, selected, cx, rows, filtered);
                }
                OpenedKind::FootprintLibrary => {
                    let names: Vec<String> = library
                        .footprints
                        .iter()
                        .map(|footprint| footprint.name.clone())
                        .collect();
                    let matches = fuzzy_filter_names(&names, &query);
                    rows = self.entry_rows(&matches, selected, cx, rows, filtered);
                }
                OpenedKind::AltiumSchLib | OpenedKind::AltiumPcbLib | OpenedKind::AltiumIntLib => {
                    let names: Vec<String> = library
                        .altium_entries
                        .iter()
                        .map(|entry| entry.name.clone())
                        .collect();
                    let matches = fuzzy_filter_names(&names, &query);
                    rows = self.entry_rows(&matches, selected, cx, rows, filtered);
                }
                OpenedKind::Binary => {
                    rows = rows.child(components::empty_state(locale::t(
                        "Binary library — its contents are not parsed",
                        "二进制库 —— 内容不解析",
                    )));
                }
            },
        }

        let input = search_input.clone();
        let search_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(components::form_input_compact(search_input)),
            )
            .child(components::small_button(
                "clear-library-search",
                locale::t("Clear", "清除"),
                cx.listener(move |this, _event: &ClickEvent, window, cx| {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                    this.library_selected = None;
                    cx.notify();
                }),
            ));

        div()
            .w(px(self.library_list_width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .gap(px(8.0))
            .child(search_row)
            .child(
                div()
                    .id("entry-list-scroll")
                    .flex()
                    .flex_col()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    // Leave the scrollbar's column clear so it does not cover
                    // the row boxes.
                    .pr(px(16.0))
                    .child(rows),
            )
    }

    /// One clickable row per matching entry name, keeping the original library
    /// index so search results still select and edit the right entry.
    fn entry_rows(
        &mut self,
        entries: &[(usize, String)],
        selected: Option<usize>,
        cx: &mut Context<Self>,
        mut rows: Div,
        filtered: bool,
    ) -> Div {
        if entries.is_empty() {
            rows = rows.child(components::empty_state(if filtered {
                locale::t("No names match the search", "没有匹配的名称")
            } else {
                locale::t("The library is empty", "库是空的")
            }));
            return rows;
        }
        for (index, name) in entries {
            let index = *index;
            let is_selected = selected == Some(index);
            rows = rows.child(
                div()
                    .id(format!("entry-row-{index}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .bg(if is_selected {
                        theme::primary()
                    } else {
                        theme::row_bg()
                    })
                    .border(px(theme::BORDER_SM))
                    .border_color(theme::border())
                    .rounded(px(theme::RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |style| {
                        if is_selected {
                            style
                        } else {
                            style.bg(theme::widget_hover_bg())
                        }
                    })
                    .text_color(if is_selected {
                        theme::white()
                    } else {
                        theme::text_color()
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(BODY))
                            .child(name.clone()),
                    )
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.library_selected = Some(index);
                        this.library_action = None;
                        this.device_edit_open = false;
                        this.device_edit_rows.clear();
                        this.device_edit_inputs.clear();
                        this.altium_edit_open = false;
                        this.altium_edit_rows.clear();
                        this.altium_edit_inputs.clear();
                        cx.notify();
                    })),
            );
        }
        rows
    }

    /// The right pane: the selected entry's contents, editor and operations.
    fn detail_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.library_open.as_ref().map(|library| library.kind);
        let Some(kind) = kind else {
            return div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .child(components::empty_state(locale::t(
                    "Open a library file to see its contents.",
                    "打开一个库文件，查看其内容。",
                )))
                .into_any_element();
        };

        let content = match kind {
            OpenedKind::SymbolLibrary => self.symbol_detail(window, cx),
            OpenedKind::FootprintLibrary => self.footprint_detail(cx),
            OpenedKind::AltiumSchLib => self.altium_schlib_detail(window, cx),
            OpenedKind::AltiumPcbLib => self.altium_pcblib_detail(window, cx),
            OpenedKind::AltiumIntLib => self.altium_intlib_detail(cx),
            OpenedKind::Binary => self.binary_detail(cx),
        };
        // The detail scrolls inside its pane: a tall preview and table must not
        // push past the window on a small one.
        div()
            .id("library-detail-scroll")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(content)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // KiCad
    // -----------------------------------------------------------------------

    /// The schematic library detail: the selected device's drawing, properties
    /// and content editor.
    fn symbol_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        let (path_text, count) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library.path.to_string_lossy().to_string(),
                    library.symbols.len(),
                )
            })
            .unwrap_or_default();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t(
                    "Schematic library",
                    "原理图库",
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(path_text),
                ),
        );

        let selected = self.library_selected;
        let Some(index) = selected.filter(|index| *index < count) else {
            body = body.child(components::empty_state(locale::t(
                "Select a device to see its contents.",
                "选择一个器件，查看其内容。",
            )));
            return components::section(body).into_any_element();
        };

        // The drawing, read straight from the open library.
        if let Some(preview) = self.library_open.as_ref().and_then(|open| {
            open.symbols
                .get(index)
                .map(|symbol| preview::symbol_preview(symbol, PREVIEW_WIDTH, PREVIEW_HEIGHT))
        }) {
            body = body.child(preview);
        }

        if self.device_edit_open {
            body = body.child(self.device_edit_panel(window, cx));
        } else {
            if let Some(table) = self.property_table(index) {
                body = body.child(table);
            }
            // The operations: edit the contents, or delete the device.
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(components::button(
                        "device-edit",
                        locale::t("Edit contents", "编辑内容"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.begin_device_edit(cx);
                        }),
                    ))
                    .child(components::button(
                        "device-delete",
                        locale::t("Delete device", "删除器件"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.library_action = Some(LibraryAction::DeleteSymbol);
                            cx.notify();
                        }),
                    )),
            );
        }

        components::section(body).into_any_element()
    }

    /// The content editor of the selected device: its property rows, edited and
    /// written back into the library file.
    fn device_edit_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.device_edit_rows.clone();
        let mut row_list = div().flex().flex_col().gap(px(8.0)).w_full();
        for row_index in 0..rows.len() {
            let (name_input, value_input) = self.device_edit_row_inputs(row_index, window, cx);
            row_list = row_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .w(px(26.0))
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child((row_index + 1).to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(components::form_input_compact(&name_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(components::form_input_compact(&value_input)),
                    )
                    .child(components::small_button(
                        format!("remove-device-row-{row_index}"),
                        locale::t("Remove", "删除"),
                        cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            this.remove_device_edit_row(row_index, cx);
                        }),
                    )),
            );
        }
        if rows.is_empty() {
            row_list = row_list.child(components::empty_state(locale::t(
                "No properties — add a row to give the device one.",
                "没有属性 —— 添加一行给器件一个属性。",
            )));
        }

        components::row_frame(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(components::panel_title(locale::t(
                            "Edit device contents",
                            "编辑器件内容",
                        )))
                        .child(components::small_button(
                            "device-edit-cancel",
                            locale::t("Cancel", "取消"),
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.device_edit_open = false;
                                this.device_edit_rows.clear();
                                this.device_edit_inputs.clear();
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Property rows of this device, written back into the library file when saved. `Reference` is the designator.",
                            "该器件的属性行，保存后写回库文件。Reference 即位号（Designator）。",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Property name", "参数名")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Property value", "参数值")),
                        )
                        .child(div().w(px(76.0))),
                )
                .child(
                    div()
                        .id("device-edit-rows-scroll")
                        .w_full()
                        .max_h(px(240.0))
                        .overflow_y_scrollbar()
                        .pr(px(16.0))
                        .child(row_list),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(components::button(
                            "device-row-add",
                            locale::t("+ Add row", "+ 添加一行"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.add_device_edit_row(cx);
                            }),
                        ))
                        .child(components::primary_button(
                            "device-edit-save",
                            locale::t("Save", "保存"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.save_device_edit(cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
    }

    /// The footprint library detail: the selected footprint's drawing, its pads
    /// and the deletion, which is the only operation here.
    fn footprint_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        let (path_text, count) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library.path.to_string_lossy().to_string(),
                    library.footprints.len(),
                )
            })
            .unwrap_or_default();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t(
                    "Footprint library",
                    "封装库",
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(path_text),
                ),
        );

        let selected = self.library_selected;
        let Some(index) = selected.filter(|index| *index < count) else {
            body = body.child(components::empty_state(locale::t(
                "Select a footprint to see its drawing.",
                "选择一个封装，查看其图形。",
            )));
            return components::section(body).into_any_element();
        };

        if let Some(preview) = self.library_open.as_ref().and_then(|open| {
            open.footprints.get(index).map(|footprint| {
                preview::footprint_preview(footprint, PREVIEW_WIDTH, PREVIEW_HEIGHT)
            })
        }) {
            body = body.child(preview);
        }

        // The pad list, so the contents are visible beyond the drawing.
        if let Some(pads) = self.library_open.as_ref().and_then(|open| {
            open.footprints.get(index).map(|footprint| {
                footprint
                    .pads
                    .iter()
                    .map(|pad| (pad.number.clone(), pad_shape_label(pad).to_string()))
                    .collect::<Vec<(String, String)>>()
            })
        }) {
            let mut pad_rows = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
            for (number, shape) in &pads {
                pad_rows = pad_rows.child(components::chip(
                    format!("{number} · {shape}"),
                    theme::muted(),
                ));
            }
            body = body.child(pad_rows);
        }

        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(components::button(
                    "footprint-delete",
                    locale::t("Delete footprint", "删除封装"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.library_action = Some(LibraryAction::DeleteFootprint);
                        cx.notify();
                    }),
                )),
        );

        components::section(body).into_any_element()
    }

    // -----------------------------------------------------------------------
    // Altium
    // -----------------------------------------------------------------------

    /// The Altium `.SchLib` detail: the selected device's content, its editor
    /// and the deletion.
    fn altium_schlib_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        let (path_text, count) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library.path.to_string_lossy().to_string(),
                    library.altium_entries.len(),
                )
            })
            .unwrap_or_default();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t(
                    "Schematic library",
                    "原理图库",
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(path_text),
                ),
        );

        let selected = self.library_selected;
        let Some(index) = selected.filter(|index| *index < count) else {
            body = body.child(components::empty_state(locale::t(
                "Select a device to see its contents.",
                "选择一个器件，查看其内容。",
            )));
            return components::section(body).into_any_element();
        };

        if self.altium_edit_open {
            body = body.child(self.altium_schlib_edit_panel(window, cx));
        } else {
            body = body.child(self.altium_device_table(index));
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(components::button(
                        "altium-device-edit",
                        locale::t("Edit contents", "编辑内容"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.begin_altium_edit(cx);
                        }),
                    ))
                    .child(components::button(
                        "altium-device-delete",
                        locale::t("Delete device", "删除器件"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.library_action = Some(LibraryAction::DeleteAltiumDevice);
                            cx.notify();
                        }),
                    )),
            );
        }

        components::section(body).into_any_element()
    }

    /// The read-only content table of the selected Altium device.
    fn altium_device_table(&self, index: usize) -> AnyElement {
        let Some(entry) = self
            .library_open
            .as_ref()
            .and_then(|library| library.altium_entries.get(index))
        else {
            return div().into_any_element();
        };

        let mut rows = div().flex().flex_col().gap(px(4.0)).w_full();
        let row = |name: String, value: String| {
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .w(px(180.0))
                        .flex_shrink_0()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::text_color())
                        .child(value),
                )
        };
        rows = rows.child(row(
            locale::t("Designator", "位号").to_string(),
            entry.designator.clone(),
        ));
        rows = rows.child(row(
            locale::t("Comment", "注释").to_string(),
            entry.comment.clone(),
        ));
        rows = rows.child(row(
            locale::t("Description", "描述").to_string(),
            entry.description.clone(),
        ));
        if let Some(footprint) = entry.footprint.as_deref().filter(|name| !name.is_empty()) {
            rows = rows.child(row(
                locale::t("Footprint", "封装").to_string(),
                footprint.to_string(),
            ));
        }
        for (name, value) in &entry.parameters {
            rows = rows.child(row(name.clone(), value.clone()));
        }

        div()
            .id("altium-device-table-scroll")
            .w_full()
            .max_h(px(260.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(rows)
            .into_any_element()
    }

    /// The detail of a device selected in an integrated library: its contents and
    /// the footprint it links to through its `PackageReference` parameter.
    /// Editing and deletion stay out here — rewriting an `.IntLib` means
    /// recompressing its embedded libraries, which needs verifying against
    /// Altium before it is safe.
    fn altium_intlib_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();

        let (path_text, device_count, footprint_count) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library.path.to_string_lossy().to_string(),
                    library.altium_entries.len(),
                    library.intlib_footprints.len(),
                )
            })
            .unwrap_or_default();

        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t(
                    "Integrated library",
                    "集成库",
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(path_text),
                )
                .child(components::chip(
                    format!("{} {}", device_count, locale::t("devices", "个器件")),
                    theme::muted(),
                ))
                .child(components::chip(
                    format!("{} {}", footprint_count, locale::t("footprints", "个封装")),
                    theme::muted(),
                )),
        );

        let selected = self.library_selected;
        let Some(index) = selected.filter(|index| *index < device_count) else {
            body = body.child(components::empty_state(locale::t(
                "Select a device to see its contents.",
                "选择一个器件，查看其内容。",
            )));
            return components::section(body).into_any_element();
        };

        body = body.child(self.altium_device_table(index));

        // The footprint this device links to, through its PackageReference.
        let footprint = self.library_open.as_ref().and_then(|library| {
            let device = library.altium_entries.get(index)?;
            let referenced = device.footprint.clone().or_else(|| {
                device
                    .parameters
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("PackageReference"))
                    .map(|(_, value)| value.clone())
            })?;
            library
                .intlib_footprints
                .iter()
                .find(|footprint| footprint.name.eq_ignore_ascii_case(&referenced))
                .cloned()
        });

        match footprint {
            Some(footprint) => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(components::panel_title(locale::t("Footprint", "对应封装")))
                                .child(components::chip(footprint.name.clone(), theme::accent())),
                        )
                        .child(self.intlib_footprint_table(&footprint)),
                );
            }
            None => {
                body = body.child(div().text_size(px(SMALL)).text_color(theme::muted()).child(
                    locale::t(
                        "No footprint linked to this device.",
                        "没有与该器件关联的封装。",
                    ),
                ))
            }
        }

        // Delete the selected device from the integrated library.
        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(components::button(
                    "intlib-device-delete",
                    locale::t("Delete device", "删除器件"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.library_action = Some(LibraryAction::DeleteIntlibDevice);
                        cx.notify();
                    }),
                )),
        );

        components::section(body).into_any_element()
    }

    /// The parameter table of an integrated-library footprint.
    fn intlib_footprint_table(&self, footprint: &AltiumEntry) -> AnyElement {
        let mut rows = div().flex().flex_col().gap(px(4.0)).w_full();
        let row = |name: String, value: String| {
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .w(px(180.0))
                        .flex_shrink_0()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::text_color())
                        .child(value),
                )
        };
        rows = rows.child(row(
            locale::t("Footprint", "封装").to_string(),
            footprint.name.clone(),
        ));
        for (name, value) in &footprint.parameters {
            rows = rows.child(row(name.clone(), value.clone()));
        }

        div()
            .id("intlib-footprint-table-scroll")
            .w_full()
            .max_h(px(200.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(rows)
            .into_any_element()
    }

    /// The editor of the selected Altium device: designator, comment,
    /// description and the parameter values, written back when saved.
    fn altium_schlib_edit_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let designator_input = self.input(InputSlot::AltiumDesignator, window, cx);
        let comment_input = self.input(InputSlot::AltiumComment, window, cx);
        let description_input = self.input(InputSlot::AltiumDescription, window, cx);
        let rows = self.altium_edit_rows.clone();

        let mut row_list = div().flex().flex_col().gap(px(8.0)).w_full();
        for row_index in 0..rows.len() {
            let (name_input, value_input) = self.altium_edit_row_inputs(row_index, window, cx);
            row_list = row_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(components::form_input_compact(&name_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(components::form_input_compact(&value_input)),
                    ),
            );
        }
        if rows.is_empty() {
            row_list = row_list.child(components::empty_state(locale::t(
                "No parameters",
                "没有参数",
            )));
        }

        components::row_frame(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(components::panel_title(locale::t(
                            "Edit device contents",
                            "编辑器件内容",
                        )))
                        .child(components::small_button(
                            "altium-device-edit-cancel",
                            locale::t("Cancel", "取消"),
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.altium_edit_open = false;
                                this.altium_edit_rows.clear();
                                this.altium_edit_inputs.clear();
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Written back into the library file when saved; the drawing is untouched.",
                            "保存后写回库文件；图形不受影响。",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(components::fixed_label(locale::t("Designator:", "位号:")))
                        .child(div().w(px(240.0)).child(components::form_input(&designator_input))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(components::fixed_label(locale::t("Comment:", "注释:")))
                        .child(div().w(px(240.0)).child(components::form_input(&comment_input))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(components::fixed_label(locale::t("Description:", "描述:")))
                        .child(div().w(px(240.0)).child(components::form_input(&description_input))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Parameter", "参数")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Value", "值")),
                        ),
                )
                .child(
                    div()
                        .id("altium-device-rows-scroll")
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_y_scrollbar()
                        .pr(px(16.0))
                        .child(row_list),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .w_full()
                        .child(components::primary_button(
                            "altium-device-edit-save",
                            locale::t("Save", "保存"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.save_altium_edit(cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
    }

    /// The Altium `.PcbLib` detail: the selected footprint's parameters, their
    /// editor and the deletion.
    fn altium_pcblib_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        let (path_text, count) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library.path.to_string_lossy().to_string(),
                    library.altium_entries.len(),
                )
            })
            .unwrap_or_default();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t(
                    "Footprint library",
                    "封装库",
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(path_text),
                ),
        );

        let selected = self.library_selected;
        let Some(index) = selected.filter(|index| *index < count) else {
            body = body.child(components::empty_state(locale::t(
                "Select a footprint to see its parameters.",
                "选择一个封装，查看其参数。",
            )));
            return components::section(body).into_any_element();
        };

        if self.altium_edit_open {
            body = body.child(self.altium_pcblib_edit_panel(window, cx));
        } else {
            body = body.child(self.altium_footprint_table(index));
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(components::button(
                        "altium-footprint-edit",
                        locale::t("Edit parameters", "编辑参数"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.begin_altium_edit(cx);
                        }),
                    ))
                    .child(components::button(
                        "altium-footprint-delete",
                        locale::t("Delete footprint", "删除封装"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.library_action = Some(LibraryAction::DeleteAltiumFootprint);
                            cx.notify();
                        }),
                    )),
            );
        }

        components::section(body).into_any_element()
    }

    /// The read-only parameter table of the selected Altium footprint.
    fn altium_footprint_table(&self, index: usize) -> AnyElement {
        let Some(entry) = self
            .library_open
            .as_ref()
            .and_then(|library| library.altium_entries.get(index))
        else {
            return div().into_any_element();
        };

        let mut rows = div().flex().flex_col().gap(px(4.0)).w_full();
        if entry.parameters.is_empty() {
            rows = rows.child(components::empty_state(locale::t(
                "No parameters",
                "没有参数",
            )));
        }
        for (name, value) in &entry.parameters {
            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .w_full()
                    .child(
                        div()
                            .w(px(180.0))
                            .flex_shrink_0()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(SMALL))
                            .text_color(theme::text_color())
                            .child(value.clone()),
                    ),
            );
        }

        div()
            .id("altium-footprint-table-scroll")
            .w_full()
            .max_h(px(260.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(rows)
            .into_any_element()
    }

    /// The editor of the selected Altium footprint: its parameter rows in full,
    /// written back when saved.
    fn altium_pcblib_edit_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.altium_edit_rows.clone();
        let mut row_list = div().flex().flex_col().gap(px(8.0)).w_full();
        for row_index in 0..rows.len() {
            let (name_input, value_input) = self.altium_edit_row_inputs(row_index, window, cx);
            row_list = row_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .child(components::form_input_compact(&name_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(components::form_input_compact(&value_input)),
                    )
                    .child(components::small_button(
                        format!("remove-altium-row-{row_index}"),
                        locale::t("Remove", "删除"),
                        cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            this.remove_altium_edit_row(row_index, cx);
                        }),
                    )),
            );
        }
        if rows.is_empty() {
            row_list = row_list.child(components::empty_state(locale::t(
                "No parameters — add a row to give the footprint one.",
                "没有参数 —— 添加一行给封装一个参数。",
            )));
        }

        components::row_frame(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(components::panel_title(locale::t(
                            "Edit footprint parameters",
                            "编辑封装参数",
                        )))
                        .child(components::small_button(
                            "altium-footprint-edit-cancel",
                            locale::t("Cancel", "取消"),
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.altium_edit_open = false;
                                this.altium_edit_rows.clear();
                                this.altium_edit_inputs.clear();
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "The footprint's parameter rows, written back into the library file when saved; the lands are untouched.",
                            "封装的参数行，保存后写回库文件；焊盘图形不受影响。",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Parameter name", "参数名")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Parameter value", "参数值")),
                        )
                        .child(div().w(px(76.0))),
                )
                .child(
                    div()
                        .id("altium-footprint-rows-scroll")
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_y_scrollbar()
                        .pr(px(16.0))
                        .child(row_list),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(components::button(
                            "altium-row-add",
                            locale::t("+ Add row", "+ 添加一行"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.add_altium_edit_row(cx);
                            }),
                        ))
                        .child(components::primary_button(
                            "altium-footprint-edit-save",
                            locale::t("Save", "保存"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.save_altium_edit(cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Binary
    // -----------------------------------------------------------------------

    /// The binary library detail: the file as it is, with open and delete.
    fn binary_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t("Library file", "库文件")))
                .child(components::chip("binary", theme::muted())),
        );
        body = body.child(
            div()
                .text_size(px(SMALL))
                .text_color(theme::muted())
                .child(locale::t(
                    "Binary library — seex does not parse its contents; open it in its EDA, or delete the file here.",
                    "二进制库 —— seex 不解析其内容；可在对应 EDA 中打开，或在此删除文件。",
                )),
        );

        let (name, open_target, delete_path) = self
            .library_open
            .as_ref()
            .map(|library| {
                (
                    library
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    library.path.clone(),
                    library.path.clone(),
                )
            })
            .unwrap_or_default();
        body = body.child(
            components::row_frame(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(SMALL))
                            .child(name),
                    )
                    .child(components::small_button(
                        "binary-open",
                        locale::t("Open", "打开"),
                        cx.listener(move |_this, _event: &ClickEvent, _window, _cx| {
                            open_path(&open_target);
                        }),
                    )),
            )
            .into_any_element(),
        );
        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(components::button(
                    "binary-delete",
                    locale::t("Delete file", "删除文件"),
                    true,
                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.library_action = Some(LibraryAction::DeleteFile(delete_path.clone()));
                        cx.notify();
                    }),
                )),
        );

        components::section(body).into_any_element()
    }

    // -----------------------------------------------------------------------
    // Shared pieces
    // -----------------------------------------------------------------------

    /// The read-only property table of the selected KiCad device.
    fn property_table(&self, index: usize) -> Option<AnyElement> {
        let properties = self
            .library_open
            .as_ref()
            .and_then(|library| library.symbols.get(index))
            .map(|symbol| symbol.properties.clone())?;

        let mut rows = div().flex().flex_col().gap(px(4.0)).w_full();
        for (name, value) in &properties {
            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .w_full()
                    .child(
                        div()
                            .w(px(180.0))
                            .flex_shrink_0()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(SMALL))
                            .text_color(theme::text_color())
                            .child(value.clone()),
                    ),
            );
        }
        Some(
            div()
                .id("device-properties-scroll")
                .w_full()
                .max_h(px(200.0))
                .overflow_y_scrollbar()
                .pr(px(16.0))
                .child(rows)
                .into_any_element(),
        )
    }

    /// The question and the name of the deletion the viewer is waiting to
    /// confirm: ("Delete device", "NCD0603G1").
    fn pending_delete(&self) -> Option<(String, String)> {
        let library = self.library_open.as_ref()?;
        let index = self.library_selected;
        match self.library_action.as_ref()? {
            LibraryAction::DeleteSymbol => {
                let name = library.symbols.get(index?)?.name.clone();
                Some((locale::t("Delete device", "删除器件").to_string(), name))
            }
            LibraryAction::DeleteFootprint => {
                let name = library.footprints.get(index?)?.name.clone();
                Some((locale::t("Delete footprint", "删除封装").to_string(), name))
            }
            LibraryAction::DeleteAltiumDevice | LibraryAction::DeleteIntlibDevice => {
                let name = library.altium_entries.get(index?)?.name.clone();
                Some((locale::t("Delete device", "删除器件").to_string(), name))
            }
            LibraryAction::DeleteAltiumFootprint => {
                let name = library.altium_entries.get(index?)?.name.clone();
                Some((locale::t("Delete footprint", "删除封装").to_string(), name))
            }
            LibraryAction::DeleteFile(path) => Some((
                locale::t("Delete file", "删除文件").to_string(),
                path.file_stem()?.to_string_lossy().to_string(),
            )),
        }
    }

    /// The modal that asks before a deletion runs.
    fn delete_confirm_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some((title, name)) = self.pending_delete() else {
            return div().into_any_element();
        };
        let card = div()
            .id("library-delete-card")
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w(px(460.0))
            .px(px(20.0))
            .py(px(16.0))
            .bg(theme::surface())
            .border(px(theme::BORDER))
            .border_color(theme::border())
            .rounded(px(theme::RADIUS_LG))
            .shadow(theme::hard_shadow(4.0))
            .child(components::panel_title(title))
            .child(
                div()
                    .text_size(px(SMALL))
                    .text_color(theme::text_color())
                    .child(format!("{name}?")),
            )
            .child(
                div()
                    .text_size(px(SMALL))
                    .text_color(theme::muted())
                    .child(locale::t(
                        "This removes it from the library file and cannot be undone.",
                        "此操作会从库文件中删除，无法撤销。",
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(10.0))
                    .w_full()
                    .child(components::small_button(
                        "library-delete-cancel",
                        locale::t("Cancel", "取消"),
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.library_action = None;
                            cx.notify();
                        }),
                    ))
                    .child(components::small_button(
                        "library-delete-confirm",
                        locale::t("Delete", "删除"),
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.confirm_pending_delete(cx);
                        }),
                    )),
            );

        div()
            .id("library-delete-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Rgba {
                a: 0.45,
                ..theme::ink()
            })
            .child(card)
            .into_any_element()
    }

    /// Runs the deletion the modal is asking about.
    fn confirm_pending_delete(&mut self, cx: &mut Context<Self>) {
        match self.library_action.clone() {
            Some(LibraryAction::DeleteSymbol) => self.confirm_delete_symbol(cx),
            Some(LibraryAction::DeleteFootprint) => self.confirm_delete_footprint(cx),
            Some(LibraryAction::DeleteAltiumDevice) => self.confirm_delete_altium_device(cx),
            Some(LibraryAction::DeleteIntlibDevice) => self.confirm_delete_intlib_device(cx),
            Some(LibraryAction::DeleteAltiumFootprint) => self.confirm_delete_altium_footprint(cx),
            Some(LibraryAction::DeleteFile(path)) => self.confirm_delete_file(&path, cx),
            None => {}
        }
    }

    // -----------------------------------------------------------------------
    // KiCad editing
    // -----------------------------------------------------------------------

    /// Opens the content editor for the selected device, seeded with its
    /// properties.
    fn begin_device_edit(&mut self, cx: &mut Context<Self>) {
        let rows = self
            .library_open
            .as_ref()
            .and_then(|library| {
                let index = self.library_selected?;
                library.symbols.get(index)
            })
            .map(|symbol| symbol.properties.clone())
            .unwrap_or_default();
        self.device_edit_rows = rows;
        self.device_edit_inputs.clear();
        self.device_edit_open = true;
        self.library_action = None;
        cx.notify();
    }

    /// The name and value boxes of edited row `index`, created on first use.
    fn device_edit_row_inputs(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        if let Some(row) = self.device_edit_inputs.get(&index) {
            return (row.name.clone(), row.value.clone());
        }
        let (name, value) = self
            .device_edit_rows
            .get(index)
            .cloned()
            .unwrap_or_default();
        let name_input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let value_input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let name_subscription = cx.subscribe_in(
            &name_input,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.device_edit_row_changed(index, cx);
                }
            },
        );
        let value_subscription = cx.subscribe_in(
            &value_input,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.device_edit_row_changed(index, cx);
                }
            },
        );
        self._input_subscriptions.push(name_subscription);
        self._input_subscriptions.push(value_subscription);
        self.device_edit_inputs.insert(
            index,
            ParamRowInputs {
                name: name_input.clone(),
                value: value_input.clone(),
            },
        );
        (name_input, value_input)
    }

    /// Folds an edited row box back into the working copy.
    fn device_edit_row_changed(&mut self, index: usize, cx: &mut Context<Self>) {
        let (name, value) = self
            .device_edit_inputs
            .get(&index)
            .map(|row| {
                (
                    row.name.read(cx).value().to_string(),
                    row.value.read(cx).value().to_string(),
                )
            })
            .unwrap_or_default();
        if let Some(row) = self.device_edit_rows.get_mut(index) {
            row.0 = name;
            row.1 = value;
        }
        cx.notify();
    }

    /// Appends an empty row to the working copy.
    fn add_device_edit_row(&mut self, cx: &mut Context<Self>) {
        self.device_edit_rows.push((String::new(), String::new()));
        self.device_edit_inputs.clear();
        cx.notify();
    }

    /// Removes a row; the boxes below it are re-seeded afterwards.
    fn remove_device_edit_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.device_edit_rows.len() {
            self.device_edit_rows.remove(index);
        }
        self.device_edit_inputs.clear();
        cx.notify();
    }

    /// Writes the edited property set back into the library file.
    fn save_device_edit(&mut self, cx: &mut Context<Self>) {
        let result = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(symbol) = library.symbols.get(index) else {
                return;
            };
            library_view::save_symbol_properties(
                &library.path,
                &symbol.name,
                &self.device_edit_rows,
            )
        };
        match result {
            Ok(()) => {
                self.show_toast_success(locale::t("Saved into the library file", "已保存到库文件"));
                self.device_edit_open = false;
                self.device_edit_rows.clear();
                self.device_edit_inputs.clear();
                self.reload_opened_library();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of the selected KiCad device: the footprint it
    /// references goes with it when a footprint library is matched.
    fn confirm_delete_symbol(&mut self, cx: &mut Context<Self>) {
        let (result, device_name, reference) = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(symbol) = library.symbols.get(index) else {
                return;
            };
            (
                library_view::delete_symbol(&library.path, &symbol.name),
                symbol.name.clone(),
                symbol.property("footprint").map(footprint_reference_name),
            )
        };
        match result {
            Ok(()) => {
                let mut message = locale::t("Device deleted", "器件已删除").to_string();
                if let Some(footprint) =
                    self.cascade_footprint_deletion(&device_name, reference.as_deref())
                {
                    message.push_str(&format!(
                        " · {} {footprint}",
                        locale::t("Footprint deleted too", "封装已一并删除")
                    ));
                }
                self.show_toast_success(message);
                self.library_action = None;
                self.library_selected = None;
                self.device_edit_open = false;
                self.device_edit_rows.clear();
                self.device_edit_inputs.clear();
                self.reload_opened_library();
                self.refresh_matched();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of the selected KiCad footprint file.
    fn confirm_delete_footprint(&mut self, cx: &mut Context<Self>) {
        let result = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(footprint) = library.footprints.get(index) else {
                return;
            };
            library_view::delete_file(&footprint.path)
        };
        match result {
            Ok(()) => {
                self.show_toast_success(locale::t("Footprint deleted", "封装已删除"));
                self.library_action = None;
                self.library_selected = None;
                self.reload_opened_library();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Altium editing
    // -----------------------------------------------------------------------

    /// Opens the content editor for the selected Altium entry, seeded with its
    /// content.
    fn begin_altium_edit(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self
            .library_open
            .as_ref()
            .and_then(|library| {
                let index = self.library_selected?;
                library.altium_entries.get(index)
            })
            .cloned()
        else {
            return;
        };
        self.altium_edit_designator = entry.designator.clone();
        self.altium_edit_comment = entry.comment.clone();
        self.altium_edit_description = entry.description.clone();
        self.altium_edit_rows = entry.parameters.clone();
        self.altium_edit_inputs.clear();
        // Drop the cached designator/comment/description boxes so the panel
        // re-seeds them from the working copy above.
        self.refresh_input(InputSlot::AltiumDesignator);
        self.refresh_input(InputSlot::AltiumComment);
        self.refresh_input(InputSlot::AltiumDescription);
        self.altium_edit_open = true;
        self.library_action = None;
        cx.notify();
    }

    /// The name and value boxes of Altium edited row `index`, created on first
    /// use.
    fn altium_edit_row_inputs(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        if let Some(row) = self.altium_edit_inputs.get(&index) {
            return (row.name.clone(), row.value.clone());
        }
        let (name, value) = self
            .altium_edit_rows
            .get(index)
            .cloned()
            .unwrap_or_default();
        let name_input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let value_input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let name_subscription = cx.subscribe_in(
            &name_input,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.altium_edit_row_changed(index, cx);
                }
            },
        );
        let value_subscription = cx.subscribe_in(
            &value_input,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.altium_edit_row_changed(index, cx);
                }
            },
        );
        self._input_subscriptions.push(name_subscription);
        self._input_subscriptions.push(value_subscription);
        self.altium_edit_inputs.insert(
            index,
            ParamRowInputs {
                name: name_input.clone(),
                value: value_input.clone(),
            },
        );
        (name_input, value_input)
    }

    /// Folds an edited Altium row box back into the working copy.
    fn altium_edit_row_changed(&mut self, index: usize, cx: &mut Context<Self>) {
        let (name, value) = self
            .altium_edit_inputs
            .get(&index)
            .map(|row| {
                (
                    row.name.read(cx).value().to_string(),
                    row.value.read(cx).value().to_string(),
                )
            })
            .unwrap_or_default();
        if let Some(row) = self.altium_edit_rows.get_mut(index) {
            row.0 = name;
            row.1 = value;
        }
        cx.notify();
    }

    /// Appends an empty row to the Altium working copy.
    fn add_altium_edit_row(&mut self, cx: &mut Context<Self>) {
        self.altium_edit_rows.push((String::new(), String::new()));
        self.altium_edit_inputs.clear();
        cx.notify();
    }

    /// Removes an Altium row; the boxes below it are re-seeded afterwards.
    fn remove_altium_edit_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.altium_edit_rows.len() {
            self.altium_edit_rows.remove(index);
        }
        self.altium_edit_inputs.clear();
        cx.notify();
    }

    /// Writes the edited Altium content back into the library file.
    fn save_altium_edit(&mut self, cx: &mut Context<Self>) {
        let Some(library) = self.library_open.clone() else {
            return;
        };
        let Some(index) = self.library_selected else {
            return;
        };
        let Some(entry) = library.altium_entries.get(index) else {
            return;
        };
        let result = match library.kind {
            OpenedKind::AltiumSchLib => merge::save_schlib_device(
                &library.path,
                &entry.name,
                &self.altium_edit_designator,
                &self.altium_edit_comment,
                &self.altium_edit_description,
                &self.altium_edit_rows,
            ),
            OpenedKind::AltiumPcbLib => merge::save_pcblib_footprint_parameters(
                &library.path,
                &entry.name,
                &self.altium_edit_rows,
            ),
            _ => return,
        };
        match result {
            Ok(()) => {
                self.show_toast_success(locale::t("Saved into the library file", "已保存到库文件"));
                self.altium_edit_open = false;
                self.altium_edit_rows.clear();
                self.altium_edit_inputs.clear();
                self.reload_altium_entries();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of the selected Altium device: the footprint it
    /// references goes with it when a footprint library is matched.
    fn confirm_delete_altium_device(&mut self, cx: &mut Context<Self>) {
        let (result, device_name, reference) = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(entry) = library.altium_entries.get(index) else {
                return;
            };
            (
                merge::delete_schlib_device(&library.path, &entry.name),
                entry.name.clone(),
                referenced_footprint(&entry.parameters),
            )
        };
        match result {
            Ok(()) => {
                let mut message = locale::t("Device deleted", "器件已删除").to_string();
                if let Some(footprint) =
                    self.cascade_footprint_deletion(&device_name, reference.as_deref())
                {
                    message.push_str(&format!(
                        " · {} {footprint}",
                        locale::t("Footprint deleted too", "封装已一并删除")
                    ));
                }
                self.show_toast_success(message);
                self.library_action = None;
                self.library_selected = None;
                self.altium_edit_open = false;
                self.altium_edit_rows.clear();
                self.altium_edit_inputs.clear();
                self.reload_altium_entries();
                self.refresh_matched();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of the selected device of an integrated library:
    /// its record is removed from the embedded schematic library inside the
    /// `.IntLib` and the stream is written back.
    fn confirm_delete_intlib_device(&mut self, cx: &mut Context<Self>) {
        let (result, device_name) = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(entry) = library.altium_entries.get(index) else {
                return;
            };
            (
                merge::delete_intlib_device(&library.path, &entry.name),
                entry.name.clone(),
            )
        };
        match result {
            Ok(()) => {
                self.show_toast_success(format!(
                    "{} {device_name}",
                    locale::t("Device deleted", "器件已删除")
                ));
                self.library_action = None;
                self.library_selected = None;
                self.reload_opened_library();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of the selected Altium footprint.
    fn confirm_delete_altium_footprint(&mut self, cx: &mut Context<Self>) {
        let result = {
            let Some(library) = self.library_open.as_ref() else {
                return;
            };
            let Some(index) = self.library_selected else {
                return;
            };
            let Some(entry) = library.altium_entries.get(index) else {
                return;
            };
            merge::delete_pcblib_footprint(&library.path, &entry.name)
        };
        match result {
            Ok(()) => {
                self.show_toast_success(locale::t("Footprint deleted", "封装已删除"));
                self.library_action = None;
                self.library_selected = None;
                self.altium_edit_open = false;
                self.altium_edit_rows.clear();
                self.altium_edit_inputs.clear();
                self.reload_altium_entries();
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }

    /// Confirms the deletion of one binary library file: the library goes with
    /// it, so the viewer closes.
    fn confirm_delete_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        match library_view::delete_file(path) {
            Ok(()) => {
                self.show_toast_success(locale::t("File deleted", "文件已删除"));
                self.library_action = None;
                self.library_open = None;
                self.library_selected = None;
            }
            Err(error) => self.show_toast_error(error.to_string()),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{companion_schematic_library, fuzzy_filter_names, fuzzy_name_score};

    #[test]
    fn a_pcblib_pairs_with_the_schlib_of_the_same_name() {
        let dir = std::env::temp_dir().join(format!("seex-pair-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pcb = dir.join("Demo.PcbLib");
        let sch = dir.join("Demo.SchLib");
        std::fs::write(&pcb, b"").unwrap();
        assert_eq!(companion_schematic_library(&pcb), None);
        std::fs::write(&sch, b"").unwrap();
        assert_eq!(companion_schematic_library(&pcb), Some(sch));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_kicad_mod_pairs_with_the_symbol_library_beside_its_pretty_folder() {
        let dir = std::env::temp_dir().join(format!("seex-pair-kicad-{}", std::process::id()));
        let pretty = dir.join("Demo.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(pretty.join("AAA.kicad_mod"), b"").unwrap();
        std::fs::write(dir.join("Demo.kicad_sym"), b"").unwrap();
        let modfile = pretty.join("AAA.kicad_mod");
        assert_eq!(
            companion_schematic_library(&modfile),
            Some(dir.join("Demo.kicad_sym"))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fuzzy_name_search_matches_substrings_subsequences_and_chinese() {
        let names = vec![
            "RP2040_A".to_string(),
            "R_0603".to_string(),
            "USB-C-16P".to_string(),
            "电压检测芯片".to_string(),
            "LPF".to_string(),
        ];
        let rp = fuzzy_filter_names(&names, "rp40");
        assert_eq!(rp[0].0, 0);
        assert!(rp.iter().all(|(index, _)| *index != 4));
        let dc = fuzzy_filter_names(&names, "电压检测");
        assert_eq!(dc[0].0, 3);
        let usb = fuzzy_filter_names(&names, "usb");
        assert_eq!(usb[0].0, 2);
        assert!(fuzzy_filter_names(&names, "zzzz").is_empty());
        assert!(fuzzy_name_score("RP2040", "rp2040_a").unwrap() > 1000);
    }

    #[test]
    fn fuzzy_filter_keeps_library_indices_for_selection() {
        let names = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        let filtered = fuzzy_filter_names(&names, "b");
        assert_eq!(filtered, vec![(1, "B".to_string())]);
    }
}

/// Opens a file or folder with the desktop's default: the file manager for a
/// folder, the associated application for a file.
fn open_path(path: &Path) {
    let native = path.to_string_lossy().replace('/', "\\");
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(&native).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    #[cfg(not(any(unix, target_os = "windows")))]
    let _ = path;
}
