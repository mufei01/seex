use arboard::Clipboard;
use chrono::Local;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::custom_params::CustomSchParams;
use crate::extract::extract_lcsc_ids;
use crate::ibom::WaveBomOptions;

pub type ExportProgressCallback = Arc<dyn Fn(usize, usize, &str) + Send + Sync>;

pub fn normalize_path_string(path: &str) -> String {
    path.replace('\\', "/")
}

pub fn default_save_path(filename: &str) -> String {
    directories::UserDirs::new()
        .map(|dirs| {
            dirs.document_dir()
                .unwrap_or(dirs.home_dir())
                .join("seex")
                .join(filename)
        })
        .map(|path| normalize_path_string(&path.to_string_lossy()))
        .unwrap_or_else(|| filename.to_string())
}

#[derive(Clone, serde::Serialize)]
pub struct MatchedEntry {
    pub lcsc_id: String,
    pub first_seen: String,
    pub last_seen: String,
    pub count: usize,
    pub source_text: String,
}

#[derive(Clone)]
pub struct ExportProgressState {
    pub current: usize,
    pub total: usize,
    pub message: String,
}

pub struct MonitorState {
    pub last_content: String,
    pub history: Vec<(String, String)>,
    pub matched: Vec<MatchedEntry>,
    pub keyword: String,
    pub initialized: bool,
    pub monitoring: bool,
    resume_pending: bool,
    /// Clipboard sequence number of the last read, or of the clipboard as it was when
    /// monitoring was resumed. It tells a new copy from another poll of the same
    /// clipboard, which matters because the text alone cannot: copying the same id
    /// twice is two sightings, and the clipboard left over from a pause must not be
    /// imported at all.
    last_sequence: Option<u64>,
    pub match_debug_log: Vec<String>,
    pub export_target: String,
    /// The export directory of the active target; the other targets keep theirs in
    /// the three fields below so switching back restores what was last used there.
    pub export_output_path: String,
    pub export_altium_path: String,
    pub export_kicad_path: String,
    pub export_cadence_path: String,
    pub export_last_result: Option<String>,
    pub export_running: bool,
    pub export_progress: Option<ExportProgressState>,
    pub export_mode: String,
    pub export_kicad_mode: String,
    pub export_cadence_mode: String,
    pub export_merge: bool,
    pub export_append: bool,
    pub export_library_name: String,
    pub export_parallel: usize,
    pub export_continue_on_error: bool,
    pub export_lcsc_english: bool,
    pub export_force: bool,
    pub export_cadence_root: String,
    pub export_allegro_product: String,
    pub export_cadence_olb: String,
    pub export_cadence_footprint_dir: String,
    pub export_cadence_padstack_dir: String,
    pub export_cadence_model_dir: String,
    pub export_cadence_keep_model_logo: bool,
    /// Symbols go into a new Capture library instead of the chosen one.
    pub export_cadence_new_library: bool,
    /// Rebuild downloaded 3D models without the EasyEDA logo.
    pub export_remove_model_logo: bool,
    /// The user-set schematic library parameters applied before an export runs.
    pub custom_sch_params: CustomSchParams,
    /// BOM export mode: target, workbook path and output root.
    pub bom_target: String,
    pub bom_excel_path: String,
    pub bom_output_path: String,
    /// Altium `.SchLib` format for the ordinary export and for BOM export
    /// (`"legacy"` = AD 8 – 15, `"modern"` = AD 16+).
    pub export_ad_version: String,
    pub bom_ad_version: String,
    /// Standalone soldering-map page: PCB file and output folder.
    pub wave_pcb_path: String,
    pub wave_output_path: String,
    /// Defaults for the standalone soldering-map generator.
    pub wave_bom: WaveBomOptions,
    pub matched_save_path: String,
    pub bom_language: String,
    /// Folder the Models page saves downloaded STEP models into.
    pub model_download_path: String,
    pub bom_running: bool,
    pub bom_last_result: Option<String>,
}

impl MonitorState {
    pub fn new() -> Self {
        Self {
            last_content: String::new(),
            history: Vec::new(),
            matched: Vec::new(),
            keyword: String::new(),
            initialized: false,
            monitoring: true,
            resume_pending: false,
            last_sequence: None,
            match_debug_log: Vec::new(),
            export_target: "altium".to_string(),
            export_output_path: "export_export".to_string(),
            export_altium_path: String::new(),
            export_kicad_path: String::new(),
            export_cadence_path: String::new(),
            export_last_result: None,
            export_running: false,
            export_progress: None,
            export_mode: "full".to_string(),
            export_kicad_mode: "full".to_string(),
            export_cadence_mode: "full".to_string(),
            export_merge: false,
            export_append: false,
            export_library_name: "seexMerged".to_string(),
            export_parallel: 4,
            export_continue_on_error: false,
            export_lcsc_english: false,
            export_force: false,
            export_cadence_root: String::new(),
            export_allegro_product: String::new(),
            export_cadence_olb: String::new(),
            export_cadence_footprint_dir: String::new(),
            export_cadence_padstack_dir: String::new(),
            export_cadence_model_dir: String::new(),
            export_cadence_keep_model_logo: false,
            export_cadence_new_library: false,
            export_remove_model_logo: true,
            custom_sch_params: CustomSchParams::default(),
            bom_target: "altium".to_string(),
            bom_excel_path: String::new(),
            bom_output_path: "bom_export".to_string(),
            export_ad_version: "modern".to_string(),
            bom_ad_version: "modern".to_string(),
            wave_pcb_path: String::new(),
            wave_output_path: "soldering_map".to_string(),
            wave_bom: WaveBomOptions::default(),
            matched_save_path: default_save_path("matched.csv"),
            bom_language: "chinese".to_string(),
            model_download_path: default_save_path("models"),
            bom_running: false,
            bom_last_result: None,
        }
    }

    pub fn add_debug_log(&mut self, msg: String) {
        self.match_debug_log.insert(0, msg);
        if self.match_debug_log.len() > 50 {
            self.match_debug_log.pop();
        }
    }

    pub fn set_keyword(&mut self, keyword: String) {
        self.add_debug_log(format!("Keyword set: [{}]", &keyword));
        self.keyword = keyword;
        self.rematch_history();
    }

    fn rematch_history(&mut self) {
        if self.keyword.is_empty() {
            return;
        }
        let existing: HashSet<String> = self
            .matched
            .iter()
            .map(|entry| entry.lcsc_id.clone())
            .collect();
        let mut new_matches: Vec<MatchedEntry> = Vec::new();
        for (time, content) in &self.history {
            for extracted in extract_lcsc_ids(content) {
                if !existing.contains(&extracted)
                    && !new_matches.iter().any(|entry| entry.lcsc_id == extracted)
                {
                    new_matches.push(MatchedEntry {
                        lcsc_id: extracted,
                        first_seen: time.clone(),
                        last_seen: time.clone(),
                        count: 1,
                        source_text: content.clone(),
                    });
                }
            }
        }
        if !new_matches.is_empty() {
            let count = new_matches.len();
            for item in new_matches.into_iter().rev() {
                self.matched.insert(0, item);
            }
            if self.matched.len() > 100 {
                self.matched.truncate(100);
            }
            self.add_debug_log(format!("Rematch: found {} new results from history", count));
        }
    }

    pub fn set_monitoring(&mut self, enabled: bool) {
        self.set_monitoring_at(enabled, clipboard_sequence_number());
    }

    /// `sequence` is the clipboard's sequence number at the moment of the change, when
    /// the platform has one.
    pub(crate) fn set_monitoring_at(&mut self, enabled: bool, sequence: Option<u64>) {
        if enabled && !self.monitoring {
            // Whatever is on the clipboard now was copied while we were not listening,
            // so mark that exact clipboard as seen. Skipping the next read instead
            // threw away a copy made right after resuming (the poll runs on a timer,
            // so the next read can be a whole interval later), and the skipped text
            // stayed in `last_content`, which made re-copying that id look unchanged.
            match sequence {
                Some(sequence) => {
                    self.last_sequence = Some(sequence);
                    self.resume_pending = false;
                }
                None => self.resume_pending = true,
            }
        }
        self.monitoring = enabled;
    }

    /// `sequence` is the clipboard's sequence number when `content` was read, if the
    /// platform has one.
    pub(crate) fn process_clipboard_read(
        &mut self,
        content: String,
        sequence: Option<u64>,
    ) -> bool {
        if !self.monitoring {
            return false;
        }

        if std::mem::take(&mut self.resume_pending) {
            self.remember_read(&content, sequence);
            self.initialized = true;
            return false;
        }
        let trimmed = content.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }

        if self.is_the_same_clipboard(&trimmed, sequence) {
            // Polling reads the same clipboard several times a second, and the first
            // read after a resume reads the clipboard the user left behind. Neither
            // is a copy.
            self.initialized = true;
            // A manual import leaves the generation unset; remember this one so the
            // next read of the same clipboard is recognised by its number.
            if sequence.is_some() {
                self.last_sequence = sequence;
            }
            return false;
        }

        if !self.initialized {
            self.remember_read(&trimmed, sequence);
            self.initialized = true;
            // On initialization, check if content has IDs we care about
            if extract_lcsc_ids(&trimmed).is_empty() {
                // Just initialize without processing
                self.add_debug_log("Listener initialized".to_string());
                return false;
            }
            // Initialize and process this content since it has valid IDs
            self.add_debug_log("Listener initialized with valid content".to_string());
            self.record_import(trimmed, "Initial content");
            return true;
        }

        self.remember_read(&trimmed, sequence);
        self.record_import(trimmed, "New content");
        true
    }

    fn remember_read(&mut self, content: &str, sequence: Option<u64>) {
        self.last_content = content.trim().to_owned();
        self.last_sequence = sequence;
    }

    /// Whether this read still shows the clipboard we already saw.
    ///
    /// With a sequence number this is exact: a copy of text identical to the previous
    /// one still bumps it, so that copy is a sighting of its own. Without one, only a
    /// changed text proves that something was copied.
    fn is_the_same_clipboard(&self, trimmed: &str, sequence: Option<u64>) -> bool {
        match (sequence, self.last_sequence) {
            (Some(current), Some(previous)) => current == previous,
            _ => trimmed == self.last_content,
        }
    }

    /// Import text supplied explicitly by the user, independent of monitor state.
    pub fn import_text(&mut self, content: String) -> bool {
        let trimmed = content.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }

        self.last_content = trimmed.clone();
        self.initialized = true;
        self.record_import(trimmed, "Manual import");
        true
    }

    fn record_import(&mut self, trimmed: String, source: &str) {
        let timestamp = Local::now().format("%H:%M:%S").to_string();
        self.add_debug_log(format!(
            "{}: {}",
            source,
            trimmed.chars().take(50).collect::<String>()
        ));

        self.history.insert(0, (timestamp.clone(), trimmed.clone()));
        if self.history.len() > 50 {
            self.history.pop();
        }

        let extracted_ids = extract_lcsc_ids(&trimmed);
        if extracted_ids.is_empty() {
            self.add_debug_log("No match found".to_string());
        } else {
            let mut new_count = 0usize;
            let mut existing_count = 0usize;
            for extracted in extracted_ids {
                if let Some(entry) = self
                    .matched
                    .iter_mut()
                    .find(|entry| entry.lcsc_id == extracted)
                {
                    entry.last_seen = timestamp.clone();
                    entry.count += 1;
                    entry.source_text = trimmed.clone();
                    existing_count += 1;
                } else {
                    self.matched.insert(
                        0,
                        MatchedEntry {
                            lcsc_id: extracted,
                            first_seen: timestamp.clone(),
                            last_seen: timestamp.clone(),
                            count: 1,
                            source_text: trimmed.clone(),
                        },
                    );
                    new_count += 1;
                    if self.matched.len() > 200 {
                        self.matched.pop();
                    }
                }
            }
            self.add_debug_log(format!(
                "Matched {} IDs: {} new, {} already known",
                new_count + existing_count,
                new_count,
                existing_count
            ));
        }
    }

    pub fn set_export_output_path(&mut self, path: String) {
        let path = normalize_path_string(&path);
        self.export_output_path = path.clone();
        let target = self.export_target.clone();
        *self.export_path_mut(&target) = path;
    }

    /// Switches the export target, remembering the current directory for the target
    /// being left and restoring the one the new target last used.
    pub fn set_export_target(&mut self, target: String) {
        let target = match target.trim().to_ascii_lowercase().as_str() {
            "kicad" => "kicad".to_string(),
            "cadence" => "cadence".to_string(),
            _ => "altium".to_string(),
        };
        if target == self.export_target {
            return;
        }
        let current = self.export_output_path.clone();
        let previous = self.export_target.clone();
        *self.export_path_mut(&previous) = current;
        let remembered = self.export_output_path_for(&target);
        self.export_target = target;
        if !remembered.is_empty() {
            self.export_output_path = remembered;
        }
    }

    /// The path remembered for `target`, or the active path when it has none yet.
    pub fn export_output_path_for(&self, target: &str) -> String {
        let remembered = self.export_path(target);
        if remembered.is_empty() {
            self.export_output_path.clone()
        } else {
            remembered.to_string()
        }
    }

    fn export_path(&self, target: &str) -> &str {
        match target {
            "kicad" => &self.export_kicad_path,
            "cadence" => &self.export_cadence_path,
            _ => &self.export_altium_path,
        }
    }

    fn export_path_mut(&mut self, target: &str) -> &mut String {
        match target {
            "kicad" => &mut self.export_kicad_path,
            "cadence" => &mut self.export_cadence_path,
            _ => &mut self.export_altium_path,
        }
    }

    pub fn set_export_mode(&mut self, mode: String) {
        self.export_mode = match mode.trim().to_ascii_lowercase().as_str() {
            "schlib" => "schlib".to_string(),
            "pcblib" => "pcblib".to_string(),
            "3d" => "3d".to_string(),
            _ => "full".to_string(),
        };
    }

    pub fn set_export_kicad_mode(&mut self, mode: String) {
        self.export_kicad_mode = match mode.trim().to_ascii_lowercase().as_str() {
            "symbol" => "symbol".to_string(),
            "footprint" => "footprint".to_string(),
            "3d" => "3d".to_string(),
            _ => "full".to_string(),
        };
    }

    pub fn set_export_cadence_mode(&mut self, mode: String) {
        self.export_cadence_mode = match mode.trim().to_ascii_lowercase().as_str() {
            "symbol" => "symbol".to_string(),
            "footprint" => "footprint".to_string(),
            "3d" => "3d".to_string(),
            _ => "full".to_string(),
        };
    }

    pub fn set_export_remove_model_logo(&mut self, remove: bool) {
        self.export_remove_model_logo = remove;
    }

    pub fn set_export_merge(&mut self, merge: bool) {
        self.export_merge = merge;
        if !merge {
            self.export_append = false;
        }
    }

    pub fn set_export_append(&mut self, append: bool) {
        self.export_append = append;
        if append {
            self.export_merge = true;
        }
    }

    pub fn set_export_library_name(&mut self, library_name: String) {
        self.export_library_name = library_name;
    }

    pub fn set_export_parallel(&mut self, parallel: usize) {
        self.export_parallel = parallel.max(1);
    }

    pub fn set_export_continue_on_error(&mut self, continue_on_error: bool) {
        self.export_continue_on_error = continue_on_error;
    }

    pub fn set_export_lcsc_english(&mut self, lcsc_english: bool) {
        self.export_lcsc_english = lcsc_english;
    }

    pub fn set_export_force(&mut self, force: bool) {
        self.export_force = force;
    }

    pub fn set_matched_save_path(&mut self, path: String) {
        let trimmed = path.trim();
        self.matched_save_path = if trimmed.is_empty() {
            default_save_path("matched.csv")
        } else {
            normalize_path_string(trimmed)
        };
    }

    /// The folder the model download page saves into. Unlike the BOM file path
    /// an empty value is kept: the page asks for a folder before downloading.
    pub fn set_model_download_path(&mut self, path: String) {
        let trimmed = path.trim().trim_matches('"').trim();
        self.model_download_path = normalize_path_string(trimmed);
    }

    pub fn set_bom_language(&mut self, language: String) {
        self.bom_language = match language.trim().to_ascii_lowercase().as_str() {
            "english" => "english".to_string(),
            _ => "chinese".to_string(),
        };
        self.export_lcsc_english = self.bom_language == "english";
    }

    pub fn delete_history(&mut self, index: usize) {
        if index < self.history.len() {
            self.history.remove(index);
        }
    }

    pub fn delete_matched(&mut self, index: usize) {
        if index < self.matched.len() {
            self.matched.remove(index);
        }
    }

    pub fn clear_all(&mut self) {
        self.history.clear();
        self.matched.clear();
        // What is on the clipboard stays there, and the record of what has been
        // imported is kept so the monitor recognises it and leaves the cleared
        // lists alone. Forgetting that record was the original bug — everything
        // came straight back. Arming a "skip the next read" instead was worse:
        // if the user copied something new in the next instant, that new copy
        // was the read that got skipped, and it was never imported at all.
        self.initialized = true;
        self.match_debug_log.clear();
        self.export_last_result = None;
        self.export_running = false;
        self.export_progress = None;
        self.bom_last_result = None;
        self.bom_running = false;
    }

    /// Drops the import history, leaving the matched ids alone: the history is
    /// the log of what was on the clipboard, the matches are what the user keeps.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    pub fn get_unique_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.matched
            .iter()
            .filter_map(|entry| {
                let id = entry.lcsc_id.trim().to_ascii_uppercase();
                (!id.is_empty() && seen.insert(id.clone())).then_some(id)
            })
            .collect()
    }
}

/// The system's clipboard change counter, when it has one.
///
/// Windows bumps this on every clipboard change, even when the new text is identical to
/// the old one. That is what separates a genuine copy from polling the same clipboard
/// again — including a copy made right after monitoring is resumed, which skipping the
/// next read used to swallow.
#[cfg(windows)]
fn clipboard_sequence_number() -> Option<u64> {
    // Zero means the session has no window station, so there is nothing to track.
    let sequence =
        unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    (sequence != 0).then(|| u64::from(sequence))
}

#[cfg(not(windows))]
fn clipboard_sequence_number() -> Option<u64> {
    None
}

pub struct MonitorHandle {
    stop: Arc<AtomicBool>,
    poll_thread: Option<JoinHandle<()>>,
}

impl MonitorHandle {
    pub fn spawn(state: Arc<Mutex<MonitorState>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let state_poll = Arc::clone(&state);
        let stop_poll = Arc::clone(&stop);

        let poll_thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            let mut clipboard: Option<Clipboard> = None;
            let mut consecutive_errors = 0u32;

            while !stop_poll.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(300));

                if clipboard.is_none() {
                    clipboard = Clipboard::new().ok();
                    if clipboard.is_none() {
                        consecutive_errors += 1;
                        // Exponential backoff on repeated failures
                        if consecutive_errors > 3 {
                            thread::sleep(Duration::from_millis(1000));
                        }
                        continue;
                    }
                }

                // Hold the lock through the read so switching monitoring off
                // guarantees that no subsequent polling read can start.
                let Ok(mut monitor) = state_poll.lock() else {
                    continue;
                };
                if !monitor.monitoring {
                    continue;
                }
                if let Some(ref mut clip) = clipboard {
                    // The sequence number on both sides of the read pins the text to a
                    // clipboard generation. When a copy lands mid-read the two differ,
                    // and the next poll (which reads the settled clipboard) handles it:
                    // that keeps "the clipboard from the pause" exact instead of
                    // guessing from timestamps.
                    let before = clipboard_sequence_number();
                    let read = clip.get_text();
                    let settled = clipboard_sequence_number();
                    match read {
                        Ok(content) => {
                            consecutive_errors = 0;
                            if before == settled {
                                monitor.process_clipboard_read(content, settled);
                            }
                        }
                        Err(_) => {
                            consecutive_errors += 1;
                            // Only reset clipboard handle after multiple consecutive errors
                            if consecutive_errors > 5 {
                                clipboard = None;
                            }
                        }
                    }
                }
            }
        });

        Self {
            stop,
            poll_thread: Some(poll_thread),
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.poll_thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MatchedEntry, MonitorState, normalize_path_string};

    #[test]
    fn switching_the_target_remembers_each_targets_export_path() {
        let mut state = MonitorState::new();
        state.set_export_target("altium".to_string());
        state.set_export_output_path("D:/libs/altium".to_string());

        state.set_export_target("kicad".to_string());
        assert_eq!(state.export_output_path, "D:/libs/altium");
        state.set_export_output_path("D:/libs/kicad".to_string());

        state.set_export_target("cadence".to_string());
        state.set_export_output_path("D:/libs/cadence".to_string());

        state.set_export_target("kicad".to_string());
        assert_eq!(state.export_output_path, "D:/libs/kicad");
        state.set_export_target("altium".to_string());
        assert_eq!(state.export_output_path, "D:/libs/altium");
        state.set_export_target("cadence".to_string());
        assert_eq!(state.export_output_path, "D:/libs/cadence");
    }

    #[test]
    fn normalizes_windows_path_separators() {
        assert_eq!(
            normalize_path_string(r"C:\Users\Admin\Desktop\seex"),
            "C:/Users/Admin/Desktop/seex"
        );
    }

    #[test]
    fn unique_ids_normalize_duplicate_entries() {
        let mut state = MonitorState::new();
        state.matched = vec![
            MatchedEntry {
                lcsc_id: "C2040".to_string(),
                first_seen: String::new(),
                last_seen: String::new(),
                count: 1,
                source_text: String::new(),
            },
            MatchedEntry {
                lcsc_id: " c2040 ".to_string(),
                first_seen: String::new(),
                last_seen: String::new(),
                count: 1,
                source_text: String::new(),
            },
        ];

        assert_eq!(state.get_unique_ids(), vec!["C2040"]);
    }

    #[test]
    fn manual_import_works_when_monitoring_is_paused() {
        let mut state = MonitorState::new();
        state.monitoring = false;

        assert!(
            state.import_text(
                "C2040, https://lcsc.com/product-detail/C2927505.html C2040".to_string()
            )
        );
        assert_eq!(state.get_unique_ids(), vec!["C2927505", "C2040"]);
    }

    /// A poll read of `content` from clipboard generation `sequence`.
    ///
    /// Tests drive the sequence number themselves so that "the user copied something"
    /// is explicit, instead of depending on the machine's real clipboard.
    fn read(state: &mut MonitorState, content: &str, sequence: u64) -> bool {
        state.process_clipboard_read(content.to_string(), Some(sequence))
    }

    #[test]
    fn clearing_leaves_the_lists_empty_and_keeps_capturing() {
        let mut state = MonitorState::new();

        assert!(read(&mut state, "C2040", 1));
        assert_eq!(state.get_unique_ids(), vec!["C2040"]);
        assert_eq!(state.history.len(), 1);

        state.clear_all();

        // The clipboard still holds what was cleared: polling it again must not
        // bring it back.
        assert!(!read(&mut state, "C2040", 1));
        assert!(state.matched.is_empty(), "matched must stay empty");
        assert!(state.history.is_empty(), "history must stay empty");

        // A copy made right after clearing is a new sighting and must be
        // captured. Skipping the next read to make the clear stick swallowed
        // exactly this one, which is why capturing appeared to stop.
        assert!(read(&mut state, "C4242", 2));
        assert_eq!(state.get_unique_ids(), vec!["C4242"]);
        assert_eq!(state.history.len(), 1);
    }

    #[test]
    fn a_deleted_match_stays_deleted_until_the_clipboard_changes() {
        let mut state = MonitorState::new();
        read(&mut state, "C2040\nC4242", 1);
        let matched = |state: &MonitorState, id: &str| {
            state.get_unique_ids().iter().any(|matched| matched == id)
        };
        assert!(matched(&state, "C2040") && matched(&state, "C4242"));

        let index = state
            .matched
            .iter()
            .position(|entry| entry.lcsc_id == "C2040")
            .expect("C2040 was matched");
        state.delete_matched(index);

        // The same clipboard is not read a second time, so the deletion holds.
        assert!(!read(&mut state, "C2040\nC4242", 1));
        assert!(!matched(&state, "C2040"), "the deleted id must stay gone");
        assert!(matched(&state, "C4242"));

        // Copying it again is a new sighting, and that brings it back.
        assert!(read(&mut state, "C2040", 2));
        assert!(matched(&state, "C2040"));
    }

    #[test]
    fn clearing_the_history_leaves_the_matched_ids_alone() {
        let mut state = MonitorState::new();
        read(&mut state, "C2040", 1);

        state.clear_history();

        assert!(state.history.is_empty());
        assert_eq!(state.get_unique_ids(), vec!["C2040"]);
        assert!(
            !read(&mut state, "C2040", 1),
            "the same clipboard is not imported twice"
        );
    }

    #[test]
    fn the_clipboard_left_over_from_a_pause_is_not_imported() {
        let mut state = MonitorState::new();
        read(&mut state, "C1001", 1);

        state.set_monitoring_at(false, Some(1));
        state.set_monitoring_at(true, Some(2));

        assert!(
            !read(&mut state, "C1002", 2),
            "what was copied while paused must not be imported when listening resumes"
        );
        assert_eq!(state.get_unique_ids(), vec!["C1001"]);
    }

    #[test]
    fn a_copy_made_right_after_resuming_is_captured() {
        // The poll thread reads the clipboard on a 300ms timer, so a copy made right
        // after the user resumes used to be the read that "skip the next read" threw
        // away. The clipboard generation says this copy is newer than the resume, so
        // it is a sighting.
        let mut state = MonitorState::new();
        read(&mut state, "C1001", 1);

        state.set_monitoring_at(false, Some(1));
        state.set_monitoring_at(true, Some(2));

        assert!(read(&mut state, "C1003", 3));
        assert_eq!(state.get_unique_ids(), vec!["C1003", "C1001"]);
    }

    #[test]
    fn copying_the_same_text_again_is_a_new_sighting() {
        let mut state = MonitorState::new();
        assert!(read(&mut state, "C2040", 7));
        assert!(
            !read(&mut state, "C2040", 7),
            "polling the same clipboard is not a copy"
        );

        // A second copy of the same id bumps the clipboard generation, so it is a new
        // sighting even though the text is identical. Comparing text alone dropped it,
        // which made re-copying the id that a resume skipped look like a dead listener.
        assert!(read(&mut state, "C2040", 8));
        assert_eq!(state.matched[0].count, 2);
        assert_eq!(state.history.len(), 2);
    }

    #[test]
    fn without_a_sequence_number_the_read_after_resuming_is_skipped() {
        // Platforms with no clipboard counter fall back to skipping one read: the
        // clipboard from the pause is still never imported.
        let mut state = MonitorState::new();

        state.set_monitoring_at(false, None);
        state.set_monitoring_at(true, None);

        assert!(!state.process_clipboard_read("C1002".to_string(), None));
        assert!(state.process_clipboard_read("C1003".to_string(), None));
        assert_eq!(state.get_unique_ids(), vec!["C1003"]);
    }
}
