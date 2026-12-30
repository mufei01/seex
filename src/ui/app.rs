//! Application state and root layout.
//!
//! The window frame is the same one the egui front end drew: a 64px top bar on
//! `surface`, a 52px status bar on `surface`, and a scrollable central panel on
//! `app_bg` with 24×18 padding. What moved is the toast: it used to float over
//! the page at the top-right and now sits inside the status bar.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver, Sender},
};
use std::time::{Duration, Instant};

use gpui::*;
use gpui_component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::ScrollbarMode;
use gpui_component::slider::SliderState;
use gpui_component::{InteractiveElementExt as _, Root, Theme as KitTheme, ThemeMode};

use crate::config::{AppConfig, ExportConfig, MonitorConfig};
use crate::model_download::ModelDownloadState;
use crate::monitor::{MonitorHandle, MonitorState};
use crate::part_metadata::PartMetadataState;
use crate::ui::fonts::FontSlot;
use crate::ui::locale::{self, Lang};
use crate::ui::{comic, components, fonts, theme};
use crate::update::UpdateSource;

pub const PATTERN_QUICK: &str = "regex:(?m)^(C\\d{3,})$";
pub const PATTERN_FULL: &str = "regex:编号[：:]\\s*(C\\d+)";
/// How long after start-up the first background update check runs, and how
/// often it asks again. The check used to happen only when someone pressed the
/// button on the More page, so a release could sit unnoticed indefinitely.
const UPDATE_CHECK_DELAY: Duration = Duration::from_secs(5);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Monitor,
    Export,
    /// BOM workbook import: several parts, five fixed parameters and three
    /// exported folders (schematic, footprint, datasheet). 3D availability is
    /// shown in the preview and embedded in Altium PcbLib.
    BomExport,
    /// Standalone PCB → Interactive HTML BOM / soldering map.
    WaveBom,
    Settings,
    /// The library viewer: the symbols, footprints and 3D models an export
    /// produced, linked into one component each.
    Libraries,
    /// The standalone LCSC model download page: the collected part numbers,
    /// each checked for an EasyEDA 3D model.
    Models,
    /// Standalone Altium `.SchLib` version converter: drop a schematic library
    /// in, see which format it is and write it out in another format.
    AdConvert,
}

/// Which pane of the soldering-map settings panel is showing: the reference
/// dialog's General tab or its HTML-defaults tab.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WaveSettingsTab {
    General,
    HtmlDefaults,
}

/// Every text box the pages own, created the first time a page asks for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputSlot {
    MatchedPath,
    ExportPath,
    LibraryName,
    Parallel,
    StrokeHex,
    FillHex,
    FontSearch,
    CadenceRoot,
    AllegroProduct,
    /// Capture symbol library (`.olb` file or folder).
    CadenceOlb,
    /// Allegro footprint folder (`.dra` / `.psm`).
    CadenceFootprints,
    /// Allegro padstack folder (`.pad`).
    CadencePadstacks,
    /// STEP model folder.
    CadenceModels,
    /// The designator box of the Altium device editor.
    AltiumDesignator,
    /// The comment box of the Altium device editor.
    AltiumComment,
    /// The description box of the Altium device editor.
    AltiumDescription,
    /// The folder the Models page saves downloaded STEP files into.
    ModelPath,
    /// BOM workbook selected for BOM export mode.
    BomExcelPath,
    /// Root folder of the three BOM output folders.
    BomOutputPath,
    /// Altium .PcbDoc selected for the standalone soldering map.
    WavePcbPath,
    /// Folder the soldering-map HTML is written into.
    WaveOutputPath,
    /// Comma-separated BOM check-off column names written into the HTML config.
    WaveCheckboxes,
    /// Library viewer: fuzzy name search in the left entry list.
    LibrarySearch,
}

/// The two text boxes of one parameter row in the custom-parameter editor,
/// created the first time the editor draws that row.
pub struct ParamRowInputs {
    pub name: Entity<InputState>,
    pub value: Entity<InputState>,
}

pub enum ManualImportStatus {
    Imported(usize),
    NoIds,
}

/// The two schematic colours the Export settings can pick, named so the picker
/// registry, the hex boxes and the exporter all agree on which is which.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ColorSlot {
    Stroke,
    Fill,
}

impl ColorSlot {
    pub const ALL: [ColorSlot; 2] = [ColorSlot::Stroke, ColorSlot::Fill];

    fn index(self) -> usize {
        match self {
            ColorSlot::Stroke => 0,
            ColorSlot::Fill => 1,
        }
    }

    /// The box beside the swatch, which shows and edits the same colour.
    fn input_slot(self) -> InputSlot {
        match self {
            ColorSlot::Stroke => InputSlot::StrokeHex,
            ColorSlot::Fill => InputSlot::FillHex,
        }
    }

    /// The colour the slot carries, or `None` for the fill slot's "no colour".
    fn color(self, ui: &SeexUi) -> Option<[u8; 3]> {
        match self {
            ColorSlot::Stroke => Some(ui.schematic_stroke_color),
            ColorSlot::Fill => ui.schematic_fill_color,
        }
    }
}

#[derive(Clone, Default)]
pub struct UpdateState {
    pub checking: bool,
    pub checked: bool,
    /// The source the current answer (or the in-flight request) belongs to.
    /// A result that arrives after the user switched sources is discarded.
    pub source: UpdateSource,
    pub latest_version: Option<String>,
    pub release_url: Option<String>,
    /// Where this build's release asset can be downloaded; `None` for a
    /// platform the release has no build for.
    pub asset_url: Option<String>,
    /// The asset is being downloaded / swapped in on the worker thread.
    pub updating: bool,
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Why the automatic update could not be finished; the release page link
    /// beside it is the fallback.
    pub install_error: Option<String>,
    pub error: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(serde::Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Clone, Copy)]
pub enum FileDialogKind {
    SaveCsv,
    /// The folder the Export page writes into.
    PickFolder,
    /// A folder for one of the Cadence output locations.
    PickCadenceFolder(PathField),
    /// An existing Capture library to merge the symbols into.
    PickOlb,
    /// The Cadence installation to bind.
    PickCadenceRoot,
    /// The schematic library file the viewer opens.
    PickSchLibFile,
    /// The footprint library file the viewer matches against.
    PickFootprintLibFile,
    /// The `.SchLib` the AD version converter page reads.
    PickAdLibraryFile,
    /// The folder the Models page downloads STEP files into.
    PickModelFolder,
    /// BOM export mode: choose the Excel workbook.
    PickBomExcel,
    /// BOM export mode: choose the root output folder.
    PickBomOutputFolder,
    /// Soldering map: choose the .PcbDoc source file.
    PickPcbFile,
    /// Soldering map: choose the output folder.
    PickWaveOutputFolder,
}

impl FileDialogKind {
    /// Whether the dialog picks a folder rather than a file.
    pub fn wants_folder(self) -> bool {
        !matches!(
            self,
            FileDialogKind::SaveCsv
                | FileDialogKind::PickOlb
                | FileDialogKind::PickSchLibFile
                | FileDialogKind::PickFootprintLibFile
                | FileDialogKind::PickAdLibraryFile
                | FileDialogKind::PickBomExcel
                | FileDialogKind::PickPcbFile
        )
    }
}

/// The four output locations of a Cadence export.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathField {
    Symbols,
    Footprints,
    Padstacks,
    Models,
}

impl PathField {
    pub fn input_slot(self) -> InputSlot {
        match self {
            PathField::Symbols => InputSlot::CadenceOlb,
            PathField::Footprints => InputSlot::CadenceFootprints,
            PathField::Padstacks => InputSlot::CadencePadstacks,
            PathField::Models => InputSlot::CadenceModels,
        }
    }

    fn of_slot(slot: InputSlot) -> Option<Self> {
        match slot {
            InputSlot::CadenceOlb => Some(PathField::Symbols),
            InputSlot::CadenceFootprints => Some(PathField::Footprints),
            InputSlot::CadencePadstacks => Some(PathField::Padstacks),
            InputSlot::CadenceModels => Some(PathField::Models),
            _ => None,
        }
    }

    /// The value a picked folder gives the field. A symbol folder stays a
    /// folder: the category libraries in it are found at export time.
    fn value_for_folder(self, folder: &str) -> String {
        folder.trim().trim_end_matches(['/', '\\']).to_string()
    }

    /// The value the field currently holds.
    pub fn value(self, state: &MonitorState) -> String {
        match self {
            PathField::Symbols => state.export_cadence_olb.clone(),
            PathField::Footprints => state.export_cadence_footprint_dir.clone(),
            PathField::Padstacks => state.export_cadence_padstack_dir.clone(),
            PathField::Models => state.export_cadence_model_dir.clone(),
        }
    }

    /// Writes `value` into the state this field stands for.
    pub fn store(self, state: &mut MonitorState, value: &str) {
        let value = value.trim().trim_matches('"').trim().to_string();
        match self {
            PathField::Symbols => state.export_cadence_olb = value,
            PathField::Footprints => state.export_cadence_footprint_dir = value,
            PathField::Padstacks => state.export_cadence_padstack_dir = value,
            PathField::Models => state.export_cadence_model_dir = value,
        }
    }
}

/// What the library viewer is waiting for the user to confirm: a deletion
/// shown as a confirmation strip before it runs.
#[derive(Clone, Debug)]
pub enum LibraryAction {
    /// The selected KiCad symbol is deleted from its library.
    DeleteSymbol,
    /// The selected KiCad footprint file is deleted.
    DeleteFootprint,
    /// The selected Altium device is deleted from its `.SchLib`.
    DeleteAltiumDevice,
    /// The selected device is deleted from its integrated library (`.IntLib`).
    DeleteIntlibDevice,
    /// The selected Altium footprint is deleted from its `.PcbLib`.
    DeleteAltiumFootprint,
    /// One file of a binary library is deleted.
    DeleteFile(std::path::PathBuf),
}

pub struct FileDialogResult {
    pub kind: FileDialogKind,
    pub path: Option<PathBuf>,
}

pub enum ToastMessage {
    Success(String),
    Error(String),
    Info(String),
}

#[derive(Default)]
pub struct ToastState {
    pub message: Option<ToastMessage>,
    pub show_until: Option<Instant>,
}

/// Where a hover hint is shown. Hints that explain a row of controls are drawn
/// under that row; the rest fall back to the status bar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HintArea {
    StatusBar,
    ExportToggles,
}

pub struct SeexUi {
    pub state: Arc<Mutex<MonitorState>>,
    /// Check and download state of the Models page, shared with its workers.
    pub model_download: Arc<Mutex<ModelDownloadState>>,
    /// Brief name / category / package / parameter cache for matched parts.
    pub part_metadata: Arc<Mutex<PartMetadataState>>,
    _monitor: MonitorHandle,
    pub page: Page,
    pub pin_on_top: bool,
    /// Collect page: the clipboard history drawer is shown.
    pub show_history: bool,
    /// Set while the comic title bar has the pointer pressed, so the first
    /// motion turns into a window drag.
    title_drag: bool,
    /// `(width, height, scale, maximised)` the native rounded window region was
    /// last built for; rebuilding it only when one of these changes keeps the
    /// per-frame render free of region work.
    window_region: Option<(f32, f32, f32, bool)>,
    pub show_matched: bool,
    pub clear_confirm: bool,
    last_theme_check: Instant,
    pub update_state: Arc<Mutex<UpdateState>>,
    /// Update checks and downloads go either straight to GitHub or through
    /// the mirror selected in Settings → About & updates.
    pub update_source: UpdateSource,
    /// When the next background update check falls due.
    next_update_check: Instant,
    pub theme_preset: String,
    pub schematic_stroke_color: [u8; 3],
    /// `None` is the "no colour" fill: the symbol body keeps its outline and is
    /// exported with a transparent area.
    pub schematic_fill_color: Option<[u8; 3]>,
    pub schematic_stroke_hex: String,
    pub schematic_fill_hex: String,
    /// One picker per schematic colour, created the first time the Export page
    /// draws the swatch, so the constructor need not ask for a `Window`.
    color_pickers: HashMap<ColorSlot, Entity<ColorPickerState>>,
    /// Set when a hex box edits a colour. The picker cannot be told from there
    /// (no `Window`), so the next render pushes the value into its sliders.
    color_sync: [bool; 2],
    pub manual_import_text: String,
    pub manual_import_status: Option<ManualImportStatus>,
    /// The manual-import box on the Collect page.
    pub import_input: Entity<InputState>,
    /// One text box per [`InputSlot`], created the first time a page asks for
    /// it so the constructor need not know every field up front.
    inputs: HashMap<InputSlot, Entity<InputState>>,
    pub(crate) _input_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
    pub file_dialog_tx: Sender<FileDialogResult>,
    pub file_dialog_rx: Receiver<FileDialogResult>,
    pub file_dialog_running: bool,
    pub file_dialog_start_time: Option<Instant>,
    pub toast_state: ToastState,
    /// What the control under the pointer does, and where to show it.
    pub hover_hint: Option<(HintArea, SharedString)>,
    config_dirty: bool,
    config_save_time: Option<Instant>,
    /// Roman-script face chosen on the Font page; `None` means the platform UI
    /// face picked at start-up.
    pub font_latin_choice: Option<String>,
    /// CJK face, which GPUI uses as the fallback for Han characters.
    pub font_han_choice: Option<String>,
    /// The family every text run starts from.
    pub font_latin: SharedString,
    /// Consulted only for characters the Latin family cannot draw.
    pub han_fallbacks: FontFallbacks,
    /// Every installed family, arranged for the two pickers.
    pub latin_choices: Vec<String>,
    pub han_choices: Vec<String>,
    /// Which picker, if either, is open on the Font page.
    pub font_picker: Option<FontSlot>,
    /// Every family the system reports, read once at start-up.
    pub font_names: Vec<String>,
    /// The face used for timestamps and other monospaced text.
    pub mono_family: SharedString,
    /// Why the last attempt to bind a Cadence folder failed.
    pub cadence_bind_error: Option<String>,
    /// The schematic library file the viewer has picked; empty until one is.
    pub library_sch_path: String,
    /// AD version converter page: the `.SchLib` the user dropped or picked.
    pub ad_convert_path: String,
    /// What `detect_schlib` said about `ad_convert_path`.
    pub ad_convert_info: Option<crate::altium::version::SchlibVersionInfo>,
    /// Target format the converter writes.
    pub ad_convert_target: crate::altium::version::AdLibVersion,
    /// Status line of the last detection/conversion attempt.
    pub ad_convert_message: Option<String>,
    pub ad_convert_ok: bool,
    /// Where the last conversion was written.
    pub ad_convert_output: Option<std::path::PathBuf>,
    /// The footprint library file matched against it; empty until one is.
    pub library_fp_path: String,
    /// The footprint library the schematic library's devices cascade into when
    /// they are deleted.
    pub matched_footprint: Option<crate::ui::pages::libraries::MatchedFootprint>,
    /// Whether the viewer shows the footprint library view rather than the
    /// schematic one.
    pub library_show_footprints: bool,
    /// The width (px) of the library list pane; changed by dragging the splitter.
    pub library_list_width: f32,
    /// While the splitter is being dragged: (pointer start x, start width).
    pub library_split_drag: Option<(f32, f32)>,
    /// The library file the viewer has open; `None` until one is picked.
    pub library_open: Option<crate::ui::pages::libraries::OpenedLibrary>,
    /// The entry selected in the open library: a symbol or footprint index.
    pub library_selected: Option<usize>,
    /// The deletion the viewer is waiting to confirm.
    pub library_action: Option<LibraryAction>,
    /// Whether the selected symbol's content editor is open.
    pub device_edit_open: bool,
    /// The working copy of the selected symbol's properties while editing.
    pub device_edit_rows: Vec<(String, String)>,
    /// One pair of text boxes per edited row, keyed by row index; cleared
    /// whenever the rows change so every box is re-seeded from the working copy.
    pub(crate) device_edit_inputs: HashMap<usize, ParamRowInputs>,
    /// The Altium content editor is open for the selected entry.
    pub altium_edit_open: bool,
    /// Working copy of the selected Altium entry's designator, comment and
    /// description (`.SchLib` devices).
    pub altium_edit_designator: String,
    pub altium_edit_comment: String,
    pub altium_edit_description: String,
    /// Working copy of the selected Altium entry's parameter rows.
    pub altium_edit_rows: Vec<(String, String)>,
    /// One pair of text boxes per Altium edited row, keyed by row index.
    pub(crate) altium_edit_inputs: HashMap<usize, ParamRowInputs>,
    /// Rows parsed from the BOM Excel workbook, refreshed by Import.
    pub bom_rows: Vec<crate::bom_export::BomImportRow>,
    /// Result of the most recent BOM workbook read.
    pub bom_import_message: Option<String>,
    pub bom_import_ok: bool,
    /// The workbook path the current preview was loaded from. A newly chosen
    /// file resets the export path to that file's directory.
    pub bom_excel_loaded_path: String,
    /// The PCB path the soldering-map output path was last aligned to.
    pub wave_pcb_loaded_path: String,
    /// Worker state of the BOM export mode.
    pub bom_run: Arc<Mutex<crate::bom_export::BomRunState>>,
    /// Worker state of the soldering-map HTML generator.
    pub ibom_run: Arc<Mutex<crate::ibom::IbomRunState>>,
    /// Which soldering-map settings tab is open.
    pub wave_settings_tab: WaveSettingsTab,
    /// Board-rotation slider of the HTML-defaults tab, created the first time
    /// the soldering-map page is drawn.
    pub wave_rotation_slider: Option<Entity<SliderState>>,
}

pub fn app_title() -> String {
    "seex: seek and export".to_string()
}

/// Keeps the window above the others, the way the old `PIN` button did.
///
/// GPUI exposes no window-level API, so this reaches for the platform call on
/// the window it finds by title, after checking that the window really belongs
/// to this process.
#[cfg(windows)]
pub fn set_always_on_top(on_top: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowPos,
    };

    let title: Vec<u16> = app_title()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if hwnd.is_null() {
        return;
    }

    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != std::process::id() {
        return;
    }

    let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe { SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE) };
}

#[cfg(not(windows))]
pub fn set_always_on_top(_on_top: bool) {}

/// Rounds the window's corners the way Windows 11 and macOS do, by asking the
/// compositor for the rounded preference. On older Windows the request is
/// ignored, which leaves the square frame rather than failing.
#[cfg(windows)]
pub fn round_window_corners() {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    /// `DWMWA_WINDOW_CORNER_PREFERENCE`, with `DWMWCP_ROUND` as its value.
    const CORNER_PREFERENCE: u32 = 33;
    const ROUND: u32 = 2;

    let title: Vec<u16> = app_title()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(std::ptr::null(), title.as_ptr())
    };
    if hwnd.is_null() {
        return;
    }

    let mut pid = 0u32;
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, &mut pid)
    };
    if pid != std::process::id() {
        return;
    }

    let round = ROUND;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            CORNER_PREFERENCE,
            std::ptr::addr_of!(round).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn round_window_corners() {}

/// Opens the window and keeps it alive until the user closes it.
pub fn run() {
    set_windows_app_id();
    // A previous in-app update renamed the old binary aside; it can only be
    // removed now that the old process is gone.
    crate::update::cleanup_old_binary();

    gpui_platform::application().run(|cx| {
        gpui_component::init(cx);

        let dark = theme::detect_dark_mode();
        theme::set_dark_mode(dark);
        // The comic skin always paints its warm paper, whatever the system
        // appearance, so the kit's own widgets stay on the light palette too.
        let mode = if theme::is_comic() {
            ThemeMode::Light
        } else if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        KitTheme::change(mode, None, cx);
        // Always show the scrollbars so every scrollable area tells you there
        // is more content below.
        KitTheme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        comic::apply_kit(cx);

        let font_names = cx.text_system().all_font_names();
        // The kit draws its own widgets — tooltips, text boxes — from its theme
        // font, so the saved family has to be pushed there at start-up too, not
        // only when the user picks one on the Font page.
        let saved = AppConfig::load().latin_font;
        let fallback_family = saved.unwrap_or_else(|| system_font(&font_names).to_string());
        let display_family = fonts::display_family(&font_names, &fallback_family);
        let family: SharedString = fallback_family.into();
        fonts::remember_display(display_family);
        cx.global_mut::<KitTheme>().font_family = family.clone();
        fonts::remember(fonts::ui_font(
            family,
            FontFallbacks::from_fonts(fonts::han_chain(AppConfig::load().han_font.as_deref())),
        ));

        let bounds = Bounds::new(point(px(120.0), px(80.0)), size(px(1144.0), px(900.0)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(1080.0), px(720.0))),
            // The window draws its own comic title bar (the pink strip with
            // the chunky window buttons); the native title bar is hidden.
            titlebar: Some(TitlebarOptions {
                title: Some(app_title().into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(9.0), px(9.0))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            // Transparent window so the rounded comic frame's corners and its
            // hard offset shadow can fall on the desktop instead of a square
            // window box.
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let opened = cx.open_window(options, |window, cx| {
            window.set_window_title(&app_title());
            crate::ui::windowing::install(window);
            let view = cx.new(|cx| SeexUi::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx).bg(gpui::transparent_black()))
        });
        // gpui opens the window asynchronously: round its corners once it exists.
        cx.spawn(async move |cx| {
            let _ = &cx;
            match opened.await {
                Ok(_) => {
                    if !theme::is_comic() {
                        round_window_corners();
                    }
                }
                Err(error) => eprintln!("seex: could not open its window: {error}"),
            }
        })
        .detach();

        // Ask again once the window is mapped: some compositors ignore the
        // preference when it arrives with the very first frame.
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            if !theme::is_comic() {
                round_window_corners();
            }
        })
        .detach();
    });
}

/// The platform's own UI face, in the order Windows itself prefers.
pub fn system_font(installed: &[String]) -> &'static str {
    [
        "Segoe UI Variable Text",
        "Segoe UI Variable Display",
        "Segoe UI Variable",
        "Segoe UI",
        "Microsoft YaHei UI",
        "MiSans",
        "Noto Sans",
        "Arial",
    ]
    .into_iter()
    .find(|name| installed.iter().any(|font| font == name))
    .unwrap_or("Segoe UI")
}

/// The monospaced counterpart, for timestamps.
pub fn mono_font(installed: &[String]) -> &'static str {
    ["Cascadia Mono", "Consolas", "JetBrains Mono", "Courier New"]
        .into_iter()
        .find(|name| installed.iter().any(|font| font == name))
        .unwrap_or_else(|| system_font(installed))
}

impl SeexUi {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let config = AppConfig::load();
        theme::set_theme_index(theme::theme_index(&config.theme));
        comic::apply_kit(cx);

        let mut initial = MonitorState::new();
        apply_config_to_state(&config, &mut initial);
        initial.set_keyword(build_keyword(true, true));
        let configured_bom_excel_path = initial.bom_excel_path.clone();
        let configured_wave_pcb_path = initial.wave_pcb_path.clone();

        let state = Arc::new(Mutex::new(initial));
        let monitor = MonitorHandle::spawn(Arc::clone(&state));
        let (file_dialog_tx, file_dialog_rx) = mpsc::channel();

        let font_names = cx.text_system().all_font_names();
        let mono_family: SharedString = mono_font(&font_names).into();
        let latin_choices = fonts::choices(
            &font_names,
            fonts::FontSlot::Latin,
            config.latin_font.as_deref(),
        );
        let han_choices = fonts::choices(
            &font_names,
            fonts::FontSlot::Han,
            config.han_font.as_deref(),
        );
        let font_latin: SharedString = config
            .latin_font
            .clone()
            .unwrap_or_else(|| system_font(&font_names).to_string())
            .into();
        fonts::remember_display(fonts::display_family(&font_names, &font_latin));
        let han_fallbacks = FontFallbacks::from_fonts(fonts::han_chain(config.han_font.as_deref()));
        locale::set_lang(if config.ui_language.eq_ignore_ascii_case("chinese") {
            Lang::Zh
        } else {
            Lang::En
        });

        let import_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(locale::t(
                "Paste IDs like C2040, C42 — Enter imports",
                "粘贴编号（如 C2040, C42），回车导入",
            ))
        });
        // Enter in the import box imports the ids straight away: one less
        // button to click for the common paste-and-go case.
        let import_subscription = cx.subscribe_in(
            &import_input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        ..
                    }
                ) {
                    this.import_ids(window, cx);
                    cx.notify();
                }
            },
        );

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    this.tick(cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            state,
            model_download: Arc::new(Mutex::new(ModelDownloadState::default())),
            part_metadata: Arc::new(Mutex::new(PartMetadataState::default())),
            _monitor: monitor,
            page: Page::Monitor,
            pin_on_top: false,
            show_history: false,
            title_drag: false,
            window_region: None,
            show_matched: true,
            clear_confirm: false,
            last_theme_check: Instant::now(),
            update_state: Arc::new(Mutex::new(UpdateState::default())),
            update_source: UpdateSource::from_config(&config.update_source),
            next_update_check: Instant::now() + UPDATE_CHECK_DELAY,
            theme_preset: theme::normalize_theme_name(&config.theme),
            schematic_stroke_color: config.export.schematic_stroke_color,
            schematic_fill_color: config.export.schematic_fill_color,
            schematic_stroke_hex: color_to_hex(config.export.schematic_stroke_color),
            schematic_fill_hex: config
                .export
                .schematic_fill_color
                .map(color_to_hex)
                .unwrap_or_default(),
            color_pickers: HashMap::new(),
            color_sync: [false; 2],
            manual_import_text: String::new(),
            manual_import_status: None,
            import_input,
            inputs: HashMap::new(),
            _input_subscriptions: Vec::new(),
            _subscriptions: vec![import_subscription],
            file_dialog_tx,
            file_dialog_rx,
            file_dialog_running: false,
            file_dialog_start_time: None,
            toast_state: ToastState::default(),
            hover_hint: None,
            config_dirty: false,
            config_save_time: None,
            font_latin_choice: config.latin_font.clone(),
            font_han_choice: config.han_font.clone(),
            font_latin,
            han_fallbacks,
            latin_choices,
            han_choices,
            font_picker: None,
            font_names,
            mono_family,
            cadence_bind_error: None,
            library_sch_path: String::new(),
            ad_convert_path: String::new(),
            ad_convert_info: None,
            ad_convert_target: crate::altium::version::AdLibVersion::Modern,
            ad_convert_message: None,
            ad_convert_ok: false,
            ad_convert_output: None,
            library_fp_path: String::new(),
            matched_footprint: None,
            library_show_footprints: false,
            library_list_width: 300.0,
            library_split_drag: None,
            library_open: None,
            library_selected: None,
            library_action: None,
            device_edit_open: false,
            device_edit_rows: Vec::new(),
            device_edit_inputs: HashMap::new(),
            altium_edit_open: false,
            altium_edit_designator: String::new(),
            altium_edit_comment: String::new(),
            altium_edit_description: String::new(),
            altium_edit_rows: Vec::new(),
            altium_edit_inputs: HashMap::new(),
            bom_rows: Vec::new(),
            bom_import_message: None,
            bom_import_ok: false,
            bom_excel_loaded_path: configured_bom_excel_path,
            wave_pcb_loaded_path: configured_wave_pcb_path,
            bom_run: Arc::new(Mutex::new(crate::bom_export::BomRunState::default())),
            ibom_run: Arc::new(Mutex::new(crate::ibom::IbomRunState::default())),
            wave_settings_tab: WaveSettingsTab::General,
            wave_rotation_slider: None,
        }
    }

    /// The text box for `slot`, created on first use so each page can own its
    /// own fields without the constructor listing them all.
    pub fn input(
        &mut self,
        slot: InputSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(entity) = self.inputs.get(&slot) {
            return entity.clone();
        }
        let (placeholder, value) = self.input_seed(slot);
        let entity = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        let subscription = cx.subscribe_in(
            &entity,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.input_changed(slot, cx);
                }
            },
        );
        self._input_subscriptions.push(subscription);
        self.inputs.insert(slot, entity.clone());
        entity
    }

    /// Drops the cached box for `slot`, so the next frame seeds it from the state
    /// again (used when something other than typing changed the value, e.g. the
    /// export target switch restoring that target's export directory).
    pub fn refresh_input(&mut self, slot: InputSlot) {
        self.inputs.remove(&slot);
    }

    /// The current contents of `slot`'s box.
    pub fn input_value(&self, slot: InputSlot, cx: &App) -> String {
        self.inputs
            .get(&slot)
            .map(|entity| entity.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// The colour picker behind one of the two swatches, created on first use
    /// for the same reason the text boxes are.
    pub fn color_picker(
        &mut self,
        slot: ColorSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ColorPickerState> {
        if let Some(entity) = self.color_pickers.get(&slot) {
            return entity.clone();
        }
        // "No colour" has no sliders of its own: the picker starts from black,
        // which is only what the wheel shows until the user picks something.
        let color = theme::hsla_of(slot.color(self).unwrap_or([0, 0, 0]));
        let entity = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
        let subscription = cx.subscribe_in(
            &entity,
            window,
            move |this, _picker, event: &ColorPickerEvent, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    this.color_picked(slot, *color, window, cx);
                }
            },
        );
        self._input_subscriptions.push(subscription);
        self.color_pickers.insert(slot, entity.clone());
        entity
    }

    /// Folds a colour chosen in the picker back into the state the exporter
    /// reads, the hex box beside the swatch, and the saved config.
    fn color_picked(
        &mut self,
        slot: ColorSlot,
        color: Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rgb = theme::rgb_of(color);
        match slot {
            ColorSlot::Stroke => {
                self.schematic_stroke_color = rgb;
                self.schematic_stroke_hex = color_to_hex(rgb);
            }
            ColorSlot::Fill => {
                self.schematic_fill_color = Some(rgb);
                self.schematic_fill_hex = color_to_hex(rgb);
            }
        }
        let hex = color_to_hex(rgb);
        let input = self.input(slot.input_slot(), window, cx);
        input.update(cx, |state, cx| state.set_value(hex, window, cx));
        self.color_sync[slot.index()] = false;
        self.mark_config_dirty();
        cx.notify();
    }

    /// Picks the "no colour" candidate: the fill stops painting the symbol body
    /// and the popup closes, the way a palette choice does.
    pub fn clear_color(&mut self, slot: ColorSlot, window: &mut Window, cx: &mut Context<Self>) {
        if slot == ColorSlot::Fill {
            self.schematic_fill_color = None;
            self.schematic_fill_hex = String::new();
        }
        let input = self.input(slot.input_slot(), window, cx);
        input.update(cx, |state, cx| state.set_value("", window, cx));
        if let Some(picker) = self.color_pickers.get(&slot).cloned() {
            picker.update(cx, |state, cx| {
                state.clear_value(window, cx);
                state.set_open(false, cx);
            });
        }
        self.color_sync[slot.index()] = false;
        self.mark_config_dirty();
        cx.notify();
    }

    /// Pushes a colour typed into a hex box into its picker. The slider drag is
    /// the picker's own business, so this only runs for boxes the user edited.
    pub fn sync_color_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for slot in ColorSlot::ALL {
            if !self.color_sync[slot.index()] {
                continue;
            }
            let Some(picker) = self.color_pickers.get(&slot).cloned() else {
                continue;
            };
            let color = slot.color(self).map(theme::hsla_of);
            picker.update(cx, |state, cx| match color {
                Some(color) => state.set_value(color, window, cx),
                None => state.clear_value(window, cx),
            });
            self.color_sync[slot.index()] = false;
        }
    }

    /// Drops both picker popups, which the target switch does when it hides the
    /// colour rows out from under an open popup.
    pub fn close_color_pickers(&mut self, cx: &mut Context<Self>) {
        for picker in self.color_pickers.values() {
            picker.update(cx, |state, cx| state.set_open(false, cx));
        }
    }

    /// The colour a swatch shows, or `None` for the fill's "no colour".
    pub fn color_of(&self, slot: ColorSlot) -> Option<[u8; 3]> {
        slot.color(self)
    }

    fn input_seed(&self, slot: InputSlot) -> (&'static str, String) {
        let state = self.state.lock().ok();
        let field = |get: fn(&MonitorState) -> String| {
            state.as_ref().map(|state| get(state)).unwrap_or_default()
        };
        match slot {
            InputSlot::MatchedPath => (
                locale::t("BOM CSV file", "BOM CSV 文件"),
                field(|state| state.matched_save_path.clone()),
            ),
            InputSlot::ExportPath => (
                locale::t("Export directory", "导出目录"),
                field(|state| state.export_output_path.clone()),
            ),
            InputSlot::LibraryName => (
                locale::t("Library name", "库名称"),
                field(|state| state.export_library_name.clone()),
            ),
            InputSlot::Parallel => (
                locale::t("Parallel jobs", "并行任务数"),
                field(|state| state.export_parallel.to_string()),
            ),
            InputSlot::StrokeHex => ("#RRGGBB", self.schematic_stroke_hex.clone()),
            InputSlot::FillHex => (
                locale::t("no colour", "无颜色"),
                self.schematic_fill_hex.clone(),
            ),
            InputSlot::FontSearch => (locale::t("Search fonts", "搜索字体"), String::new()),
            InputSlot::LibrarySearch => (
                locale::t("Search names (fuzzy)", "按名称搜索（支持模糊）"),
                String::new(),
            ),
            InputSlot::CadenceRoot => (
                locale::t(
                    "Use Browse to bind, e.g. D:\\Cadence\\SPB_26.1",
                    "点击浏览绑定，例如 D:\\Cadence\\SPB_26.1",
                ),
                field(|state| state.export_cadence_root.clone()),
            ),
            InputSlot::AllegroProduct => (
                locale::t("Found when binding", "绑定时自动识别"),
                field(|state| state.export_allegro_product.clone()),
            ),
            InputSlot::CadenceOlb => (
                locale::t(
                    "Folder or .olb, e.g. D:\\Libs\\symbols",
                    "文件夹或 .olb，例如 D:\\Libs\\symbols",
                ),
                field(|state| state.export_cadence_olb.clone()),
            ),
            InputSlot::CadenceFootprints => (
                locale::t("e.g. D:\\Libs\\footprints", "例如 D:\\Libs\\footprints"),
                field(|state| state.export_cadence_footprint_dir.clone()),
            ),
            InputSlot::CadencePadstacks => (
                locale::t("e.g. D:\\Libs\\padstacks", "例如 D:\\Libs\\padstacks"),
                field(|state| state.export_cadence_padstack_dir.clone()),
            ),
            InputSlot::CadenceModels => (
                locale::t("e.g. D:\\Libs\\3D_Models", "例如 D:\\Libs\\3D_Models"),
                field(|state| state.export_cadence_model_dir.clone()),
            ),
            InputSlot::AltiumDesignator => (
                locale::t("e.g. R?", "例如 R?"),
                self.altium_edit_designator.clone(),
            ),
            InputSlot::AltiumComment => (
                locale::t("Comment", "注释"),
                self.altium_edit_comment.clone(),
            ),
            InputSlot::AltiumDescription => (
                locale::t("Description", "描述"),
                self.altium_edit_description.clone(),
            ),
            InputSlot::ModelPath => (
                locale::t("Model download folder", "模型下载目录"),
                field(|state| state.model_download_path.clone()),
            ),
            InputSlot::BomExcelPath => (
                locale::t("BOM Excel workbook (.xlsx)", "BOM Excel 表格（.xlsx）"),
                field(|state| state.bom_excel_path.clone()),
            ),
            InputSlot::BomOutputPath => (
                locale::t("BOM export directory", "BOM 导出目录"),
                field(|state| state.bom_output_path.clone()),
            ),
            InputSlot::WavePcbPath => (
                locale::t(
                    "Altium PCB document (.PcbDoc)",
                    "Altium PCB 文件（.PcbDoc）",
                ),
                field(|state| state.wave_pcb_path.clone()),
            ),
            InputSlot::WaveOutputPath => (
                locale::t("Soldering-map export directory", "焊接图导出目录"),
                field(|state| state.wave_output_path.clone()),
            ),
            InputSlot::WaveCheckboxes => (
                locale::t("e.g. Sourced,Placed", "例如 Sourced,Placed"),
                field(|state| state.wave_bom.checkboxes.clone()),
            ),
        }
    }

    /// Folds an edited box back into the state it stands for.
    fn input_changed(&mut self, slot: InputSlot, cx: &mut Context<Self>) {
        let value = self.input_value(slot, cx);
        match slot {
            InputSlot::MatchedPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.set_matched_save_path(crate::monitor::normalize_path_string(&value));
                }
            }
            InputSlot::ExportPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.export_output_path = crate::monitor::normalize_path_string(&value);
                }
            }
            InputSlot::CadenceRoot => {
                if let Ok(mut state) = self.state.lock() {
                    state.export_cadence_root = value.trim().to_string();
                }
            }
            InputSlot::AllegroProduct => {
                if let Ok(mut state) = self.state.lock() {
                    state.export_allegro_product = value.trim().to_string();
                }
            }
            InputSlot::CadenceOlb
            | InputSlot::CadenceFootprints
            | InputSlot::CadencePadstacks
            | InputSlot::CadenceModels => {
                if let (Some(field), Ok(mut state)) = (PathField::of_slot(slot), self.state.lock())
                {
                    field.store(&mut state, &value);
                }
            }
            InputSlot::LibraryName => {
                if let Ok(mut state) = self.state.lock() {
                    state.export_library_name = value;
                }
            }
            InputSlot::Parallel => {
                if let Ok(parallel) = value.trim().parse::<usize>() {
                    if let Ok(mut state) = self.state.lock() {
                        state.set_export_parallel(parallel.clamp(1, 64));
                    }
                }
            }
            InputSlot::StrokeHex => {
                if let Some(color) = parse_hex_color(&value) {
                    self.schematic_stroke_color = color;
                    self.schematic_stroke_hex = color_to_hex(color);
                    self.color_sync[ColorSlot::Stroke.index()] = true;
                }
            }
            InputSlot::FillHex => {
                if let Some(color) = parse_hex_color(&value) {
                    self.schematic_fill_color = Some(color);
                    self.schematic_fill_hex = color_to_hex(color);
                    self.color_sync[ColorSlot::Fill.index()] = true;
                } else if value.trim().is_empty() {
                    // An emptied box is the "no colour" choice written out.
                    self.schematic_fill_color = None;
                    self.schematic_fill_hex = String::new();
                    self.color_sync[ColorSlot::Fill.index()] = true;
                }
            }
            InputSlot::FontSearch => {
                cx.notify();
                return;
            }
            InputSlot::LibrarySearch => {
                cx.notify();
                return;
            }
            InputSlot::ModelPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.set_model_download_path(value);
                }
            }
            InputSlot::BomExcelPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.bom_excel_path = crate::monitor::normalize_path_string(value.trim());
                }
            }
            InputSlot::BomOutputPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.bom_output_path = crate::monitor::normalize_path_string(value.trim());
                }
            }
            InputSlot::WavePcbPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.wave_pcb_path = crate::monitor::normalize_path_string(value.trim());
                }
            }
            InputSlot::WaveOutputPath => {
                if let Ok(mut state) = self.state.lock() {
                    state.wave_output_path = crate::monitor::normalize_path_string(value.trim());
                }
            }
            InputSlot::WaveCheckboxes => {
                if let Ok(mut state) = self.state.lock() {
                    state.wave_bom.checkboxes = value;
                }
            }
            // The Altium editor boxes are working copies, not settings: typing
            // repaints, nothing is saved until the editor's Save button.
            InputSlot::AltiumDesignator => {
                self.altium_edit_designator = value;
                cx.notify();
                return;
            }
            InputSlot::AltiumComment => {
                self.altium_edit_comment = value;
                cx.notify();
                return;
            }
            InputSlot::AltiumDescription => {
                self.altium_edit_description = value;
                cx.notify();
                return;
            }
        }
        self.mark_config_dirty();
        cx.notify();
    }

    /// The repaint work the egui `update` did on a timer: follow the system
    /// theme, collect file-dialog answers, flush config writes, expire notices.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.poll_file_dialog(cx) {
            cx.notify();
        }
        self.process_config_save();
        self.sync_system_theme(cx);
        self.check_for_updates_when_due();
        if let Some(show_until) = self.toast_state.show_until {
            if Instant::now() > show_until {
                self.toast_state.message = None;
                self.toast_state.show_until = None;
            }
        }
    }

    /// Asks the selected source once the interval has passed. Nobody has to go
    /// looking for a release: the answer is announced in the status bar.
    fn check_for_updates_when_due(&mut self) {
        if Instant::now() < self.next_update_check {
            return;
        }
        if self.run_update_check(false) {
            self.next_update_check = Instant::now() + UPDATE_CHECK_INTERVAL;
        }
    }

    fn sync_system_theme(&mut self, cx: &mut Context<Self>) {
        if theme::is_comic() {
            // The comic skin keeps its warm paper palette in both system
            // appearances, so there is nothing to switch.
            return;
        }
        if self.last_theme_check.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_theme_check = Instant::now();
        let dark_mode = theme::detect_dark_mode();
        if dark_mode != theme::is_dark_mode() {
            theme::set_dark_mode(dark_mode);
            KitTheme::change(
                if dark_mode {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                None,
                cx,
            );
            KitTheme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        }
    }

    /// Asks the selected update source for the latest release on a worker
    /// thread and parks the answer where the Updates panel reads it. This is
    /// the button on the More page, so a failure is worth reporting.
    pub fn start_update_check(&self) {
        let _ = self.run_update_check(true);
    }

    /// The check itself. A background one keeps quiet when it cannot reach
    /// the source: an error the user never asked for, on a page they never
    /// opened, is worse than no answer at all. Returns whether a request was
    /// actually started.
    fn run_update_check(&self, report_errors: bool) -> bool {
        let source = self.update_source;
        if let Ok(mut state) = self.update_state.lock() {
            if state.checking {
                return false;
            }
            // The last answer stays on screen while the new one is on its way,
            // so a reminder does not blink out every time the check re-runs.
            state.checking = true;
            state.error = None;
            state.source = source;
        } else {
            return false;
        }

        let state = Arc::clone(&self.update_state);
        std::thread::spawn(move || {
            let result = (|| -> Result<GitHubRelease, String> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())?;
                runtime.block_on(async { fetch_latest_release(source).await })
            })();

            if let Ok(mut state) = state.lock() {
                state.checking = false;
                // The user picked another source while this request was in
                // flight. Drop the stale answer; the next tick asks the new
                // source because `next_update_check` was made due.
                if state.source != source {
                    return;
                }
                state.checked = true;
                match result {
                    Ok(release) => {
                        let assets: Vec<(String, String)> = release
                            .assets
                            .iter()
                            .map(|asset| (asset.name.clone(), asset.browser_download_url.clone()))
                            .collect();
                        state.asset_url = crate::update::release_asset_url_for_source(
                            source,
                            &release.tag_name,
                            std::env::consts::OS,
                            std::env::consts::ARCH,
                            &assets,
                        );
                        state.latest_version =
                            Some(release.tag_name.trim_start_matches('v').to_string());
                        state.release_url = Some(release.html_url);
                    }
                    Err(error) => {
                        if report_errors {
                            state.error = Some(format!("Update check failed: {error}"));
                        }
                    }
                }
            }
        });
        true
    }

    /// Switches between the original GitHub URLs and the mirror. Any answer
    /// shown for the previous source is dropped and a fresh check is queued
    /// immediately, so the buttons always reflect the source now selected.
    pub fn set_update_source(&mut self, source: UpdateSource, cx: &mut Context<Self>) {
        if self.update_source == source {
            return;
        }
        self.update_source = source;
        self.mark_config_dirty();
        let mut should_recheck = true;
        if let Ok(mut state) = self.update_state.lock() {
            state.source = source;
            if state.updating {
                // Never disturb a download already in flight; the new source
                // takes effect on the next check.
                should_recheck = false;
            } else {
                state.latest_version = None;
                state.release_url = None;
                state.asset_url = None;
                state.install_error = None;
                state.error = None;
                state.checked = false;
            }
        }
        if should_recheck {
            self.next_update_check = Instant::now();
            // Start the check for the new source right away and report a
            // failure, since the user just asked for this source explicitly.
            if self.run_update_check(true) {
                self.next_update_check = Instant::now() + UPDATE_CHECK_INTERVAL;
            }
        }
        cx.notify();
    }

    /// The newer release to tell the user about, with the page that offers it.
    /// `None` while the check is in flight, when the build is current, and when
    /// the check could not reach the update source.
    pub fn available_update(&self) -> Option<(String, String)> {
        let state = self.update_state.lock().ok()?;
        let latest = state.latest_version.clone()?;
        if !version_is_newer(&latest, env!("CARGO_PKG_VERSION")) {
            return None;
        }
        let url = state
            .release_url
            .clone()
            .unwrap_or_else(|| crate::update::GITHUB_RELEASES_WEB_URL.to_string());
        Some((latest, url))
    }

    /// Starts downloading and installing the waiting update right now.
    pub fn start_update_install(&self) {
        spawn_update_install(Arc::clone(&self.update_state));
    }

    pub fn start_file_dialog(&mut self, kind: FileDialogKind, cx: &mut Context<Self>) {
        if self.file_dialog_running {
            return;
        }
        self.file_dialog_running = true;
        self.file_dialog_start_time = Some(Instant::now());
        // Open where the box points: browsing used to start in whatever folder the system
        // remembered, which is not the folder the user typed above it. The text the user
        // sees wins over the copy kept in the state, so a half-finished edit still counts.
        let typed = self
            .dialog_slot(kind)
            .map(|slot| self.input_value(slot, cx));
        let current = match typed {
            Some(typed) if !typed.trim().is_empty() => typed,
            _ => self.path_for_dialog(kind),
        };
        let (directory, name) = start_at(&current, kind.wants_folder());
        let sender = self.file_dialog_tx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(directory) = directory {
                dialog = dialog.set_directory(directory);
            }
            let path = match kind {
                FileDialogKind::SaveCsv => {
                    if let Some(name) = name {
                        dialog = dialog.set_file_name(name);
                    }
                    dialog.add_filter("CSV", &["csv"]).save_file()
                }
                FileDialogKind::PickFolder
                | FileDialogKind::PickCadenceFolder(_)
                | FileDialogKind::PickCadenceRoot
                | FileDialogKind::PickModelFolder
                | FileDialogKind::PickBomOutputFolder
                | FileDialogKind::PickWaveOutputFolder => dialog.pick_folder(),
                FileDialogKind::PickOlb => {
                    if let Some(name) = name {
                        dialog = dialog.set_file_name(name);
                    }
                    dialog
                        .add_filter("OrCAD Capture library", &["olb", "OLB"])
                        .pick_file()
                }
                FileDialogKind::PickSchLibFile => dialog
                    .add_filter("Altium integrated library", &["IntLib"])
                    .add_filter("KiCad symbol library", &["kicad_sym"])
                    .add_filter("Altium schematic library", &["SchLib"])
                    .add_filter("OrCAD Capture library", &["olb"])
                    .pick_file(),
                FileDialogKind::PickFootprintLibFile => dialog
                    .add_filter("Altium footprint library", &["PcbLib"])
                    .add_filter("KiCad footprint", &["kicad_mod"])
                    .pick_file(),
                FileDialogKind::PickAdLibraryFile => {
                    if let Some(name) = name {
                        dialog = dialog.set_file_name(name);
                    }
                    dialog
                        .add_filter("Altium schematic library", &["SchLib"])
                        .pick_file()
                }
                FileDialogKind::PickBomExcel => {
                    if let Some(name) = name {
                        dialog = dialog.set_file_name(name);
                    }
                    dialog
                        .add_filter("BOM Excel workbook", &["xlsx", "xls", "xlsm"])
                        .pick_file()
                }
                FileDialogKind::PickPcbFile => {
                    if let Some(name) = name {
                        dialog = dialog.set_file_name(name);
                    }
                    dialog
                        .add_filter("Altium PCB document", &["PcbDoc", "pcbdoc"])
                        .pick_file()
                }
            };
            let _ = sender.send(FileDialogResult { kind, path });
        });
    }

    /// The text box a dialog of this kind edits.
    fn dialog_slot(&self, kind: FileDialogKind) -> Option<InputSlot> {
        match kind {
            FileDialogKind::SaveCsv => Some(InputSlot::MatchedPath),
            FileDialogKind::PickFolder => Some(InputSlot::ExportPath),
            FileDialogKind::PickCadenceFolder(field) => Some(field.input_slot()),
            FileDialogKind::PickOlb => Some(InputSlot::CadenceOlb),
            FileDialogKind::PickCadenceRoot => Some(InputSlot::CadenceRoot),
            FileDialogKind::PickModelFolder => Some(InputSlot::ModelPath),
            FileDialogKind::PickBomExcel => Some(InputSlot::BomExcelPath),
            FileDialogKind::PickBomOutputFolder => Some(InputSlot::BomOutputPath),
            FileDialogKind::PickPcbFile => Some(InputSlot::WavePcbPath),
            FileDialogKind::PickWaveOutputFolder => Some(InputSlot::WaveOutputPath),
            FileDialogKind::PickSchLibFile
            | FileDialogKind::PickFootprintLibFile
            | FileDialogKind::PickAdLibraryFile => None,
        }
    }

    /// The path a dialog of this kind should start from when its box is empty.
    fn path_for_dialog(&self, kind: FileDialogKind) -> String {
        let Ok(state) = self.state.lock() else {
            return String::new();
        };
        match kind {
            FileDialogKind::SaveCsv => state.matched_save_path.clone(),
            FileDialogKind::PickFolder => state.export_output_path.clone(),
            FileDialogKind::PickCadenceFolder(field) => field.value(&state),
            FileDialogKind::PickOlb => PathField::Symbols.value(&state),
            FileDialogKind::PickCadenceRoot => state.export_cadence_root.clone(),
            FileDialogKind::PickModelFolder => state.model_download_path.clone(),
            FileDialogKind::PickBomExcel => state.bom_excel_path.clone(),
            FileDialogKind::PickBomOutputFolder => state.bom_output_path.clone(),
            FileDialogKind::PickPcbFile => state.wave_pcb_path.clone(),
            FileDialogKind::PickWaveOutputFolder => state.wave_output_path.clone(),
            // The library dialogs open where the picked libraries sit. Give
            // start_at the file path itself: it takes the parent folder and
            // fills the name in.
            FileDialogKind::PickSchLibFile => self.library_sch_path.clone(),
            FileDialogKind::PickAdLibraryFile => self.ad_convert_path.clone(),
            FileDialogKind::PickFootprintLibFile => {
                if self.library_fp_path.trim().is_empty() {
                    self.library_sch_path.clone()
                } else {
                    self.library_fp_path.clone()
                }
            }
        }
    }

    /// Applies any answer the file dialog has produced.
    ///
    /// Returns whether one was applied, so the caller can repaint: the text
    /// boxes are built once and keep their own text, so without a repaint the
    /// folder that was just picked would not appear until the next launch.
    fn poll_file_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(start_time) = self.file_dialog_start_time {
            if start_time.elapsed() > Duration::from_secs(30) {
                self.file_dialog_running = false;
                self.file_dialog_start_time = None;
                self.show_toast_error(locale::t("File dialog timeout", "文件对话框超时"));
            }
        }

        let mut applied = false;
        while let Ok(result) = self.file_dialog_rx.try_recv() {
            self.file_dialog_running = false;
            self.file_dialog_start_time = None;
            if let Some(path) = result.path {
                let path = path.to_string_lossy().into_owned();
                self.apply_chosen_path(result.kind, &path, cx);
                applied = true;
            }
        }
        applied
    }

    /// Applies one chosen path — from a file dialog or a drag-and-drop — to the
    /// state field its dialog kind edits.
    pub(crate) fn apply_chosen_path(
        &mut self,
        kind: FileDialogKind,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let path = crate::monitor::normalize_path_string(path);
        let mut refreshed = Vec::new();
        let mut bind_error = None;
        let mut open_library: Option<(bool, String)> = None;
        let mut reload_bom = false;
        let picked_pcb = matches!(kind, FileDialogKind::PickPcbFile).then(|| path.clone());
        let mut picked_ad_library: Option<String> = None;
        if let Ok(mut state) = self.state.lock() {
            match kind {
                FileDialogKind::SaveCsv => {
                    state.set_matched_save_path(path);
                    refreshed.push(InputSlot::MatchedPath);
                }
                FileDialogKind::PickFolder => {
                    state.set_export_output_path(path);
                    refreshed.push(InputSlot::ExportPath);
                }
                FileDialogKind::PickCadenceFolder(field) => {
                    let value = field.value_for_folder(&path);
                    field.store(&mut state, &value);
                    refreshed.push(field.input_slot());
                }
                FileDialogKind::PickOlb => {
                    PathField::Symbols.store(&mut state, &path);
                    refreshed.push(InputSlot::CadenceOlb);
                }
                FileDialogKind::PickCadenceRoot => {
                    match crate::cadence::tools::bind(std::path::Path::new(&path)) {
                        Ok(binding) => {
                            let root = crate::monitor::normalize_path_string(
                                &binding.root.to_string_lossy(),
                            );
                            let product = binding.product.unwrap_or_default();
                            state.export_cadence_root = root;
                            state.export_allegro_product = product;
                            refreshed.push(InputSlot::CadenceRoot);
                            refreshed.push(InputSlot::AllegroProduct);
                            bind_error = Some(None);
                        }
                        Err(error) => bind_error = Some(Some(error.to_string())),
                    }
                }
                FileDialogKind::PickModelFolder => {
                    state.set_model_download_path(path);
                    refreshed.push(InputSlot::ModelPath);
                }
                FileDialogKind::PickSchLibFile => {
                    // The viewer loads the picked schematic library; the read
                    // runs after the lock below.
                    open_library = Some((true, path.clone()));
                }
                FileDialogKind::PickFootprintLibFile => {
                    open_library = Some((false, path.clone()));
                }
                FileDialogKind::PickAdLibraryFile => {
                    // Detected after the state lock is released.
                    picked_ad_library = Some(path.clone());
                }
                FileDialogKind::PickBomExcel => {
                    state.bom_excel_path = path.clone();
                    if let Some(parent) = std::path::Path::new(&path).parent()
                        && !parent.as_os_str().is_empty()
                    {
                        state.bom_output_path =
                            crate::monitor::normalize_path_string(&parent.to_string_lossy());
                        refreshed.push(InputSlot::BomOutputPath);
                    }
                    refreshed.push(InputSlot::BomExcelPath);
                    reload_bom = true;
                }
                FileDialogKind::PickBomOutputFolder => {
                    state.bom_output_path = path.clone();
                    refreshed.push(InputSlot::BomOutputPath);
                }
                FileDialogKind::PickPcbFile => {
                    state.wave_pcb_path = path.clone();
                    if let Some(parent) = std::path::Path::new(&path).parent()
                        && !parent.as_os_str().is_empty()
                    {
                        state.wave_output_path =
                            crate::monitor::normalize_path_string(&parent.to_string_lossy());
                        refreshed.push(InputSlot::WaveOutputPath);
                    }
                    refreshed.push(InputSlot::WavePcbPath);
                }
                FileDialogKind::PickWaveOutputFolder => {
                    state.wave_output_path = path.clone();
                    refreshed.push(InputSlot::WaveOutputPath);
                }
            }
        }
        // Drop the cached box so the next frame seeds it from the value that
        // was just set, instead of showing the previous folder.
        for slot in refreshed {
            self.inputs.remove(&slot);
        }
        if let Some(picked_pcb) = picked_pcb {
            self.wave_pcb_loaded_path = picked_pcb;
        }
        if let Some(picked_ad_library) = picked_ad_library {
            self.pick_ad_convert_file(std::path::Path::new(&picked_ad_library));
        }
        if let Some(error) = bind_error {
            self.cadence_bind_error = error;
        }
        if let Some((is_schematic, library_path)) = open_library {
            if is_schematic {
                self.pick_schlib_file(std::path::Path::new(&library_path));
            } else {
                self.pick_footprint_file(std::path::Path::new(&library_path));
            }
        }
        if reload_bom {
            self.reload_bom_rows(cx);
        }
        self.mark_config_dirty();
    }

    /// Applies the first path of a drag-and-drop payload the same way a file
    /// dialog result is applied, so every file/folder box accepts drops.
    pub(crate) fn drop_chosen_path(
        &mut self,
        kind: FileDialogKind,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = paths.paths().first() else {
            return;
        };
        let mut path = path.to_path_buf();
        // Folder boxes also accept a file: use the folder that contains it.
        if kind.wants_folder()
            && path.is_file()
            && let Some(parent) = path.parent()
        {
            path = parent.to_path_buf();
        }
        let path = path.to_string_lossy().into_owned();
        self.apply_chosen_path(kind, &path, cx);
        cx.notify();
    }

    pub fn show_toast_success(&mut self, message: impl Into<String>) {
        self.toast_state.message = Some(ToastMessage::Success(message.into()));
        self.toast_state.show_until = Some(Instant::now() + Duration::from_secs(3));
    }

    pub fn show_toast_error(&mut self, message: impl Into<String>) {
        self.toast_state.message = Some(ToastMessage::Error(message.into()));
        self.toast_state.show_until = Some(Instant::now() + Duration::from_secs(4));
    }

    pub fn show_toast_info(&mut self, message: impl Into<String>) {
        self.toast_state.message = Some(ToastMessage::Info(message.into()));
        self.toast_state.show_until = Some(Instant::now() + Duration::from_secs(2));
    }

    /// Opens the folder the path box currently holds in the desktop's file
    /// manager. `file_field` is true for boxes that hold a file (a BOM CSV, a
    /// library file): the folder containing that file opens instead. A missing
    /// or empty path is reported in the status bar.
    pub(crate) fn open_path_box(&mut self, value: &str, file_field: bool, cx: &mut Context<Self>) {
        if let Err(error) = crate::ui::files::open_path_box_directory(value, file_field) {
            let message = if error.is_empty() {
                locale::t("Enter a path first", "请先在路径框中输入路径").to_string()
            } else {
                match locale::lang() {
                    Lang::En => format!("Folder not found: {error}"),
                    Lang::Zh => format!("目录不存在：{error}"),
                }
            };
            self.show_toast_error(message);
            cx.notify();
        }
    }

    /// Keeps the brief part-info cache in step with the collected part
    /// numbers, and starts the one metadata worker when there is something
    /// new to fetch. Called while a page that shows the matched parts is drawn.
    pub(crate) fn ensure_part_metadata(&mut self) {
        let ids = match self.state.lock() {
            Ok(state) => state.get_unique_ids(),
            Err(_) => return,
        };
        let start = match self.part_metadata.lock() {
            Ok(mut metadata) => {
                metadata.sync(&ids);
                metadata.enqueue_pending(&ids)
            }
            Err(_) => return,
        };
        if start {
            crate::part_metadata::spawn_metadata_worker(Arc::clone(&self.part_metadata));
        }
    }

    pub fn mark_config_dirty(&mut self) {
        self.config_dirty = true;
        self.config_save_time = Some(Instant::now() + Duration::from_millis(500));
    }

    fn process_config_save(&mut self) {
        if !self.config_dirty {
            return;
        }
        if let Some(save_time) = self.config_save_time {
            if Instant::now() >= save_time {
                self.save_config();
                self.config_dirty = false;
                self.config_save_time = None;
            }
        }
    }

    pub fn save_config(&self) {
        if let Ok(state) = self.state.lock() {
            snapshot_config(
                &state,
                locale::lang(),
                self.theme_preset.clone(),
                self.update_source,
                self.schematic_stroke_color,
                self.schematic_fill_color,
                self.font_latin_choice.clone(),
                self.font_han_choice.clone(),
            )
            .save();
        }
    }

    /// Re-labels every text box whose hint text depends on the language. The
    /// placeholders are baked in when a box is created, so switching language
    /// has to push new ones, or a box keeps the language it was born in.
    pub fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_input.update(cx, |state, cx| {
            state.set_placeholder(
                locale::t(
                    "Paste IDs like C2040, C42 — Enter imports",
                    "粘贴编号（如 C2040, C42），回车导入",
                ),
                window,
                cx,
            );
        });
        for (slot, en, zh) in [
            (InputSlot::MatchedPath, "BOM CSV file", "BOM CSV 文件"),
            (InputSlot::ExportPath, "Export directory", "导出目录"),
            (InputSlot::LibraryName, "Library name", "库名称"),
            (InputSlot::Parallel, "Parallel jobs", "并行任务数"),
            (InputSlot::FontSearch, "Search fonts", "搜索字体"),
            (
                InputSlot::LibrarySearch,
                "Search names (fuzzy)",
                "按名称搜索（支持模糊）",
            ),
            (
                InputSlot::AllegroProduct,
                "Found when binding",
                "绑定时自动识别",
            ),
            (
                InputSlot::CadenceRoot,
                "Use Browse to bind, e.g. D:\\Cadence\\SPB_26.1",
                "点击浏览绑定，例如 D:\\Cadence\\SPB_26.1",
            ),
            (
                InputSlot::CadenceOlb,
                "Folder or .olb, e.g. D:\\Libs\\symbols",
                "文件夹或 .olb，例如 D:\\Libs\\symbols",
            ),
            (
                InputSlot::CadenceFootprints,
                "e.g. D:\\Libs\\footprints",
                "例如 D:\\Libs\\footprints",
            ),
            (
                InputSlot::CadencePadstacks,
                "e.g. D:\\Libs\\padstacks",
                "例如 D:\\Libs\\padstacks",
            ),
            (
                InputSlot::CadenceModels,
                "e.g. D:\\Libs\\3D_Models",
                "例如 D:\\Libs\\3D_Models",
            ),
            (InputSlot::AltiumDesignator, "e.g. R?", "例如 R?"),
            (InputSlot::AltiumComment, "Comment", "注释"),
            (InputSlot::AltiumDescription, "Description", "描述"),
            (
                InputSlot::ModelPath,
                "Model download folder",
                "模型下载目录",
            ),
            (
                InputSlot::BomExcelPath,
                "BOM Excel workbook (.xlsx)",
                "BOM Excel 表格（.xlsx）",
            ),
            (
                InputSlot::BomOutputPath,
                "BOM export directory",
                "BOM 导出目录",
            ),
            (
                InputSlot::WavePcbPath,
                "Altium PCB document (.PcbDoc)",
                "Altium PCB 文件（.PcbDoc）",
            ),
            (
                InputSlot::WaveOutputPath,
                "Soldering-map export directory",
                "焊接图导出目录",
            ),
            (
                InputSlot::WaveCheckboxes,
                "e.g. Sourced,Placed",
                "例如 Sourced,Placed",
            ),
        ] {
            if let Some(entity) = self.inputs.get(&slot).cloned() {
                entity.update(cx, |state, cx| {
                    state.set_placeholder(locale::t(en, zh), window, cx);
                });
            }
        }
    }

    /// Applies the Roman-script face the Font page picked and remembers it.
    pub fn set_latin_font(&mut self, family: String, cx: &mut Context<Self>) {
        self.font_latin = family.clone().into();
        self.font_latin_choice = Some(family.clone());
        self.latin_choices = fonts::choices(
            &self.font_names,
            fonts::FontSlot::Latin,
            self.font_latin_choice.as_deref(),
        );
        // Keep the kit's own widgets (text boxes, tooltips) on the same face.
        cx.global_mut::<KitTheme>().font_family = family.clone().into();
        fonts::remember_display(fonts::display_family(&self.font_names, &family));
        fonts::remember(fonts::ui_font(family.into(), self.han_fallbacks.clone()));
        self.mark_config_dirty();
    }

    /// Applies the Han face and rebuilds the fallback chain behind it.
    pub fn set_han_font(&mut self, family: String) {
        self.han_fallbacks = FontFallbacks::from_fonts(fonts::han_chain(Some(&family)));
        self.font_han_choice = Some(family);
        self.han_choices = fonts::choices(
            &self.font_names,
            fonts::FontSlot::Han,
            self.font_han_choice.as_deref(),
        );
        fonts::remember(fonts::ui_font(
            self.font_latin.clone(),
            self.han_fallbacks.clone(),
        ));
        self.mark_config_dirty();
    }

    /// The comic title bar the window draws for itself: an accent-coloured
    /// strip with the arrow badge, the seex wordmark, a yellow tagline sticker
    /// and the three chunky window buttons on the right.
    fn title_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_macos = cfg!(target_os = "macos");
        let corner = if window.is_maximized() || window.is_fullscreen() {
            px(0.0)
        } else {
            px(theme::WINDOW_RADIUS - theme::WINDOW_BORDER)
        };
        let bar = div()
            .id("title-bar")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(48.0))
            .pl(px(if is_macos { 78.0 } else { 12.0 }))
            .pr(px(12.0))
            .gap(px(10.0))
            .rounded_tl(corner)
            .rounded_tr(corner)
            .bg(theme::primary())
            .border_b(px(theme::BORDER))
            .border_color(theme::border())
            .text_color(theme::white())
            .child(comic::title_backdrop())
            .on_double_click(|_, window, _| toggle_window_zoom(window))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _window, _cx| {
                this.title_drag = false;
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, _cx| {
                    this.title_drag = !window.default_prevented();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, _cx| {
                    this.title_drag = false;
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.title_drag = false;
                    return;
                }
                if this.title_drag {
                    this.title_drag = false;
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.0))
                            .rounded_full()
                            .bg(theme::white())
                            .border(px(2.5))
                            .border_color(theme::border())
                            .shadow(theme::shadow_sm())
                            .font(fonts::display_logo_font())
                            .text_size(px(20.0))
                            .text_color(theme::primary())
                            .child("↓"),
                    )
                    .child(
                        div()
                            .font(fonts::display_logo_font())
                            .text_size(px(26.0))
                            .text_color(theme::white())
                            .child("seex"),
                    ),
            )
            .child(
                div()
                    .id("title-drag-region")
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            );

        if is_macos {
            bar
        } else {
            bar.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(comic::window_control(
                        "comic-window-min",
                        comic::WindowControlIcon::Minimize,
                        cx.listener(|_, _: &ClickEvent, window, _| window.minimize_window()),
                    ))
                    .child(comic::window_control(
                        "comic-window-max",
                        if window.is_maximized() {
                            comic::WindowControlIcon::Restore
                        } else {
                            comic::WindowControlIcon::Maximize
                        },
                        cx.listener(|_, _: &ClickEvent, window, _| toggle_window_zoom(window)),
                    ))
                    .child(comic::window_control(
                        "comic-window-close",
                        comic::WindowControlIcon::Close,
                        cx.listener(|_, _: &ClickEvent, window, _| window.remove_window()),
                    )),
            )
        }
    }

    fn top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .h(px(66.0))
            .px(px(14.0))
            .py(px(6.0))
            .bg(theme::surface())
            .border_b(px(theme::BORDER))
            .border_color(theme::border())
            .child(
                div()
                    .id("top-navigation")
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_x_scroll()
                    .child(self.nav_item(Page::Monitor, locale::t("Collect", "收集"), cx))
                    .child(self.nav_item(
                        Page::Export,
                        locale::t("Standard export", "普通导出"),
                        cx,
                    ))
                    .child(self.nav_item(Page::BomExport, locale::t("BOM", "BOM 导出"), cx))
                    .child(self.nav_item(Page::WaveBom, locale::t("PCB map", "焊接图"), cx))
                    .child(self.nav_item(Page::Libraries, locale::t("Libraries", "库查看"), cx))
                    .child(self.nav_item(
                        Page::AdConvert,
                        locale::t("AD version", "AD 版本转换"),
                        cx,
                    ))
                    .child(self.nav_item(Page::Models, locale::t("3D models", "模型下载"), cx))
                    .child(self.nav_item(Page::Settings, locale::t("Settings", "设置"), cx)),
            )
            .child(components::hint(
                components::top_bar_button(
                    "pin-toggle",
                    112.0,
                    locale::t("Keep on top", "窗口置顶"),
                    self.pin_on_top,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.pin_on_top = !this.pin_on_top;
                        set_always_on_top(this.pin_on_top);
                        cx.notify();
                    }),
                ),
                locale::t(
                    "Keep the seex window above other windows",
                    "让 seex 窗口始终显示在其他窗口之上",
                ),
                HintArea::StatusBar,
                cx,
            ))
    }

    fn nav_item(&mut self, page: Page, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        components::top_bar_button(
            format!("nav-{page:?}"),
            104.0,
            label,
            self.page == page,
            cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.page = page;
                cx.notify();
            }),
        )
        .into_any_element()
    }

    fn central(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.page {
            Page::Monitor => self.monitor_page(window, cx),
            Page::Export => self.export_page(window, cx),
            Page::AdConvert => self.ad_convert_page(window, cx),
            Page::BomExport => self.bom_export_page(window, cx),
            Page::WaveBom => self.wave_bom_page(window, cx),
            Page::Libraries => self.libraries_page(window, cx),
            Page::Models => self.models_page(window, cx),
            Page::Settings => self.settings_page(window, cx),
        };

        // A flex column, not the block default: a page that fills the space it
        // is given does it with `flex_1`, and in a block container that does
        // nothing at all — the page then grows to its content and pushes its
        // bottom, and the status bar, past the window.
        div()
            .id("central-scroll")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .bg(theme::app_bg())
            .overflow_hidden()
            .child(comic::backdrop())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .px(px(24.0))
                    .py(px(18.0))
                    .child(page),
            )
    }

    fn status_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (monitoring, matched, history) = self
            .state
            .lock()
            .map(|state| (state.monitoring, state.matched.len(), state.history.len()))
            .unwrap_or((false, 0, 0));
        let (listen_label, listen_color) = if monitoring {
            (locale::t("● Listening", "● 监听中"), theme::success())
        } else {
            (locale::t("● Paused", "● 已暂停"), theme::danger())
        };
        const PADDING: f32 = 14.0;
        const GAP: f32 = 14.0;
        const COPYRIGHT: &str = "Copyright (c) kurveno. All rights reserved.";

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(GAP))
            .w_full()
            .h(px(52.0))
            .px(px(PADDING))
            .py(px(5.0))
            .rounded_bl(px(if window.is_maximized() || window.is_fullscreen() {
                0.0
            } else {
                theme::WINDOW_RADIUS - theme::WINDOW_BORDER
            }))
            .rounded_br(px(if window.is_maximized() || window.is_fullscreen() {
                0.0
            } else {
                theme::WINDOW_RADIUS - theme::WINDOW_BORDER
            }))
            .bg(theme::surface())
            .border_t(px(theme::BORDER))
            .border_color(theme::border())
            .text_size(px(theme::scaled_font(24.0)))
            .text_color(theme::text_color())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(8.0))
                    // The listen state is a toggle anywhere it is shown.
                    .child(
                        div()
                            .id("status-listen")
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .py(px(2.0))
                            .rounded(px(12.0))
                            .bg(theme::chip_bg(listen_color))
                            .border(px(theme::BORDER_SM))
                            .border_color(theme::border())
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::widget_hover_bg()))
                            .font(fonts::display_font())
                            .text_color(theme::text_color())
                            .child(listen_label)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Ok(mut state) = this.state.lock() {
                                    let enabled = !state.monitoring;
                                    state.set_monitoring(enabled);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("status-matched")
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .py(px(2.0))
                            .rounded(px(12.0))
                            .bg(theme::chip_bg(theme::primary()))
                            .border(px(theme::BORDER_SM))
                            .border_color(theme::border())
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::widget_hover_bg()))
                            .child(match locale::lang() {
                                Lang::En => format!("Matched {matched}"),
                                Lang::Zh => format!("匹配 {matched}"),
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.page = Page::Monitor;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("status-history")
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .py(px(2.0))
                            .rounded(px(12.0))
                            .bg(theme::row_bg())
                            .border(px(theme::BORDER_SM))
                            .border_color(theme::border())
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::widget_hover_bg()))
                            .child(match locale::lang() {
                                Lang::En => format!("History {history}"),
                                Lang::Zh => format!("历史 {history}"),
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.page = Page::Monitor;
                                this.show_history = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(self.status_message()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::muted())
                    .child(COPYRIGHT),
            )
    }

    /// Whatever the status bar is saying right now: a running notice if there is
    /// one, otherwise the hint for the control under the pointer, otherwise the
    /// waiting update. The first two use the same filled box; the update is the
    /// same box again, but it takes a click.
    fn status_message(&self) -> AnyElement {
        let (text, accent) = match self.toast_state.message {
            Some(ToastMessage::Success(ref message)) => (message.clone(), theme::success()),
            Some(ToastMessage::Error(ref message)) => (message.clone(), theme::danger()),
            Some(ToastMessage::Info(ref message)) => (message.clone(), theme::primary()),
            None => match self.hover_hint {
                Some((HintArea::StatusBar, ref hint)) => (hint.to_string(), theme::primary()),
                _ => {
                    let Some((version, url)) = self.available_update() else {
                        return div().into_any_element();
                    };
                    // With a downloadable asset the click installs the update in
                    // place; a platform the release has no build for falls back to
                    // the release page, as before.
                    let installable = self
                        .update_state
                        .lock()
                        .map(|state| state.asset_url.is_some())
                        .unwrap_or(false);
                    if installable {
                        let state = Arc::clone(&self.update_state);
                        return components::status_button(
                            "update-available",
                            format!(
                                "{} v{version} — {}",
                                locale::t("Update to", "更新到"),
                                locale::t("install", "安装")
                            ),
                            theme::primary(),
                            move |_event: &ClickEvent, _window, _cx| {
                                spawn_update_install(Arc::clone(&state));
                            },
                        )
                        .into_any_element();
                    }
                    return components::status_button(
                        "update-available",
                        format!(
                            "{} v{version} — {}",
                            locale::t("Update to", "更新到"),
                            locale::t("download", "下载")
                        ),
                        theme::primary(),
                        move |_event: &ClickEvent, _window, cx| cx.open_url(&url),
                    )
                    .into_any_element();
                }
            },
        };
        components::status_box(text, accent).into_any_element()
    }
}

impl Render for SeexUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The window is a comic panel floating over the desktop: a 4px ink
        // outline ring around a rounded content card. There is no offset drop
        // shadow on the window itself: a hard shadow behind a rounded frame
        // pokes out as a second corner curve on the bottom and right, so the
        // four corners would not match; without it every corner is the same
        // clean arc. Maximised, the frame goes square and fills the screen.
        let maximised = window.is_maximized() || window.is_fullscreen();
        let viewport = window.viewport_size();
        let region_key = (
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            window.scale_factor(),
            maximised,
        );
        if self.window_region != Some(region_key) {
            self.window_region = Some(region_key);
            let region_radius = if maximised { 0.0 } else { theme::WINDOW_RADIUS };
            crate::ui::windowing::apply_rounded_region(window, cx, region_radius);
        }
        let radius = if maximised { 0.0 } else { theme::WINDOW_RADIUS };
        let border = if maximised { 0.0 } else { theme::WINDOW_BORDER };
        // The ink outline is the outer background showing through as a 4px
        // padding ring around the rounded content card. Drawing it this way
        // guarantees the border stays the same width all the way around the
        // corners, with the title bar and status bar rounded to the card's
        // radius so their curves line up with the ring.
        let frame = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::border())
            .rounded(px(radius))
            .p(px(border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .font(fonts::ui_font(
                        self.font_latin.clone(),
                        self.han_fallbacks.clone(),
                    ))
                    .font_weight(FontWeight::NORMAL)
                    .bg(theme::card())
                    .rounded(px((radius - border).max(0.0)))
                    .child(self.title_bar(window, cx))
                    .child(self.top_bar(cx))
                    .child(self.central(window, cx))
                    .child(self.status_bar(window, cx)),
            );

        let root = div()
            .size_full()
            .bg(transparent_black())
            .relative()
            .child(frame);
        root
    }
}

pub fn apply_config_to_state(config: &AppConfig, state: &mut MonitorState) {
    state.set_export_target(config.export.target.clone());
    state.export_altium_path =
        crate::monitor::normalize_path_string(&config.export.output_path_for("altium"));
    state.export_kicad_path =
        crate::monitor::normalize_path_string(&config.export.output_path_for("kicad"));
    state.export_cadence_path =
        crate::monitor::normalize_path_string(&config.export.output_path_for("cadence"));
    let active = state.export_output_path_for(&config.export.target);
    state.set_export_output_path(active);
    state.set_export_mode(config.export.mode.clone());
    state.set_export_kicad_mode(config.export.kicad_mode.clone());
    state.set_export_cadence_mode(config.export.cadence_mode.clone());
    state.set_export_merge(config.export.merge);
    state.set_export_append(config.export.append);
    state.set_export_library_name(config.export.library_name.clone());
    state.set_export_parallel(config.export.parallel);
    state.set_export_continue_on_error(config.export.continue_on_error);
    state.set_export_lcsc_english(config.export.lcsc_english);
    state.set_export_force(config.export.force);
    state.export_cadence_root = config.export.cadence_root.trim().to_string();
    state.export_allegro_product = config.export.allegro_product.trim().to_string();
    // A folder bound before the product was recorded: record it now, once.
    if !state.export_cadence_root.is_empty() && state.export_allegro_product.is_empty() {
        state.export_allegro_product = crate::cadence::tools::detect_product().unwrap_or_default();
    }
    state.export_cadence_olb = config.export.cadence_olb.trim().to_string();
    state.export_cadence_footprint_dir = config.export.cadence_footprint_dir.trim().to_string();
    state.export_cadence_padstack_dir = config.export.cadence_padstack_dir.trim().to_string();
    state.export_cadence_model_dir = config.export.cadence_model_dir.trim().to_string();
    state.export_cadence_keep_model_logo = config.export.cadence_keep_model_logo;
    state.export_cadence_new_library = config.export.cadence_new_library;
    state.set_export_remove_model_logo(config.export.remove_model_logo);
    state.custom_sch_params = config.export.custom_sch_params.clone();
    state.export_ad_version =
        crate::altium::version::AdLibVersion::from_id(&config.export.ad_library_version)
            .id()
            .to_string();
    state.bom_ad_version =
        crate::altium::version::AdLibVersion::from_id(&config.export.bom_ad_library_version)
            .id()
            .to_string();
    state.bom_target = if config.export.bom_target.eq_ignore_ascii_case("kicad") {
        "kicad".to_string()
    } else {
        "altium".to_string()
    };
    state.bom_excel_path = crate::monitor::normalize_path_string(&config.export.bom_excel_path);
    state.bom_output_path = crate::monitor::normalize_path_string(&config.export.bom_output_path);
    state.wave_pcb_path = crate::monitor::normalize_path_string(&config.export.wave_pcb_path);
    state.wave_output_path = crate::monitor::normalize_path_string(&config.export.wave_output_path);
    state.wave_bom = config.export.wave_bom.normalized();
    state.set_matched_save_path(config.monitor.matched_save_path.clone());
    state.set_bom_language(config.monitor.bom_language.clone());
    // A config written before the Models page existed has no download folder:
    // keep the default one `MonitorState::new` filled in for it.
    if !config.monitor.model_download_path.trim().is_empty() {
        state.set_model_download_path(config.monitor.model_download_path.clone());
    }
}

pub fn snapshot_config(
    state: &MonitorState,
    language: Lang,
    theme: String,
    update_source: UpdateSource,
    schematic_stroke_color: [u8; 3],
    schematic_fill_color: Option<[u8; 3]>,
    latin_font: Option<String>,
    han_font: Option<String>,
) -> AppConfig {
    AppConfig {
        export: ExportConfig {
            target: state.export_target.clone(),
            output_path: state.export_output_path.clone(),
            altium_output_path: state.export_altium_path.clone(),
            kicad_output_path: state.export_kicad_path.clone(),
            cadence_output_path: state.export_cadence_path.clone(),
            mode: state.export_mode.clone(),
            kicad_mode: state.export_kicad_mode.clone(),
            cadence_mode: state.export_cadence_mode.clone(),
            merge: state.export_merge,
            append: state.export_append,
            library_name: state.export_library_name.clone(),
            parallel: state.export_parallel,
            continue_on_error: state.export_continue_on_error,
            lcsc_english: state.export_lcsc_english,
            force: state.export_force,
            schematic_stroke_color,
            schematic_fill_color,
            cadence_root: state.export_cadence_root.clone(),
            allegro_product: state.export_allegro_product.clone(),
            cadence_olb: state.export_cadence_olb.clone(),
            cadence_footprint_dir: state.export_cadence_footprint_dir.clone(),
            cadence_padstack_dir: state.export_cadence_padstack_dir.clone(),
            cadence_model_dir: state.export_cadence_model_dir.clone(),
            cadence_keep_model_logo: state.export_cadence_keep_model_logo,
            cadence_new_library: state.export_cadence_new_library,
            remove_model_logo: state.export_remove_model_logo,
            custom_sch_params: state.custom_sch_params.clone(),
            bom_target: state.bom_target.clone(),
            bom_excel_path: state.bom_excel_path.clone(),
            bom_output_path: state.bom_output_path.clone(),
            wave_pcb_path: state.wave_pcb_path.clone(),
            wave_output_path: state.wave_output_path.clone(),
            wave_bom: state.wave_bom.normalized(),
            ad_library_version: crate::altium::version::AdLibVersion::from_id(
                &state.export_ad_version,
            )
            .id()
            .to_string(),
            bom_ad_library_version: crate::altium::version::AdLibVersion::from_id(
                &state.bom_ad_version,
            )
            .id()
            .to_string(),
        },
        monitor: MonitorConfig {
            matched_save_path: state.matched_save_path.clone(),
            bom_language: state.bom_language.clone(),
            model_download_path: state.model_download_path.clone(),
        },
        ui_language: match language {
            Lang::En => "english".to_string(),
            Lang::Zh => "chinese".to_string(),
        },
        theme,
        update_source: update_source.as_config().to_string(),
        latin_font,
        han_font,
    }
}

/// Downloads and installs the update the background check found, on a worker
/// thread. Progress lands in `UpdateState` (the 250ms tick repaints it); on
/// success `crate::update::install_downloaded` starts the new executable and
/// ends this process, so the only path that returns here is a failure.
pub fn spawn_update_install(state: Arc<Mutex<UpdateState>>) {
    let (tag, asset_url) = {
        let Ok(mut state) = state.lock() else {
            return;
        };
        if state.updating {
            return;
        }
        let Some(version) = state.latest_version.clone() else {
            return;
        };
        if !version_is_newer(&version, env!("CARGO_PKG_VERSION")) {
            return;
        }
        let Some(url) = state.asset_url.clone() else {
            state.install_error = Some(
                "this release has no build for this platform; download it from the release page"
                    .to_string(),
            );
            return;
        };
        state.updating = true;
        state.downloaded = 0;
        state.total = None;
        state.install_error = None;
        (format!("v{version}"), url)
    };

    std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            let asset = crate::update::current_asset_name(&tag)
                .ok_or_else(|| "this release has no build for this platform".to_string())?;
            let progress_state = Arc::clone(&state);
            let downloaded =
                crate::update::download_asset(&asset_url, &asset, move |written, total| {
                    if let Ok(mut state) = progress_state.lock() {
                        state.downloaded = written;
                        state.total = total;
                    }
                })?;
            crate::update::install_downloaded(&downloaded, &tag)
        })();
        if let Err(error) = result {
            if let Ok(mut state) = state.lock() {
                state.updating = false;
                state.install_error = Some(error);
            }
        }
    });
}

pub fn build_keyword(match_quick: bool, match_full: bool) -> String {
    let mut parts = Vec::new();
    if match_full {
        parts.push(PATTERN_FULL);
    }
    if match_quick {
        parts.push(PATTERN_QUICK);
    }
    parts.join("||")
}

pub fn color_to_hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

pub fn parse_hex_color(value: &str) -> Option<[u8; 3]> {
    let value = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if value.len() != 6 {
        return None;
    }
    Some([
        u8::from_str_radix(&value[0..2], 16).ok()?,
        u8::from_str_radix(&value[2..4], 16).ok()?,
        u8::from_str_radix(&value[4..6], 16).ok()?,
    ])
}

pub fn version_is_newer(latest: &str, current: &str) -> bool {
    let parse = |version: &str| {
        version
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let latest = parse(latest);
    let current = parse(current);
    for index in 0..latest.len().max(current.len()) {
        let left = latest.get(index).copied().unwrap_or(0);
        let right = current.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

pub async fn fetch_latest_release(source: UpdateSource) -> Result<GitHubRelease, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| error.to_string())?;
    let api_url = source.api_url();
    let api_response = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "seex")
        .send()
        .await
        .map_err(|error| error.to_string())?;

    if api_response.status().is_success() {
        return api_response
            .json::<GitHubRelease>()
            .await
            .map_err(|error| error.to_string());
    }

    let api_status = api_response.status();
    let web_response = client
        .get(source.web_url())
        .header("User-Agent", "seex")
        .send()
        .await
        .map_err(|error| {
            format!("GitHub API returned {api_status}; web fallback failed: {error}")
        })?;
    let web_url = web_response.url().to_string();
    let tag_name = web_url
        .split("/releases/tag/")
        .nth(1)
        .filter(|tag| !tag.is_empty())
        .map(|tag| tag.trim_end_matches('/').to_string())
        .ok_or_else(|| {
            format!("GitHub API returned {api_status}; latest release tag was not found")
        })?;

    Ok(GitHubRelease {
        tag_name,
        html_url: web_url,
        assets: Vec::new(),
    })
}

pub fn copy_to_clipboard(text: &str) {
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_text(text.to_string());
    }
}

/// Where a file dialog should open for `value`.
///
/// `folder` says which kind of picker it is: a folder picker opens the nearest existing
/// ancestor of the value (the folder itself may not exist yet), while a file picker opens
/// the nearest existing ancestor of the value's parent and fills in the file name.
/// Toggles the window between maximized and restored.
///
/// gpui's `zoom_window()` always maximizes on Windows, so a window that is
/// already maximized is restored through the platform instead.
fn toggle_window_zoom(window: &mut Window) {
    #[cfg(target_os = "windows")]
    if window.is_maximized() {
        crate::ui::windowing::restore_window(window);
        return;
    }
    window.zoom_window();
}

fn start_at(value: &str, folder: bool) -> (Option<PathBuf>, Option<String>) {
    let trimmed = value.trim().trim_matches(['"', ' ']);
    if trimmed.is_empty() {
        return (None, None);
    }
    let path = PathBuf::from(trimmed);
    let name = (!folder)
        .then(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
        .flatten();
    // A path the user is about to create does not exist yet: walk up to the first folder
    // that does, so the dialog still opens where they are working.
    let mut candidate = if folder {
        path
    } else {
        match path.parent() {
            Some(parent) => parent.to_path_buf(),
            None => return (None, name),
        }
    };
    loop {
        if candidate.is_dir() {
            // Hand the shell a real, native path: the fields store forward slashes, and
            // `SHCreateItemFromParsingName` is happiest with the canonical form (`rfd`
            // strips the `\\?\` prefix itself).
            let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
            return (Some(canonical), name);
        }
        match candidate.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => candidate = parent.to_path_buf(),
            _ => return (None, name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::start_at;
    use std::path::PathBuf;

    #[test]
    fn a_folder_value_opens_the_dialog_there() {
        let dir = std::env::temp_dir();
        let (directory, name) = start_at(&dir.to_string_lossy(), true);
        let dir = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(directory, Some(dir));
        assert_eq!(name, None);
    }

    #[test]
    fn a_file_value_opens_its_folder_with_the_name_filled_in() {
        let file = std::env::temp_dir().join("seex-dialog-test.csv");
        let (directory, name) = start_at(&file.to_string_lossy(), false);
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_eq!(directory, Some(temp));
        assert_eq!(name.as_deref(), Some("seex-dialog-test.csv"));
    }

    #[test]
    fn a_folder_that_does_not_exist_yet_opens_its_parent() {
        // The export directory the user is about to create.
        let parent = std::env::temp_dir();
        let value = parent.join("seex-not-created-yet");
        let (directory, name) = start_at(&value.to_string_lossy(), true);
        let parent = std::fs::canonicalize(&parent).unwrap();
        assert_eq!(directory, Some(parent));
        assert_eq!(name, None);
    }

    #[test]
    fn an_empty_or_unknown_value_leaves_the_dialog_alone() {
        assert_eq!(start_at("", true), (None, None));
        assert_eq!(start_at("  \"\"  ", true), (None, None));
        // A folder that no longer exists cannot be opened; the dialog falls back to the
        // system default rather than failing.
        let missing = PathBuf::from("Z:/definitely/missing/folder");
        let (directory, _) = start_at(&missing.to_string_lossy(), true);
        assert_eq!(directory, None);
    }
}
pub fn first_line(content: &str, max_chars: usize) -> String {
    let mut line = content.lines().next().unwrap_or_default().to_string();
    if line.chars().count() > max_chars {
        line = line.chars().take(max_chars).collect::<String>() + "…";
    }
    line
}

#[cfg(windows)]
fn set_windows_app_id() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    let app_id: Vec<u16> = OsStr::new("kurveno.seex")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ =
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr());
    }
}

#[cfg(not(windows))]
fn set_windows_app_id() {}
