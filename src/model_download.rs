//! Standalone LCSC 3D model downloads.
//!
//! The model download page works from the LCSC part numbers already collected
//! on the Collect page: every part is looked up once to find out whether
//! EasyEDA has an `outline3D` model for it. Only the parts that do can be saved
//! as a STEP file straight into the model download folder.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::easyeda::{EasyedaApi, Model3dInfo};
use crate::monitor::normalize_path_string;
use crate::util::sanitize_filename;

/// The result of looking a part number up for a 3D model.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ModelCheck {
    #[default]
    Unknown,
    Checking,
    /// The part has an EasyEDA 3D model, which can be downloaded by `uuid`.
    Available {
        uuid: String,
        title: String,
    },
    /// The part has no 3D model: the page shows that it cannot be downloaded.
    Unavailable,
    /// The lookup itself failed (network, blocked, ...), so it is not treated
    /// as "no model"; the page offers a retry.
    Failed(String),
}

impl ModelCheck {
    /// What a component lookup says: an EasyEDA `model_3d` record means the
    /// part has a STEP model; without one the part cannot be downloaded.
    pub fn from_model(model: Option<&Model3dInfo>) -> Self {
        match model {
            Some(model) => Self::Available {
                uuid: model.uuid.clone(),
                title: model.title.clone(),
            },
            None => Self::Unavailable,
        }
    }
}

/// What happened to the download of one part's model.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ModelDownload {
    #[default]
    Idle,
    /// Waiting in the single download queue; the worker will get to it.
    Queued,
    Downloading,
    /// The saved file, as a normalised path string.
    Done(String),
    Failed(String),
}

/// The wait between two model requests. Availability checks and model
/// downloads share one queue, so only one request runs at a time and the next
/// one starts half a second after the previous one finished.
pub const REQUEST_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default)]
pub struct ModelEntry {
    pub check: ModelCheck,
    pub download: ModelDownload,
}

/// One model waiting for the queue worker, with the folder it saves into.
#[derive(Clone, Debug)]
pub struct DownloadJob {
    pub lcsc_id: String,
    pub uuid: String,
    pub directory: PathBuf,
}

/// What happened when parts were put into the download queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueOutcome {
    /// How many parts were newly added to the queue.
    pub queued: usize,
    /// Whether the caller has to start the queue worker.
    pub start_worker: bool,
}

/// One unit of work for the single model worker: either looking a part up for
/// a 3D model or downloading a model that was found.
#[derive(Clone, Debug)]
enum ModelJob {
    Check(String),
    Download(DownloadJob),
}

impl ModelJob {
    fn lcsc_id(&self) -> &str {
        match self {
            ModelJob::Check(id) => id,
            ModelJob::Download(job) => &job.lcsc_id,
        }
    }
}

/// Per-part check and download state, shared by the UI and the worker threads.
/// Availability checks and downloads — one part or "download all" — all go
/// through one queue and one worker, so requests are strictly one at a time,
/// half a second apart.
#[derive(Default)]
pub struct ModelDownloadState {
    pub entries: HashMap<String, ModelEntry>,
    queue: VecDeque<ModelJob>,
    worker_running: bool,
    /// When the last request (a check or a download) finished; the worker
    /// waits out the rest of [`REQUEST_INTERVAL`] before the next request.
    last_request_finished: Option<Instant>,
}

impl ModelDownloadState {
    /// Keeps exactly the entries for `ids` (the collected part numbers, in the
    /// order the Collect page shows them). New ids start out unchecked; an id
    /// removed from the collection takes its state with it.
    pub fn sync(&mut self, ids: &[String]) {
        self.entries
            .retain(|id, _| ids.iter().any(|wanted| wanted == id));
        self.queue
            .retain(|job| ids.iter().any(|wanted| wanted == job.lcsc_id()));
        for id in ids {
            self.entries.entry(id.clone()).or_default();
        }
    }

    /// Puts every unchecked id at the end of the model request queue for a
    /// 3D-model lookup, in the order of `ids`. The single worker checks them
    /// one after another, with [`REQUEST_INTERVAL`] between requests.
    pub fn enqueue_pending_checks(&mut self, ids: &[String]) -> QueueOutcome {
        let mut queued = 0;
        for id in ids {
            let Some(entry) = self.entries.get_mut(id) else {
                continue;
            };
            if entry.check == ModelCheck::Unknown {
                entry.check = ModelCheck::Checking;
                self.queue.push_back(ModelJob::Check(id.clone()));
                queued += 1;
            }
        }
        let start_worker = queued > 0 && !self.worker_running;
        if start_worker {
            self.worker_running = true;
        }
        QueueOutcome {
            queued,
            start_worker,
        }
    }

    /// Forgets every settled check result so the next frame looks all parts up
    /// again. A check already in flight is left alone: its result is still on
    /// its way and resetting it would start a second lookup for the same part.
    pub fn reset_checks(&mut self) {
        for entry in self.entries.values_mut() {
            if entry.check == ModelCheck::Checking {
                continue;
            }
            entry.check = ModelCheck::Unknown;
            if !matches!(
                entry.download,
                ModelDownload::Queued | ModelDownload::Downloading
            ) {
                entry.download = ModelDownload::Idle;
            }
        }
    }

    /// Puts one downloadable part at the end of the download queue. A part
    /// already queued or downloading, or one without a model, is ignored.
    pub fn enqueue_download(&mut self, id: &str, directory: &Path) -> QueueOutcome {
        let entry = match self.entries.get_mut(id) {
            Some(entry) => entry,
            None => return QueueOutcome::default(),
        };
        if matches!(
            entry.download,
            ModelDownload::Queued | ModelDownload::Downloading
        ) {
            return QueueOutcome::default();
        }
        let ModelCheck::Available { uuid, .. } = &entry.check else {
            return QueueOutcome::default();
        };
        let uuid = uuid.clone();
        entry.download = ModelDownload::Queued;
        self.queue.push_back(ModelJob::Download(DownloadJob {
            lcsc_id: id.to_string(),
            uuid,
            directory: directory.to_path_buf(),
        }));
        let start_worker = !self.worker_running;
        if start_worker {
            self.worker_running = true;
        }
        QueueOutcome {
            queued: 1,
            start_worker,
        }
    }

    /// Puts every downloadable part that is not saved or already queued into
    /// the download queue, in the order of `ids` (the order the page shows).
    /// Parts whose saved file is already on disk are skipped; parts whose
    /// saved file has gone missing are fetched again.
    pub fn enqueue_all_downloads(&mut self, ids: &[String], directory: &Path) -> QueueOutcome {
        let mut total = QueueOutcome::default();
        for id in ids {
            let needed = match self.entries.get(id) {
                Some(entry) => match &entry.check {
                    ModelCheck::Available { .. } => match &entry.download {
                        ModelDownload::Queued | ModelDownload::Downloading => false,
                        ModelDownload::Done(path) => !Path::new(path).is_file(),
                        ModelDownload::Idle | ModelDownload::Failed(_) => true,
                    },
                    ModelCheck::Unknown
                    | ModelCheck::Checking
                    | ModelCheck::Unavailable
                    | ModelCheck::Failed(_) => false,
                },
                None => false,
            };
            if !needed {
                continue;
            }
            let outcome = self.enqueue_download(id, directory);
            total.queued += outcome.queued;
            total.start_worker |= outcome.start_worker;
        }
        total
    }

    /// Takes the next queued job, marking a download as downloading. Stale
    /// jobs (their part was removed or is no longer waiting) are dropped.
    fn pop_next_job(&mut self) -> Option<ModelJob> {
        while let Some(job) = self.queue.pop_front() {
            match &job {
                ModelJob::Check(id) => {
                    let Some(entry) = self.entries.get(id) else {
                        continue;
                    };
                    if entry.check != ModelCheck::Checking {
                        continue;
                    }
                    return Some(job);
                }
                ModelJob::Download(download) => {
                    let Some(entry) = self.entries.get_mut(&download.lcsc_id) else {
                        continue;
                    };
                    if entry.download != ModelDownload::Queued {
                        continue;
                    }
                    entry.download = ModelDownload::Downloading;
                    return Some(job);
                }
            }
        }
        None
    }

    /// How long the worker still has to wait before the next request.
    fn remaining_interval(&self) -> Duration {
        self.last_request_finished
            .map(|finished| REQUEST_INTERVAL.saturating_sub(finished.elapsed()))
            .unwrap_or(Duration::ZERO)
    }

    /// Stores a finished check if the entry is still waiting for it.
    pub fn finish_check(&mut self, id: &str, check: ModelCheck) {
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.check == ModelCheck::Checking {
                entry.check = check;
            }
        }
    }

    /// Forgets a finished download, e.g. after its saved file was deleted, so
    /// the part shows as not downloaded again. A download still running is
    /// left alone: its own result will settle it.
    pub fn clear_download(&mut self, id: &str) {
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.download != ModelDownload::Downloading {
                entry.download = ModelDownload::Idle;
            }
        }
    }

    /// Stores the outcome of a download that is still marked as running.
    pub fn finish_download(&mut self, id: &str, result: Result<PathBuf, String>) {
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.download == ModelDownload::Downloading {
                entry.download = match result {
                    Ok(path) => ModelDownload::Done(normalize_path_string(&path.to_string_lossy())),
                    Err(error) => ModelDownload::Failed(summarize(&error)),
                };
            }
        }
    }
}

/// The file name a downloaded model is saved under: the LCSC part number.
pub fn model_file_name(lcsc_id: &str) -> String {
    format!("{}.step", sanitize_filename(lcsc_id.trim()))
}

/// Looks a part number up and reports whether it has a 3D model.
pub fn check_model(lcsc_id: &str) -> ModelCheck {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return ModelCheck::Failed(error.to_string()),
    };
    // One attempt only: the queue paces the requests, and retries are the
    // user's call (the row's Retry button re-queues the part) rather than a
    // burst of attempts from inside the check.
    match runtime.block_on(EasyedaApi::new().get_component_data_once(lcsc_id)) {
        Ok(component) => ModelCheck::from_model(component.model_3d.as_ref()),
        Err(error) => ModelCheck::Failed(error.to_string()),
    }
}

/// Downloads the STEP model of `uuid` into `directory/<LCSC id>.step`.
pub fn download_model(lcsc_id: &str, uuid: &str, directory: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let bytes = runtime
        .block_on(EasyedaApi::new().download_3d_step(uuid))
        .map_err(|error| error.to_string())?;
    let path = directory.join(model_file_name(lcsc_id));
    std::fs::write(&path, bytes.as_slice()).map_err(|error| error.to_string())?;
    Ok(path)
}

/// Runs the model queue on one worker thread: availability checks and STEP
/// downloads one at a time, with [`REQUEST_INTERVAL`] between a finished
/// request and the next one. Only one worker runs per state; enqueuing while
/// it runs just adds to its queue.
pub fn spawn_model_worker(state: Arc<Mutex<ModelDownloadState>>) {
    std::thread::spawn(move || {
        loop {
            let (job, wait) = {
                let Ok(mut state) = state.lock() else {
                    return;
                };
                let Some(job) = state.pop_next_job() else {
                    state.worker_running = false;
                    return;
                };
                let wait = state.remaining_interval();
                (job, wait)
            };
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            match job {
                ModelJob::Check(lcsc_id) => {
                    // The part may have been removed while waiting.
                    let still_wanted = state
                        .lock()
                        .map(|state| {
                            state
                                .entries
                                .get(&lcsc_id)
                                .is_some_and(|entry| entry.check == ModelCheck::Checking)
                        })
                        .unwrap_or(false);
                    if !still_wanted {
                        continue;
                    }
                    let check = check_model(&lcsc_id);
                    if let Ok(mut state) = state.lock() {
                        state.finish_check(&lcsc_id, check);
                        state.last_request_finished = Some(Instant::now());
                    }
                }
                ModelJob::Download(job) => {
                    // The part may have been removed while waiting.
                    let still_wanted = state
                        .lock()
                        .map(|state| {
                            state
                                .entries
                                .get(&job.lcsc_id)
                                .is_some_and(|entry| entry.download == ModelDownload::Downloading)
                        })
                        .unwrap_or(false);
                    if !still_wanted {
                        continue;
                    }
                    let result = download_model(&job.lcsc_id, &job.uuid, &job.directory);
                    if let Ok(mut state) = state.lock() {
                        state.finish_download(&job.lcsc_id, result);
                        state.last_request_finished = Some(Instant::now());
                    }
                }
            }
        }
    });
}

/// One compact line, short enough for the row's status line.
fn summarize(message: &str) -> String {
    let line = message.lines().next().unwrap_or(message).trim();
    if line.chars().count() <= 120 {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(120).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::easyeda::Model3dInfo;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    fn model(uuid: &str, title: &str) -> Model3dInfo {
        Model3dInfo {
            uuid: uuid.to_string(),
            title: title.to_string(),
            rotation_z: 0.0,
            placement: None,
        }
    }

    fn available(uuid: &str) -> ModelCheck {
        ModelCheck::Available {
            uuid: uuid.to_string(),
            title: "SOP-8".to_string(),
        }
    }

    /// Runs the check jobs that are already queued, settling each with the
    /// result `prepare` picks for its id.
    fn settle_checks(state: &mut ModelDownloadState, prepare: impl Fn(&str) -> ModelCheck) {
        while let Some(job) = state.pop_next_job() {
            match job {
                ModelJob::Check(id) => {
                    let result = prepare(&id);
                    state.finish_check(&id, result);
                }
                ModelJob::Download(_) => panic!("unexpected download job"),
            }
        }
    }

    fn take_download_job(job: Option<ModelJob>) -> DownloadJob {
        match job {
            Some(ModelJob::Download(job)) => job,
            other => panic!("expected a download job, got {other:?}"),
        }
    }

    #[test]
    fn a_model_record_means_downloadable_and_no_record_does_not() {
        let info = model("abc", "SOP-8_L5.0-W4.0-H1.8");
        assert_eq!(
            ModelCheck::from_model(Some(&info)),
            ModelCheck::Available {
                uuid: "abc".to_string(),
                title: "SOP-8_L5.0-W4.0-H1.8".to_string(),
            }
        );
        assert_eq!(ModelCheck::from_model(None), ModelCheck::Unavailable);
    }

    #[test]
    fn sync_follows_the_collected_parts_and_keeps_their_results() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040", "C25804"]);
        state.sync(&listed);
        assert_eq!(state.entries.len(), 2);
        assert!(
            state
                .entries
                .values()
                .all(|e| e.check == ModelCheck::Unknown)
        );

        let outcome = state.enqueue_pending_checks(&listed);
        assert_eq!(
            outcome,
            QueueOutcome {
                queued: 2,
                start_worker: true,
            }
        );
        state.finish_check("C2040", ModelCheck::Unavailable);

        // C2040 is deleted on the Collect page and C1 is collected: the
        // deleted part is dropped, its queued check job with it, the untouched
        // one keeps its state, and the new one starts unchecked.
        let listed = ids(&["C25804", "C1"]);
        state.sync(&listed);
        assert!(!state.entries.contains_key("C2040"));
        assert_eq!(state.entries["C25804"].check, ModelCheck::Checking);
        assert_eq!(state.entries["C1"].check, ModelCheck::Unknown);
        assert_eq!(state.queue.len(), 1);
        assert!(matches!(
            state.queue.front(),
            Some(ModelJob::Check(id)) if id == "C25804"
        ));
    }

    #[test]
    fn checks_are_queued_once_each_and_in_the_list_order() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040", "C25804"]);
        state.sync(&listed);
        assert_eq!(
            state.enqueue_pending_checks(&listed),
            QueueOutcome {
                queued: 2,
                start_worker: true,
            }
        );
        // Asking again while both are still queued adds nothing.
        assert_eq!(
            state.enqueue_pending_checks(&listed),
            QueueOutcome::default()
        );
        let order: Vec<&str> = state.queue.iter().map(ModelJob::lcsc_id).collect();
        assert_eq!(order, vec!["C2040", "C25804"]);

        // A settled result stays until the user asks for another check.
        let first = state.pop_next_job().expect("a check job");
        assert!(matches!(&first, ModelJob::Check(id) if id == "C2040"));
        state.finish_check("C2040", ModelCheck::Unavailable);
        assert_eq!(
            state.enqueue_pending_checks(&listed),
            QueueOutcome::default()
        );
        assert_eq!(state.entries["C2040"].check, ModelCheck::Unavailable);

        state.reset_checks();
        assert_eq!(state.entries["C2040"].check, ModelCheck::Unknown);
        // The check still in flight for C25804 is not restarted.
        assert_eq!(state.entries["C25804"].check, ModelCheck::Checking);
        let outcome = state.enqueue_pending_checks(&listed);
        assert_eq!(outcome.queued, 1);
        // C25804 is still queued; the fresh C2040 check goes behind it.
        let order: Vec<&str> = state.queue.iter().map(ModelJob::lcsc_id).collect();
        assert_eq!(order, vec!["C25804", "C2040"]);
    }

    #[test]
    fn enqueuing_a_part_needs_a_model_and_never_duplicates_a_job() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040", "C25804"]);
        state.sync(&listed);
        state.enqueue_pending_checks(&listed);
        settle_checks(&mut state, |id| {
            if id == "C2040" {
                ModelCheck::Unavailable
            } else {
                available("uuid-1")
            }
        });
        // The test drains the queue by hand; a real worker clears this flag
        // when it finds the queue empty.
        state.worker_running = false;
        let directory = Path::new("D:/models");

        assert_eq!(
            state.enqueue_download("C2040", directory),
            QueueOutcome::default()
        );
        assert_eq!(
            state.enqueue_download("C9999", directory),
            QueueOutcome::default()
        );
        assert_eq!(
            state.enqueue_download("C25804", directory),
            QueueOutcome {
                queued: 1,
                start_worker: true,
            }
        );
        assert_eq!(state.entries["C25804"].download, ModelDownload::Queued);
        // A second click while the first is queued or running is ignored.
        assert_eq!(
            state.enqueue_download("C25804", directory),
            QueueOutcome::default()
        );
        assert_eq!(state.queue.len(), 1);

        let job = take_download_job(state.pop_next_job());
        assert_eq!(job.lcsc_id, "C25804");
        assert_eq!(job.uuid, "uuid-1");
        assert_eq!(job.directory, PathBuf::from("D:/models"));
        assert_eq!(state.entries["C25804"].download, ModelDownload::Downloading);

        state.finish_download("C25804", Ok(PathBuf::from(r"D:\models\C25804.step")));
        assert_eq!(
            state.entries["C25804"].download,
            ModelDownload::Done("D:/models/C25804.step".to_string())
        );
        // The finished download can be queued again (a fresh copy).
        let outcome = state.enqueue_download("C25804", directory);
        assert_eq!(outcome.queued, 1);
        assert_eq!(state.entries["C25804"].download, ModelDownload::Queued);
    }

    #[test]
    fn download_all_queues_only_available_parts_not_saved_or_queued() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C1", "C2", "C3", "C4", "C5"]);
        state.sync(&listed);
        state.enqueue_pending_checks(&listed);
        settle_checks(&mut state, |id| {
            if id == "C1" {
                ModelCheck::Unavailable
            } else {
                available(&format!("uuid-{id}"))
            }
        });
        state.worker_running = false;
        let directory = Path::new("D:/models");

        // C2 is already saved on disk; C3's saved file has gone missing.
        let saved =
            std::env::temp_dir().join(format!("seex-all-models-{}.step", std::process::id()));
        std::fs::write(&saved, b"ISO-10303-21;").unwrap();
        state.enqueue_download("C2", directory);
        take_download_job(state.pop_next_job());
        state.finish_download("C2", Ok(saved.clone()));
        state.enqueue_download("C3", directory);
        take_download_job(state.pop_next_job());
        state.finish_download("C3", Ok(saved.with_extension("missing")));
        state.worker_running = false;

        // C4 is already queued; C1 has no model; C3's file is missing and C5
        // has never been downloaded.
        let outcome = state.enqueue_download("C4", directory);
        assert_eq!(outcome.queued, 1);
        let outcome = state.enqueue_all_downloads(&listed, directory);
        assert_eq!(
            outcome,
            QueueOutcome {
                queued: 2,
                start_worker: false,
            }
        );
        assert_eq!(state.entries["C1"].download, ModelDownload::Idle);
        assert_eq!(
            state.entries["C2"].download,
            ModelDownload::Done(saved.to_string_lossy().replace('\\', "/"))
        );
        for id in ["C3", "C4", "C5"] {
            assert_eq!(
                state.entries[id].download,
                ModelDownload::Queued,
                "{id} should be queued"
            );
        }

        // Jobs are taken one at a time in queue order: the part that was
        // already queued first, then the "download all" parts in list order.
        for expected in ["C4", "C3", "C5"] {
            let job = take_download_job(state.pop_next_job());
            assert_eq!(job.lcsc_id, expected);
            assert_eq!(state.entries[expected].download, ModelDownload::Downloading);
            state.finish_download(expected, Ok(saved.clone()));
        }
        assert!(state.pop_next_job().is_none());
        assert!(state.queue.is_empty());
        // A second "download all" right away has nothing left to queue.
        state.worker_running = false;
        assert_eq!(
            state.enqueue_all_downloads(&listed, directory),
            QueueOutcome::default()
        );

        std::fs::remove_file(&saved).unwrap();
    }

    #[test]
    fn checks_and_downloads_share_one_ordered_queue() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C1", "C2"]);
        state.sync(&listed);
        let outcome = state.enqueue_pending_checks(&listed);
        assert_eq!(
            outcome,
            QueueOutcome {
                queued: 2,
                start_worker: true,
            }
        );

        let first = state.pop_next_job().expect("a check job");
        assert!(matches!(&first, ModelJob::Check(id) if id == "C1"));
        state.finish_check("C1", available("uuid-1"));

        // While C2's check is still queued, a download for C1 goes behind it.
        let outcome = state.enqueue_download("C1", Path::new("D:/models"));
        assert_eq!(
            outcome,
            QueueOutcome {
                queued: 1,
                start_worker: false,
            }
        );
        let order: Vec<&str> = state.queue.iter().map(ModelJob::lcsc_id).collect();
        assert_eq!(order, vec!["C2", "C1"]);

        let second = state.pop_next_job().expect("a check job");
        assert!(matches!(&second, ModelJob::Check(id) if id == "C2"));
        state.finish_check("C2", ModelCheck::Unavailable);

        let third = state.pop_next_job().expect("a download job");
        assert!(
            matches!(&third, ModelJob::Download(job) if job.lcsc_id == "C1" && job.uuid == "uuid-1")
        );
        assert_eq!(state.entries["C1"].download, ModelDownload::Downloading);
        state.finish_download("C1", Ok(PathBuf::from("D:/models/C1.step")));
        assert!(state.pop_next_job().is_none());
    }

    #[test]
    fn removing_a_part_drops_its_queued_job() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040", "C25804"]);
        state.sync(&listed);
        state.enqueue_pending_checks(&listed);
        settle_checks(&mut state, |id| {
            if id == "C2040" {
                available("uuid-1")
            } else {
                ModelCheck::Unavailable
            }
        });
        state.worker_running = false;
        state.enqueue_download("C2040", Path::new("D:/models"));

        state.sync(&ids(&["C25804"]));
        assert!(state.queue.is_empty());
        assert!(state.pop_next_job().is_none());
    }

    #[test]
    fn the_next_request_waits_until_half_a_second_after_the_last_one() {
        let mut state = ModelDownloadState::default();
        assert_eq!(state.remaining_interval(), Duration::ZERO);

        state.last_request_finished = Some(Instant::now());
        let remaining = state.remaining_interval();
        assert!(remaining > Duration::ZERO);
        assert!(remaining <= REQUEST_INTERVAL);

        state.last_request_finished =
            Some(Instant::now() - REQUEST_INTERVAL - Duration::from_millis(1));
        assert_eq!(state.remaining_interval(), Duration::ZERO);
    }

    #[test]
    fn a_late_download_result_does_not_overwrite_a_newer_state() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040"]);
        state.sync(&listed);
        state.enqueue_pending_checks(&listed);
        settle_checks(&mut state, |_| ModelCheck::Failed("timeout".to_string()));
        // Only a download that was actually started accepts an outcome.
        state.finish_download("C2040", Ok(PathBuf::from("/tmp/C2040.step")));
        assert_eq!(state.entries["C2040"].download, ModelDownload::Idle);
    }

    #[test]
    fn clearing_a_download_returns_the_part_to_not_downloaded() {
        let mut state = ModelDownloadState::default();
        let listed = ids(&["C2040"]);
        state.sync(&listed);
        state.enqueue_pending_checks(&listed);
        settle_checks(&mut state, |_| available("uuid-1"));
        state.worker_running = false;
        let directory = Path::new("/tmp");
        state.enqueue_download("C2040", directory);
        take_download_job(state.pop_next_job());

        // A running download is not forgotten: its own result settles it.
        state.clear_download("C2040");
        assert_eq!(state.entries["C2040"].download, ModelDownload::Downloading);

        state.finish_download("C2040", Ok(PathBuf::from("/tmp/C2040.step")));
        state.clear_download("C2040");
        assert_eq!(state.entries["C2040"].download, ModelDownload::Idle);
        assert!(matches!(
            state.entries["C2040"].check,
            ModelCheck::Available { .. }
        ));
        // After clearing, the part can be downloaded again.
        let outcome = state.enqueue_download("C2040", directory);
        assert_eq!(outcome.queued, 1);
        assert_eq!(state.entries["C2040"].download, ModelDownload::Queued);
    }

    #[test]
    fn the_saved_file_is_named_after_the_part_number() {
        assert_eq!(model_file_name("C25804"), "C25804.step");
        assert_eq!(model_file_name(" C2040 "), "C2040.step");
    }
}
