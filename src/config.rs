use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::custom_params::CustomSchParams;
use crate::ibom::WaveBomOptions;

const CONFIG_FILENAME: &str = "export_config.json";
/// Written by the Windows installer before its first launch. It is only a
/// fallback while no user configuration exists, so changing the language in
/// the app always wins afterwards.
const INSTALL_LANGUAGE_FILENAME: &str = "install_language.txt";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(alias = "syft")]
    pub export: ExportConfig,
    pub monitor: MonitorConfig,
    pub ui_language: String,
    pub theme: String,
    /// Where update checks and downloads go: `"github"` for the original
    /// GitHub URLs, or `"mirror"` for the gh-proxy mirror source.
    pub update_source: String,
    /// The Roman-script face chosen on the Font page; `None` keeps the
    /// platform's own UI face.
    pub latin_font: Option<String>,
    /// The Han face, used as the fallback for CJK characters.
    pub han_font: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            export: ExportConfig::default(),
            monitor: MonitorConfig::default(),
            ui_language: "english".to_string(),
            theme: "pink".to_string(),
            update_source: "github".to_string(),
            latin_font: None,
            han_font: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    pub matched_save_path: String,
    pub bom_language: String,
    /// Folder the Models page saves downloaded STEP models into; empty keeps
    /// the default folder for a config written before this setting existed.
    pub model_download_path: String,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            matched_save_path: String::new(),
            bom_language: "chinese".to_string(),
            model_download_path: String::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportConfig {
    pub target: String,
    pub output_path: String,
    /// The export directory each target remembers; empty falls back to `output_path`
    /// (the settings written before the paths were kept per target).
    pub altium_output_path: String,
    pub kicad_output_path: String,
    pub cadence_output_path: String,
    pub mode: String,
    pub kicad_mode: String,
    pub cadence_mode: String,
    pub merge: bool,
    pub append: bool,
    pub library_name: String,
    pub parallel: usize,
    pub continue_on_error: bool,
    pub lcsc_english: bool,
    pub force: bool,
    #[serde(alias = "schematic_color")]
    pub schematic_stroke_color: [u8; 3],
    /// `None` is the "no colour" choice: the symbol body is exported without a
    /// fill rather than painted in some default.
    pub schematic_fill_color: Option<[u8; 3]>,
    pub cadence_root: String,
    pub allegro_product: String,
    /// Cadence output locations; empty = default layout under the export directory.
    pub cadence_olb: String,
    pub cadence_footprint_dir: String,
    pub cadence_padstack_dir: String,
    pub cadence_model_dir: String,
    /// Keep the EasyEDA logo on downloaded 3D models (removed by default).
    pub cadence_keep_model_logo: bool,
    /// Write symbols into a new Capture library instead of merging them.
    pub cadence_new_library: bool,
    /// Rebuild downloaded 3D models without the EasyEDA logo; on unless turned off.
    pub remove_model_logo: bool,
    /// The user-set schematic library parameters the Export page switch turns on.
    #[serde(default)]
    pub custom_sch_params: CustomSchParams,
    /// BOM export mode's EDA target (Altium or KiCad), workbook path and output folder.
    #[serde(default = "default_bom_target")]
    pub bom_target: String,
    #[serde(default)]
    pub bom_excel_path: String,
    #[serde(default = "default_bom_output_path")]
    pub bom_output_path: String,
    /// Standalone Interactive HTML BOM page: PCB file and export folder.
    #[serde(default)]
    pub wave_pcb_path: String,
    #[serde(default = "default_wave_output_path")]
    pub wave_output_path: String,
    /// Soldering-map defaults, mirroring the reference dialog's General and
    /// HTML-defaults tabs. Older config files without it get the defaults that
    /// preserve the exporter's previous behaviour.
    #[serde(default)]
    pub wave_bom: WaveBomOptions,
    /// Altium `.SchLib` format for the ordinary export: `"legacy"` (AD 8 – 15,
    /// MinorVersion 1) or `"modern"` (AD 16+, MinorVersion 2).
    #[serde(default = "default_ad_library_version")]
    pub ad_library_version: String,
    /// The same choice for BOM export, kept separately so the two pages do not
    /// overwrite each other's target version.
    #[serde(default = "default_ad_library_version")]
    pub bom_ad_library_version: String,
}

fn default_bom_target() -> String {
    "altium".to_string()
}

fn default_bom_output_path() -> String {
    "bom_export".to_string()
}

fn default_wave_output_path() -> String {
    "soldering_map".to_string()
}

fn default_ad_library_version() -> String {
    "modern".to_string()
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            target: "altium".to_string(),
            output_path: "export".to_string(),
            altium_output_path: String::new(),
            kicad_output_path: String::new(),
            cadence_output_path: String::new(),
            mode: "full".to_string(),
            kicad_mode: "full".to_string(),
            cadence_mode: "full".to_string(),
            merge: false,
            append: false,
            library_name: "seexMerged".to_string(),
            parallel: 4,
            continue_on_error: false,
            lcsc_english: false,
            force: false,
            // Preserve the existing Altium symbol colors as the initial choices.
            schematic_stroke_color: [11, 56, 104],
            schematic_fill_color: Some([255, 255, 224]),
            cadence_root: String::new(),
            allegro_product: String::new(),
            cadence_olb: String::new(),
            cadence_footprint_dir: String::new(),
            cadence_padstack_dir: String::new(),
            cadence_model_dir: String::new(),
            cadence_keep_model_logo: false,
            cadence_new_library: false,
            remove_model_logo: true,
            custom_sch_params: CustomSchParams::default(),
            bom_target: default_bom_target(),
            bom_excel_path: String::new(),
            bom_output_path: default_bom_output_path(),
            wave_pcb_path: String::new(),
            wave_output_path: default_wave_output_path(),
            wave_bom: WaveBomOptions::default(),
            ad_library_version: default_ad_library_version(),
            bom_ad_library_version: default_ad_library_version(),
        }
    }
}

impl AppConfig {
    fn config_path() -> PathBuf {
        ProjectDirs::from("com", "kurveno", "SeExEgui")
            .map(|dirs| dirs.config_dir().join(CONFIG_FILENAME))
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join(CONFIG_FILENAME)))
            })
            .unwrap_or_else(|| PathBuf::from(CONFIG_FILENAME))
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        // Read pre-rename settings until the first save writes the new location.
        let legacy_path = ProjectDirs::from("com", "ref42", "SeExEgui")
            .map(|dirs| dirs.config_dir().join(CONFIG_FILENAME));
        Self::load_from_paths(&path, legacy_path.as_deref())
    }

    fn load_from_paths(path: &Path, legacy_path: Option<&Path>) -> Self {
        let content = fs::read_to_string(path).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                if let Some(legacy_path) = legacy_path.filter(|legacy| *legacy != path) {
                    return fs::read_to_string(legacy_path);
                }
            }
            Err(error)
        });
        match content {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut config = Self::default();
                if let Some(language) = installer_language(path) {
                    config.ui_language = language;
                }
                config
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(content) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, content);
        }
    }
}

/// Reads the language chosen on the installer's language page. Inno Setup
/// writes the app's language id (`chinese` / `english`) beside the config
/// file; accepting the installer's own `chinesesimplified` id as well keeps
/// the hand-off tolerant of older packs.
fn installer_language(config_path: &Path) -> Option<String> {
    let directory = config_path.parent()?;
    let content = fs::read_to_string(directory.join(INSTALL_LANGUAGE_FILENAME)).ok()?;
    match content
        .trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .as_str()
    {
        "chinese" | "chinesesimplified" | "zh" | "zh-cn" => Some("chinese".to_string()),
        "english" | "en" => Some("english".to_string()),
        _ => None,
    }
}

impl ExportConfig {
    /// The export directory remembered for `target`, falling back to the shared
    /// `output_path` when that target has none yet.
    pub fn output_path_for(&self, target: &str) -> String {
        let remembered = match target.trim().to_ascii_lowercase().as_str() {
            "kicad" => &self.kicad_output_path,
            "cadence" => &self.cadence_output_path,
            _ => &self.altium_output_path,
        };
        if remembered.trim().is_empty() {
            self.output_path.clone()
        } else {
            remembered.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_config_preserves_legacy_preferences_and_prefers_new_settings() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("seex-config-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let current = dir.join("current.json");
        let legacy = dir.join("legacy.json");

        fs::write(&legacy, r#"{"ui_language":"chinese"}"#).unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            "chinese"
        );
        fs::write(&current, r#"{"ui_language":"english"}"#).unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            "english"
        );
        // Invalid new settings must not silently revive stale legacy settings.
        fs::write(&current, "invalid json").unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            AppConfig::default().ui_language
        );
        fs::remove_file(&current).unwrap();
        fs::remove_file(&legacy).unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            AppConfig::default().ui_language
        );
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn fresh_install_follows_the_installer_language_but_saved_settings_win() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "seex-install-language-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let current = dir.join(CONFIG_FILENAME);
        let legacy = dir.join("legacy.json");
        fs::write(dir.join(INSTALL_LANGUAGE_FILENAME), "chinese").unwrap();

        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            "chinese"
        );
        // Once the app has saved a choice, the installer hint must not
        // override it on later launches.
        fs::write(&current, r#"{"ui_language":"english"}"#).unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            "english"
        );
        fs::remove_file(&current).unwrap();
        fs::write(dir.join(INSTALL_LANGUAGE_FILENAME), "chinesesimplified").unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            "chinese"
        );
        fs::remove_file(dir.join(INSTALL_LANGUAGE_FILENAME)).unwrap();
        assert_eq!(
            AppConfig::load_from_paths(&current, Some(&legacy)).ui_language,
            AppConfig::default().ui_language
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_target_keeps_its_own_export_path() {
        let mut export = ExportConfig::default();
        // Settings written before per-target paths: every target shares `output_path`.
        export.output_path = "D:/libs/shared".to_string();
        assert_eq!(export.output_path_for("altium"), "D:/libs/shared");
        assert_eq!(export.output_path_for("kicad"), "D:/libs/shared");
        assert_eq!(export.output_path_for("cadence"), "D:/libs/shared");

        export.kicad_output_path = "D:/libs/kicad".to_string();
        assert_eq!(export.output_path_for("kicad"), "D:/libs/kicad");
        assert_eq!(export.output_path_for("altium"), "D:/libs/shared");

        let json = serde_json::to_string(&export).unwrap();
        let restored: ExportConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.kicad_output_path, "D:/libs/kicad");

        // An old settings file without the per-target fields still loads.
        let legacy: ExportConfig =
            serde_json::from_str(r#"{"target":"kicad","output_path":"D:/old"}"#).unwrap();
        assert_eq!(legacy.altium_output_path, "");
        assert_eq!(legacy.output_path_for("cadence"), "D:/old");
    }

    #[test]
    fn an_old_config_without_an_update_source_uses_the_original_url() {
        let config: AppConfig = serde_json::from_str(r#"{"theme":"mist"}"#).unwrap();
        assert_eq!(config.update_source, "github");

        let config: AppConfig = serde_json::from_str(r#"{"update_source":"mirror"}"#).unwrap();
        assert_eq!(config.update_source, "mirror");
    }

    #[test]
    fn soldering_map_options_survive_a_round_trip_and_old_configs_get_defaults() {
        let legacy: ExportConfig =
            serde_json::from_str(r#"{"wave_pcb_path":"D:/demo.PcbDoc"}"#).unwrap();
        assert_eq!(legacy.wave_bom, WaveBomOptions::default());

        let mut export = ExportConfig::default();
        export.wave_bom.include_tracks_polygons = false;
        export.wave_bom.include_vias = false;
        export.wave_bom.include_nets = false;
        export.wave_bom.blacklist_th = true;
        export.wave_bom.outline_mechanical1 = true;
        export.wave_bom.dark_mode = true;
        export.wave_bom.show_fabrication = true;
        export.wave_bom.show_pads = false;
        export.wave_bom.highlight_pin1 = true;
        export.wave_bom.redraw_on_drag = false;
        export.wave_bom.board_rotation = -90;
        export.wave_bom.checkboxes = "Soldered,Checked".to_string();
        export.wave_bom.bom_view = "bom-only".to_string();
        export.wave_bom.layer_view = "F".to_string();
        export.wave_bom.open_browser = true;
        export.wave_bom.open_explorer = true;
        let json = serde_json::to_string(&export).unwrap();
        let restored: ExportConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.wave_bom, export.wave_bom);
        assert!(restored.wave_bom.open_browser);
        assert!(!restored.wave_bom.include_tracks_polygons);
        assert_eq!(restored.wave_bom.board_rotation, -90);
    }
}
