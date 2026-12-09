use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use walkdir::WalkDir;

static HISTORY_LOCK: Mutex<()> = Mutex::new(());
const SCAN_BATCH_SIZE: usize = 128;
const OLLAMA_API_BASE: &str = "http://127.0.0.1:11434";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanStatus {
    Idle,
    Running,
    Paused,
    Cancelling,
}

#[derive(Clone)]
struct ScanControl(Arc<(Mutex<ScanControlState>, Condvar)>);

struct ScanControlState {
    status: ScanStatus,
    phase: String,
    processed_files: usize,
    total_files: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanProgress {
    status: String,
    phase: String,
    processed_files: usize,
    total_files: Option<usize>,
}

impl Default for ScanControl {
    fn default() -> Self {
        Self(Arc::new((
            Mutex::new(ScanControlState {
                status: ScanStatus::Idle,
                phase: "Ready".into(),
                processed_files: 0,
                total_files: None,
            }),
            Condvar::new(),
        )))
    }
}

impl ScanControl {
    fn begin(&self) -> Result<(), String> {
        let (state, _) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        if state.status != ScanStatus::Idle {
            return Err("A scan is already in progress.".into());
        }
        state.status = ScanStatus::Running;
        state.phase = "Finding files".into();
        state.processed_files = 0;
        state.total_files = None;
        Ok(())
    }

    fn pause(&self) -> Result<(), String> {
        let (state, _) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        match state.status {
            ScanStatus::Running => {
                state.status = ScanStatus::Paused;
                Ok(())
            }
            ScanStatus::Paused => Ok(()),
            ScanStatus::Cancelling => Err("The scan is already cancelling.".into()),
            ScanStatus::Idle => Err("There is no active scan to pause.".into()),
        }
    }

    fn resume(&self) -> Result<(), String> {
        let (state, wake) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        match state.status {
            ScanStatus::Paused => {
                state.status = ScanStatus::Running;
                wake.notify_all();
                Ok(())
            }
            ScanStatus::Running => Ok(()),
            ScanStatus::Cancelling => Err("The scan is already cancelling.".into()),
            ScanStatus::Idle => Err("There is no active scan to resume.".into()),
        }
    }

    fn cancel(&self) -> Result<(), String> {
        let (state, wake) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        match state.status {
            ScanStatus::Running | ScanStatus::Paused => {
                state.status = ScanStatus::Cancelling;
                wake.notify_all();
                Ok(())
            }
            ScanStatus::Cancelling => Ok(()),
            ScanStatus::Idle => Err("There is no active scan to cancel.".into()),
        }
    }

    fn checkpoint(&self) -> std::io::Result<bool> {
        let (state, wake) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| std::io::Error::other("The scan control state is unavailable."))?;
        while state.status == ScanStatus::Paused {
            state = wake
                .wait(state)
                .map_err(|_| std::io::Error::other("The scan control state is unavailable."))?;
        }
        Ok(state.status == ScanStatus::Running)
    }

    fn update_progress(
        &self,
        phase: &str,
        processed_files: usize,
        total_files: Option<usize>,
    ) -> Result<(), String> {
        let (state, _) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        state.phase = phase.into();
        state.processed_files = processed_files;
        state.total_files = total_files;
        Ok(())
    }

    fn progress(&self) -> Result<ScanProgress, String> {
        let (state, _) = &*self.0;
        let state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        let status = match state.status {
            ScanStatus::Idle => "idle",
            ScanStatus::Running => "running",
            ScanStatus::Paused => "paused",
            ScanStatus::Cancelling => "cancelling",
        };
        Ok(ScanProgress {
            status: status.into(),
            phase: state.phase.clone(),
            processed_files: state.processed_files,
            total_files: state.total_files,
        })
    }

    fn finish(&self) -> Result<(), String> {
        let (state, wake) = &*self.0;
        let mut state = state
            .lock()
            .map_err(|_| "The scan control state is unavailable.".to_string())?;
        state.status = ScanStatus::Idle;
        state.phase = "Ready".into();
        state.total_files = None;
        wake.notify_all();
        Ok(())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedFile {
    pub path: String,
    pub name: String,
    pub parent: String,
    pub size: u64,
    pub modified: Option<u64>,
    pub created: Option<u64>,
    pub hash: String,
    pub is_system_path: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub id: String,
    pub files: Vec<ScannedFile>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub scanned_files: usize,
    pub duplicate_groups: Vec<DuplicateGroup>,
    pub issues: Vec<ScanIssue>,
    pub cancelled: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrashFailure {
    path: String,
    message: String,
    requires_access: bool,
    is_system_path: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrashResult {
    moved: Vec<String>,
    failures: Vec<TrashFailure>,
    bytes_moved: u64,
    items_moved: usize,
    history_error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrashRequest {
    path: String,
    expected_hash: String,
    allow_system_path: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CleanupCandidate {
    path: String,
    name: String,
    category: String,
    reason: String,
    size: u64,
    item_count: usize,
    modified: Option<u64>,
    is_directory: bool,
    is_system_path: bool,
    fingerprint: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HousekeepingResult {
    candidates: Vec<CleanupCandidate>,
    issues: Vec<ScanIssue>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CleanupRequest {
    path: String,
    fingerprint: String,
    allow_system_path: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CleanupTrashResult {
    moved: Vec<String>,
    failures: Vec<TrashFailure>,
    bytes_moved: u64,
    items_moved: usize,
    history_error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct OllamaModel {
    name: String,
    size: u64,
    digest: String,
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    models: Vec<OllamaModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OllamaModelRequest {
    name: String,
    expected_digest: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OllamaModelFailure {
    name: String,
    message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OllamaDeleteResult {
    removed: Vec<String>,
    failures: Vec<OllamaModelFailure>,
}

#[derive(Serialize)]
struct OllamaDeleteBody<'a> {
    model: &'a str,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActivityEvent {
    timestamp_ms: u64,
    bytes_moved: u64,
    items_moved: usize,
    operation: String,
}

fn activity_file(app: &AppHandle) -> Result<PathBuf, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Could not locate Declutter's local data folder: {error}"))?;
    Ok(data_dir.join("activity.jsonl"))
}

fn append_activity_file(path: &Path, event: &ActivityEvent) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "The activity history has no parent folder.".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create the activity history folder: {error}"))?;
    let mut line = serde_json::to_vec(event)
        .map_err(|error| format!("Could not encode the activity record: {error}"))?;
    line.push(b'\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("Could not open the activity history: {error}"))?;
    file.write_all(&line)
        .map_err(|error| format!("Could not save the activity record: {error}"))?;
    file.sync_data()
        .map_err(|error| format!("Could not flush the activity record: {error}"))
}

fn read_activity_file(path: &Path) -> Result<Vec<ActivityEvent>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Could not open the activity history: {error}")),
    };
    BufReader::new(file)
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let line = line.map_err(|error| {
                format!(
                    "Could not read activity history line {}: {error}",
                    index + 1
                )
            })?;
            serde_json::from_str(&line)
                .map_err(|error| format!("Activity history line {} is invalid: {error}", index + 1))
        })
        .collect()
}

fn record_activity(
    app: &AppHandle,
    bytes_moved: u64,
    items_moved: usize,
    operation: &str,
) -> Result<(), String> {
    let _guard = HISTORY_LOCK
        .lock()
        .map_err(|_| "The activity history is unavailable because its lock failed.".to_string())?;
    let path = activity_file(app)?;
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("The system clock is before the Unix epoch: {error}"))?
        .as_millis()
        .try_into()
        .map_err(|_| "The activity timestamp is outside the supported range.".to_string())?;
    let event = ActivityEvent {
        timestamp_ms,
        bytes_moved,
        items_moved,
        operation: operation.into(),
    };
    append_activity_file(&path, &event)
}

fn read_activity(app: &AppHandle) -> Result<Vec<ActivityEvent>, String> {
    let _guard = HISTORY_LOCK
        .lock()
        .map_err(|_| "The activity history is unavailable because its lock failed.".to_string())?;
    let path = activity_file(app)?;
    read_activity_file(&path)
}

#[tauri::command]
fn load_activity_history(app: AppHandle) -> Result<Vec<ActivityEvent>, String> {
    read_activity(&app)
}

#[tauri::command]
fn pick_folders() -> Vec<String> {
    rfd::FileDialog::new()
        .set_title("Choose folders to scan")
        .pick_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

#[tauri::command]
async fn scan_paths(
    paths: Vec<String>,
    control: State<'_, ScanControl>,
) -> Result<ScanResult, String> {
    let control = control.inner().clone();
    control.begin()?;
    let worker_control = control.clone();
    let worker_result = tauri::async_runtime::spawn_blocking(move || {
        scan_folders_with_control(
            paths.into_iter().map(PathBuf::from).collect(),
            &worker_control,
        )
    })
    .await
    .map_err(|error| format!("The scan task failed: {error}"));
    control.finish()?;
    worker_result?
}

#[tauri::command]
fn scan_progress(control: State<'_, ScanControl>) -> Result<ScanProgress, String> {
    control.progress()
}

#[tauri::command]
fn pause_scan(control: State<'_, ScanControl>) -> Result<(), String> {
    control.pause()
}

#[tauri::command]
fn resume_scan(control: State<'_, ScanControl>) -> Result<(), String> {
    control.resume()
}

#[tauri::command]
fn cancel_scan(control: State<'_, ScanControl>) -> Result<(), String> {
    control.cancel()
}

#[tauri::command]
async fn move_to_trash(app: AppHandle, files: Vec<TrashRequest>) -> TrashResult {
    tauri::async_runtime::spawn_blocking(move || {
        let mut result = TrashResult {
            moved: Vec::new(),
            failures: Vec::new(),
            bytes_moved: 0,
            items_moved: 0,
            history_error: None,
        };
        let mut seen = HashSet::new();

        for request in files {
            let path = PathBuf::from(&request.path);
            if !seen.insert(path.clone()) {
                continue;
            }
            let system_path = is_system_path(&path);
            let failure = if system_path && !request.allow_system_path {
                Some((
                    "This is a system location. Confirm the system-file warning before moving it."
                        .into(),
                    false,
                ))
            } else {
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if metadata.file_type().is_file() => {
                        let size = metadata.len();
                        match hash_file(&path) {
                            Ok(hash) if hash == request.expected_hash => {
                                match trash::delete(&path) {
                                    Ok(()) => {
                                        result.bytes_moved =
                                            result.bytes_moved.saturating_add(size);
                                        result.items_moved = result.items_moved.saturating_add(1);
                                        result.moved.push(request.path.clone());
                                        None
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        Some((message.clone(), error_may_require_access(&message)))
                                    }
                                }
                            }
                            Ok(_) => Some((
                                "File contents changed after the scan; scan again before cleanup."
                                    .into(),
                                false,
                            )),
                            Err(error) => {
                                let requires_access =
                                    error.kind() == std::io::ErrorKind::PermissionDenied;
                                Some((error.to_string(), requires_access))
                            }
                        }
                    }
                    Ok(_) => Some((
                        "Only individual regular files can be moved to Trash.".into(),
                        false,
                    )),
                    Err(error) => {
                        let requires_access = error.kind() == std::io::ErrorKind::PermissionDenied;
                        Some((error.to_string(), requires_access))
                    }
                }
            };
            if let Some((message, requires_access)) = failure {
                result.failures.push(TrashFailure {
                    path: request.path,
                    message,
                    requires_access,
                    is_system_path: system_path,
                });
            }
        }
        if !result.moved.is_empty() {
            result.history_error = record_activity(
                &app,
                result.bytes_moved,
                result.items_moved,
                "Duplicate cleanup",
            )
            .err();
        }
        result
    })
    .await
    .unwrap_or_else(|error| TrashResult {
        moved: Vec::new(),
        failures: vec![TrashFailure {
            path: String::new(),
            message: format!("The Trash task failed: {error}"),
            requires_access: false,
            is_system_path: false,
        }],
        bytes_moved: 0,
        items_moved: 0,
        history_error: None,
    })
}

#[tauri::command]
async fn scan_housekeeping(installable_roots: Vec<String>) -> HousekeepingResult {
    tauri::async_runtime::spawn_blocking(move || {
        let mut result = HousekeepingResult {
            candidates: Vec::new(),
            issues: Vec::new(),
        };
        let mut seen = HashSet::new();

        for root in antigravity_data_roots() {
            for name in ["Cache", "Code Cache", "GPUCache", "CachedData"] {
                let path = root.join(name);
                if path.exists() {
                    add_cleanup_candidate(
                        &path,
                        "Antigravity cache",
                        "Application cache; Antigravity may recreate it. Close Antigravity before cleanup.",
                        &mut seen,
                        &mut result,
                    );
                }
            }
            for path in [root.join("Backups"), root.join("User").join("Backups")] {
                if path.is_dir() {
                    for entry in WalkDir::new(&path).follow_links(false) {
                        match entry {
                            Ok(entry) if entry.file_type().is_file() => {
                                add_cleanup_candidate(
                                    entry.path(),
                                    "Antigravity backup",
                                    "Backup data may contain recoverable or unsaved work; inspect before removing.",
                                    &mut seen,
                                    &mut result,
                                );
                            }
                            Ok(_) => {}
                            Err(error) => result.issues.push(ScanIssue {
                                path: error
                                    .path()
                                    .unwrap_or(&path)
                                    .to_string_lossy()
                                    .into_owned(),
                                message: error.to_string(),
                            }),
                        }
                    }
                }
            }
        }

        for path in npm_cache_paths() {
            if path.is_dir() {
                add_cleanup_candidate(
                    &path,
                    "npm cache",
                    "Cached packages can usually be downloaded again, but clearing this may affect offline installs.",
                    &mut seen,
                    &mut result,
                );
            }
        }

        scan_ai_cache_roots(ai_cache_roots(), &mut seen, &mut result);

        scan_installable_roots(
            installable_roots.into_iter().map(PathBuf::from),
            &mut seen,
            &mut result,
        );

        result.candidates.sort_by(|left, right| {
            left.category
                .cmp(&right.category)
                .then_with(|| left.path.cmp(&right.path))
        });
        result
    })
    .await
    .unwrap_or_else(|error| HousekeepingResult {
        candidates: Vec::new(),
        issues: vec![ScanIssue {
            path: String::new(),
            message: format!("The cleanup scan task failed: {error}"),
        }],
    })
}

async fn fetch_ollama_models(client: &reqwest::Client) -> Result<Vec<OllamaModel>, String> {
    let response = client
        .get(format!("{OLLAMA_API_BASE}/api/tags"))
        .send()
        .await
        .map_err(|error| {
            if error.is_connect() {
                format!(
                    "Could not connect to Ollama at {OLLAMA_API_BASE}. Start Ollama and try again."
                )
            } else {
                format!("Could not list Ollama models: {error}")
            }
        })?
        .error_for_status()
        .map_err(|error| format!("Ollama could not list models: {error}"))?;

    response
        .json::<OllamaTagsResponse>()
        .await
        .map(|response| response.models)
        .map_err(|error| format!("Ollama returned an invalid model list: {error}"))
}

fn validate_ollama_model_request<'a>(
    installed_models: &'a [OllamaModel],
    requested: &OllamaModelRequest,
) -> Result<&'a OllamaModel, &'static str> {
    let Some(installed) = installed_models
        .iter()
        .find(|model| model.name == requested.name)
    else {
        return Err("This model is no longer installed. Refresh the list and try again.");
    };
    if installed.digest != requested.expected_digest {
        return Err("This model changed after it was listed. Refresh the list before deleting it.");
    }
    Ok(installed)
}

#[tauri::command]
async fn list_ollama_models() -> Result<Vec<OllamaModel>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| format!("Could not prepare the Ollama connection: {error}"))?;
    fetch_ollama_models(&client).await
}

#[tauri::command]
async fn delete_ollama_models(
    models: Vec<OllamaModelRequest>,
) -> Result<OllamaDeleteResult, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| format!("Could not prepare the Ollama connection: {error}"))?;
    let installed_models = fetch_ollama_models(&client).await?;
    let mut result = OllamaDeleteResult {
        removed: Vec::new(),
        failures: Vec::new(),
    };
    let mut seen = HashSet::new();

    for requested in models {
        if !seen.insert(requested.name.clone()) {
            continue;
        }
        if let Err(message) = validate_ollama_model_request(&installed_models, &requested) {
            result.failures.push(OllamaModelFailure {
                name: requested.name,
                message: message.into(),
            });
            continue;
        }

        let deletion = match client
            .delete(format!("{OLLAMA_API_BASE}/api/delete"))
            .json(&OllamaDeleteBody {
                model: &requested.name,
            })
            .send()
            .await
        {
            Ok(response) => response.error_for_status().map(|_| ()),
            Err(error) => Err(error),
        };
        match deletion {
            Ok(()) => result.removed.push(requested.name),
            Err(error) => result.failures.push(OllamaModelFailure {
                name: requested.name,
                message: format!("Ollama could not delete this model: {error}"),
            }),
        }
    }

    Ok(result)
}

fn scan_installable_roots(
    roots: impl IntoIterator<Item = PathBuf>,
    seen: &mut HashSet<PathBuf>,
    result: &mut HousekeepingResult,
) {
    for root in roots {
        for entry in WalkDir::new(&root).follow_links(false).sort_by_file_name() {
            match entry {
                Ok(entry) if entry.file_type().is_file() && is_installable(entry.path()) => {
                    add_cleanup_candidate(
                        entry.path(),
                        "Installer or archive",
                        "Installer/archive candidate; the app cannot determine whether you still need it.",
                        seen,
                        result,
                    );
                }
                Ok(_) => {}
                Err(error) => result.issues.push(ScanIssue {
                    path: error.path().unwrap_or(&root).to_string_lossy().into_owned(),
                    message: error.to_string(),
                }),
            }
        }
    }
}

#[tauri::command]
async fn move_housekeeping_to_trash(
    app: AppHandle,
    candidates: Vec<CleanupRequest>,
) -> CleanupTrashResult {
    tauri::async_runtime::spawn_blocking(move || {
        let mut result = CleanupTrashResult {
            moved: Vec::new(),
            failures: Vec::new(),
            bytes_moved: 0,
            items_moved: 0,
            history_error: None,
        };
        let mut seen = HashSet::new();

        for candidate in candidates {
            let path = PathBuf::from(&candidate.path);
            if !seen.insert(path.clone()) {
                continue;
            }
            let system_path = is_system_path(&path);
            let failure = if system_path && !candidate.allow_system_path {
                Some((
                    "This is a system location. Confirm the system-file warning before moving it."
                        .into(),
                    false,
                ))
            } else {
                match fingerprint_path(&path) {
                    Ok((size, item_count, fingerprint, _))
                        if fingerprint == candidate.fingerprint =>
                    {
                        match trash::delete(&path) {
                            Ok(()) => {
                                result.bytes_moved = result.bytes_moved.saturating_add(size);
                                result.items_moved = result.items_moved.saturating_add(item_count);
                                result.moved.push(candidate.path.clone());
                                None
                            }
                            Err(error) => {
                                let message = error.to_string();
                                Some((message.clone(), error_may_require_access(&message)))
                            }
                        }
                    }
                    Ok(_) => Some((
                        "This item changed after the scan. Scan again before moving it to Trash."
                            .into(),
                        false,
                    )),
                    Err(error) => {
                        let requires_access = error.kind() == std::io::ErrorKind::PermissionDenied;
                        Some((error.to_string(), requires_access))
                    }
                }
            };
            if let Some((message, requires_access)) = failure {
                result.failures.push(TrashFailure {
                    path: candidate.path,
                    message,
                    requires_access,
                    is_system_path: system_path,
                });
            }
        }
        if !result.moved.is_empty() {
            result.history_error = record_activity(
                &app,
                result.bytes_moved,
                result.items_moved,
                "Space cleanup",
            )
            .err();
        }
        result
    })
    .await
    .unwrap_or_else(|error| CleanupTrashResult {
        moved: Vec::new(),
        failures: vec![TrashFailure {
            path: String::new(),
            message: format!("The cleanup task failed: {error}"),
            requires_access: false,
            is_system_path: false,
        }],
        bytes_moved: 0,
        items_moved: 0,
        history_error: None,
    })
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    let target = if path.exists() {
        path
    } else {
        path.parent()
            .filter(|parent| parent.exists())
            .ok_or_else(|| format!("The path is no longer available: {}", path.display()))?
            .to_path_buf()
    };

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(&target);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("explorer.exe");
        command.arg(format!("/select,{}", target.to_string_lossy()));
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let folder = if target.is_dir() {
            target.as_path()
        } else {
            target.parent().unwrap_or(&target)
        };
        let mut command = std::process::Command::new("xdg-open");
        command.arg(folder);
        command
    };

    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open the file location: {error}"))
}

#[tauri::command]
fn open_access_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles");
        return command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open Privacy & Security settings: {error}"));
    }

    #[cfg(target_os = "windows")]
    {
        Err("Windows desktop apps do not have a general per-app filesystem permission page. Use Show path, then review the file or folder's Properties > Security.".into())
    }

    #[cfg(target_os = "linux")]
    {
        Err("Linux does not have a standard per-app filesystem permission page. Use Show path and review the file manager's permissions.".into())
    }
}

fn error_may_require_access(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "permission denied",
        "access denied",
        "not authorized",
        "not permitted",
        "requires elevation",
        "couldnotaccess",
        "eacces",
        "eperm",
        "-1743",
    ]
    .iter()
    .any(|marker| message.contains(marker))
}

fn is_system_path(path: &Path) -> bool {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(target_os = "macos")]
    let roots = [
        PathBuf::from("/System"),
        PathBuf::from("/Library"),
        PathBuf::from("/Applications"),
        PathBuf::from("/usr"),
        PathBuf::from("/bin"),
        PathBuf::from("/sbin"),
        PathBuf::from("/private/etc"),
        PathBuf::from("/private/var"),
        PathBuf::from("/opt"),
    ];
    #[cfg(target_os = "windows")]
    let roots = {
        let mut roots = Vec::new();
        for variable in [
            "SystemRoot",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ] {
            if let Some(value) = std::env::var_os(variable) {
                roots.push(PathBuf::from(value));
            }
        }
        roots
    };
    #[cfg(target_os = "linux")]
    let roots = [
        PathBuf::from("/bin"),
        PathBuf::from("/boot"),
        PathBuf::from("/dev"),
        PathBuf::from("/etc"),
        PathBuf::from("/lib"),
        PathBuf::from("/lib64"),
        PathBuf::from("/proc"),
        PathBuf::from("/root"),
        PathBuf::from("/run"),
        PathBuf::from("/sbin"),
        PathBuf::from("/sys"),
        PathBuf::from("/usr"),
        PathBuf::from("/var"),
        PathBuf::from("/opt"),
    ];

    roots.iter().any(|root| path_starts_with(&canonical, root))
}

fn path_starts_with(path: &Path, root: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let path = path.to_string_lossy().to_ascii_lowercase();
        let root = root.to_string_lossy().to_ascii_lowercase();
        path == root
            || path
                .strip_prefix(&root)
                .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.starts_with(root)
    }
}

fn antigravity_data_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Library/Application Support/Antigravity"));
    }

    #[cfg(target_os = "windows")]
    {
        for variable in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(variable) {
                roots.push(PathBuf::from(base).join("Antigravity"));
            }
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".config/Antigravity"));
    }

    roots
}

struct AiCacheRoot {
    path: PathBuf,
    category: &'static str,
    reason: &'static str,
}

fn scan_ai_cache_roots(
    roots: Vec<AiCacheRoot>,
    seen: &mut HashSet<PathBuf>,
    result: &mut HousekeepingResult,
) {
    for root in roots {
        if root.path.is_dir() {
            add_cleanup_candidate(&root.path, root.category, root.reason, seen, result);
        }
    }
}

fn ai_cache_roots() -> Vec<AiCacheRoot> {
    let home = user_home_dir();
    let xdg_cache_home = env_path("XDG_CACHE_HOME");
    let hf_home = env_path("HF_HOME");
    let hf_hub_cache = [
        "HF_HUB_CACHE",
        "HUGGINGFACE_HUB_CACHE",
        "TRANSFORMERS_CACHE",
    ]
    .into_iter()
    .find_map(env_path);
    let torch_home = env_path("TORCH_HOME");

    let mut roots = huggingface_cache_paths(
        home.as_deref(),
        xdg_cache_home.as_deref(),
        hf_home.as_deref(),
        hf_hub_cache,
    )
    .into_iter()
    .map(|path| AiCacheRoot {
        path,
        category: "Hugging Face model cache",
        reason: "Cached models or datasets may need to be downloaded again and will not be available offline after removal. Close AI tools before cleanup.",
    })
    .collect::<Vec<_>>();

    roots.extend(
        pytorch_hub_cache_paths(home.as_deref(), xdg_cache_home.as_deref(), torch_home.as_deref())
            .into_iter()
            .map(|path| AiCacheRoot {
                path,
                category: "PyTorch Hub cache",
                reason: "Downloaded model code and weights may need to be downloaded again. Close Python and AI tools before cleanup.",
            }),
    );
    roots.extend(
        whisper_cache_paths(home.as_deref(), xdg_cache_home.as_deref())
            .into_iter()
            .map(|path| AiCacheRoot {
                path,
                category: "Whisper model cache",
                reason: "Whisper model weights will need to be downloaded again and will not be available offline after removal. Close transcription tools before cleanup.",
            }),
    );
    roots
}

fn env_path(name: &str) -> Option<PathBuf> {
    path_from_env_value(std::env::var_os(name))
}

fn path_from_env_value(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn user_home_dir() -> Option<PathBuf> {
    env_path("USERPROFILE").or_else(|| env_path("HOME"))
}

#[cfg(not(target_os = "windows"))]
fn user_home_dir() -> Option<PathBuf> {
    env_path("HOME")
}

fn huggingface_cache_paths(
    home: Option<&Path>,
    xdg_cache_home: Option<&Path>,
    hf_home: Option<&Path>,
    hf_hub_cache: Option<PathBuf>,
) -> Vec<PathBuf> {
    if let Some(hf_hub_cache) = hf_hub_cache {
        return vec![hf_hub_cache];
    }
    if let Some(hf_home) = hf_home {
        return vec![hf_home.join("hub")];
    }
    if let Some(xdg_cache_home) = xdg_cache_home {
        return vec![xdg_cache_home.join("huggingface").join("hub")];
    }
    home.map(|home| vec![home.join(".cache/huggingface/hub")])
        .unwrap_or_default()
}

fn pytorch_hub_cache_paths(
    home: Option<&Path>,
    xdg_cache_home: Option<&Path>,
    torch_home: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(torch_home) = torch_home {
        return vec![torch_home.join("hub")];
    }
    if let Some(xdg_cache_home) = xdg_cache_home {
        return vec![xdg_cache_home.join("torch").join("hub")];
    }
    home.map(|home| vec![home.join(".cache/torch/hub")])
        .unwrap_or_default()
}

fn whisper_cache_paths(home: Option<&Path>, xdg_cache_home: Option<&Path>) -> Vec<PathBuf> {
    if let Some(xdg_cache_home) = xdg_cache_home {
        return vec![xdg_cache_home.join("whisper")];
    }
    home.map(|home| vec![home.join(".cache/whisper")])
        .unwrap_or_default()
}

fn npm_cache_paths() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let configured =
        std::env::var_os("npm_config_cache").or_else(|| std::env::var_os("NPM_CONFIG_CACHE"));
    if let Some(configured) = configured {
        let configured = PathBuf::from(configured);
        roots.push(
            if configured
                .file_name()
                .is_some_and(|name| name == "_cacache")
            {
                configured
            } else {
                configured.join("_cacache")
            },
        );
    }

    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local_app_data).join("npm-cache/_cacache"));
    }

    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".npm/_cacache"));
    }
    roots
}

fn is_installable(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    [
        ".dmg",
        ".pkg",
        ".mpkg",
        ".exe",
        ".msi",
        ".msix",
        ".appx",
        ".appinstaller",
        ".cab",
        ".deb",
        ".rpm",
        ".appimage",
        ".apk",
        ".ipa",
        ".iso",
        ".zip",
        ".7z",
        ".rar",
        ".tar",
        ".tar.gz",
        ".tgz",
        ".tar.xz",
        ".tar.bz2",
    ]
    .iter()
    .any(|extension| name.ends_with(extension))
}

fn add_cleanup_candidate(
    path: &Path,
    category: &str,
    reason: &str,
    seen: &mut HashSet<PathBuf>,
    result: &mut HousekeepingResult,
) {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() || metadata.is_dir() => {}
        Ok(_) => return,
        Err(error) => {
            result.issues.push(ScanIssue {
                path: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
            return;
        }
    }
    let canonical = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) => {
            result.issues.push(ScanIssue {
                path: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
            return;
        }
    };
    if !seen.insert(canonical.clone()) {
        return;
    }
    match fingerprint_path(&canonical) {
        Ok((size, item_count, fingerprint, modified)) => {
            let metadata = match fs::symlink_metadata(&canonical) {
                Ok(metadata) => metadata,
                Err(error) => {
                    result.issues.push(ScanIssue {
                        path: canonical.to_string_lossy().into_owned(),
                        message: error.to_string(),
                    });
                    return;
                }
            };
            if !metadata.is_file() && !metadata.is_dir() {
                return;
            }
            result.candidates.push(CleanupCandidate {
                path: canonical.to_string_lossy().into_owned(),
                name: canonical
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| canonical.to_string_lossy().into_owned()),
                category: category.into(),
                reason: reason.into(),
                size,
                item_count,
                modified,
                is_directory: metadata.is_dir(),
                is_system_path: is_system_path(&canonical),
                fingerprint,
            });
        }
        Err(error) => result.issues.push(ScanIssue {
            path: canonical.to_string_lossy().into_owned(),
            message: error.to_string(),
        }),
    }
}

fn fingerprint_path(path: &Path) -> std::io::Result<(u64, usize, String, Option<u64>)> {
    let metadata = fs::symlink_metadata(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut size = 0u64;
    let mut item_count = 0usize;
    let mut modified = timestamp(metadata.modified());

    if metadata.is_dir() {
        for entry in WalkDir::new(path).follow_links(false).sort_by_file_name() {
            let entry = entry.map_err(|error| std::io::Error::other(error.to_string()))?;
            let entry_path = entry.path();
            let entry_metadata = fs::symlink_metadata(entry_path)?;
            let relative = entry_path.strip_prefix(path).unwrap_or(entry_path);
            hasher.update(relative.to_string_lossy().as_bytes());
            hasher.update(&entry_metadata.len().to_le_bytes());
            if let Ok(time) = entry_metadata.modified() {
                if let Ok(duration) = time.duration_since(UNIX_EPOCH) {
                    hasher.update(&duration.as_nanos().to_le_bytes());
                }
            }
            let entry_type = if entry_metadata.is_dir() {
                b'd'
            } else if entry_metadata.is_file() {
                size = size.saturating_add(entry_metadata.len());
                item_count += 1;
                b'f'
            } else {
                b'o'
            };
            hasher.update(&[entry_type]);
            if relative.as_os_str().is_empty() {
                modified = timestamp(entry_metadata.modified());
            }
        }
    } else if metadata.is_file() {
        size = metadata.len();
        item_count = 1;
        hasher.update(&metadata.len().to_le_bytes());
        if let Ok(time) = metadata.modified() {
            if let Ok(duration) = time.duration_since(UNIX_EPOCH) {
                hasher.update(&duration.as_nanos().to_le_bytes());
            }
        }
    } else {
        return Err(std::io::Error::other(
            "Cleanup candidates must be regular files or directories.",
        ));
    }

    Ok((
        size,
        item_count,
        hasher.finalize().to_hex().to_string(),
        modified,
    ))
}

fn timestamp(time: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    time.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn hash_file_controlled(path: &Path, control: &ScanControl) -> std::io::Result<Option<String>> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        if !control.checkpoint()? {
            return Ok(None);
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(Some(hasher.finalize().to_hex().to_string()))
}

fn files_equal_controlled(
    left: &Path,
    right: &Path,
    control: &ScanControl,
) -> std::io::Result<Option<bool>> {
    let mut left = BufReader::new(File::open(left)?);
    let mut right = BufReader::new(File::open(right)?);
    let mut left_buffer = [0; 64 * 1024];
    let mut right_buffer = [0; 64 * 1024];
    loop {
        if !control.checkpoint()? {
            return Ok(None);
        }
        let left_read = left.read(&mut left_buffer)?;
        let right_read = right.read(&mut right_buffer)?;
        if left_read != right_read || left_buffer[..left_read] != right_buffer[..right_read] {
            return Ok(Some(false));
        }
        if left_read == 0 {
            return Ok(Some(true));
        }
    }
}

pub fn scan_folders(roots: Vec<PathBuf>) -> Result<ScanResult, String> {
    let control = ScanControl::default();
    control.begin()?;
    let result = scan_folders_with_control(roots, &control);
    control.finish()?;
    result
}

fn scan_folders_with_control(
    roots: Vec<PathBuf>,
    control: &ScanControl,
) -> Result<ScanResult, String> {
    let mut issues = Vec::new();
    let mut unique_roots = HashSet::new();
    let mut unique_files = HashSet::new();
    let mut files_by_size: HashMap<u64, Vec<ScannedFile>> = HashMap::new();
    let mut scanned_files = 0;
    let mut cancelled = false;

    for root in roots {
        if !control.checkpoint().map_err(|error| error.to_string())? {
            cancelled = true;
            break;
        }
        let root = match fs::canonicalize(&root) {
            Ok(path) => path,
            Err(error) => {
                issues.push(ScanIssue {
                    path: root.to_string_lossy().into_owned(),
                    message: error.to_string(),
                });
                continue;
            }
        };
        if !unique_roots.insert(root.clone()) {
            continue;
        }
        if !root.is_dir() {
            issues.push(ScanIssue {
                path: root.to_string_lossy().into_owned(),
                message: "The selected path is not a folder.".into(),
            });
            continue;
        }

        for entry in WalkDir::new(&root).follow_links(false) {
            if !control.checkpoint().map_err(|error| error.to_string())? {
                cancelled = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    issues.push(ScanIssue {
                        path: error.path().unwrap_or(&root).to_string_lossy().into_owned(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }

            let path = entry.path();
            if !unique_files.insert(path.to_path_buf()) {
                continue;
            }
            let metadata = match fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    issues.push(ScanIssue {
                        path: path.to_string_lossy().into_owned(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            scanned_files += 1;
            if scanned_files % SCAN_BATCH_SIZE == 0 {
                control.update_progress("Finding files", scanned_files, None)?;
            }
            let size = metadata.len();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let file = ScannedFile {
                path: path.to_string_lossy().into_owned(),
                name,
                parent: path
                    .parent()
                    .unwrap_or(&root)
                    .to_string_lossy()
                    .into_owned(),
                size,
                modified: timestamp(metadata.modified()),
                created: metadata.created().ok().and_then(|time| timestamp(Ok(time))),
                hash: String::new(),
                is_system_path: is_system_path(path),
            };
            files_by_size.entry(size).or_default().push(file);
        }
        if cancelled {
            break;
        }
    }
    control.update_progress("Finding files", scanned_files, None)?;

    let mut files_by_hash: HashMap<String, Vec<ScannedFile>> = HashMap::new();
    let hash_candidate_count: usize = files_by_size
        .values()
        .filter(|files| files.len() > 1)
        .map(Vec::len)
        .sum();
    let mut hashed_files = 0;
    for candidates in files_by_size.into_values().filter(|files| files.len() > 1) {
        for mut file in candidates {
            if !control.checkpoint().map_err(|error| error.to_string())? {
                cancelled = true;
                break;
            }
            match hash_file_controlled(Path::new(&file.path), control) {
                Ok(Some(hash)) => {
                    file.hash = hash.clone();
                    files_by_hash.entry(hash).or_default().push(file);
                }
                Ok(None) => {
                    cancelled = true;
                    break;
                }
                Err(error) => issues.push(ScanIssue {
                    path: file.path,
                    message: error.to_string(),
                }),
            }
            hashed_files += 1;
            if hashed_files % SCAN_BATCH_SIZE == 0 || hashed_files == hash_candidate_count {
                control.update_progress(
                    "Checking possible duplicates",
                    hashed_files,
                    Some(hash_candidate_count),
                )?;
            }
        }
        if cancelled {
            break;
        }
    }

    let mut duplicate_groups = Vec::new();
    let comparison_total: usize = files_by_hash.values().map(Vec::len).sum();
    let mut compared_files = 0;
    for (id, files) in files_by_hash {
        if files.len() < 2 {
            continue;
        }
        let mut content_groups: Vec<Vec<ScannedFile>> = Vec::new();
        for file in files {
            if !control.checkpoint().map_err(|error| error.to_string())? {
                cancelled = true;
                break;
            }
            let mut matching_group = None;
            let mut comparison_failed = false;
            for (index, group) in content_groups.iter().enumerate() {
                match files_equal_controlled(
                    Path::new(&group[0].path),
                    Path::new(&file.path),
                    control,
                ) {
                    Ok(Some(true)) => {
                        matching_group = Some(index);
                        break;
                    }
                    Ok(Some(false)) => {}
                    Ok(None) => {
                        cancelled = true;
                        break;
                    }
                    Err(error) => {
                        issues.push(ScanIssue {
                            path: file.path.clone(),
                            message: error.to_string(),
                        });
                        comparison_failed = true;
                        break;
                    }
                }
            }
            if cancelled {
                break;
            }
            if let Some(index) = matching_group {
                content_groups[index].push(file);
            } else if !comparison_failed {
                content_groups.push(vec![file]);
            }
            compared_files += 1;
            if compared_files % SCAN_BATCH_SIZE == 0 || compared_files == comparison_total {
                control.update_progress(
                    "Comparing file contents",
                    compared_files,
                    Some(comparison_total),
                )?;
            }
        }
        duplicate_groups.extend(
            content_groups
                .into_iter()
                .filter(|files| files.len() > 1)
                .map(|mut files| {
                    files.sort_by(|left, right| left.path.cmp(&right.path));
                    DuplicateGroup {
                        id: id.clone(),
                        files,
                    }
                }),
        );
        if cancelled {
            break;
        }
    }
    duplicate_groups.sort_by(|left, right| {
        left.files[0]
            .name
            .to_lowercase()
            .cmp(&right.files[0].name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });

    Ok(ScanResult {
        scanned_files,
        duplicate_groups,
        issues,
        cancelled,
    })
}

pub fn run() {
    tauri::Builder::default()
        .manage(ScanControl::default())
        .invoke_handler(tauri::generate_handler![
            pick_folders,
            scan_paths,
            scan_progress,
            pause_scan,
            resume_scan,
            cancel_scan,
            move_to_trash,
            scan_housekeeping,
            move_housekeeping_to_trash,
            list_ollama_models,
            delete_ollama_models,
            load_activity_history,
            reveal_path,
            open_access_settings
        ])
        .run(tauri::generate_context!())
        .expect("error while running Declutter");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ollama_model_metadata_from_tags_response() {
        let response: OllamaTagsResponse = serde_json::from_str(
            r#"{"models":[{"name":"llama3.2:latest","size":2019393189,"digest":"abc123","details":{"format":"gguf"}}]}"#,
        )
        .unwrap();

        assert_eq!(response.models.len(), 1);
        assert_eq!(response.models[0].name, "llama3.2:latest");
        assert_eq!(response.models[0].size, 2_019_393_189);
        assert_eq!(response.models[0].digest, "abc123");
    }

    #[test]
    fn refuses_ollama_model_deletion_when_listing_is_stale() {
        let installed = vec![OllamaModel {
            name: "llama3.2:latest".into(),
            size: 2_000,
            digest: "current-digest".into(),
        }];
        let changed = OllamaModelRequest {
            name: "llama3.2:latest".into(),
            expected_digest: "old-digest".into(),
        };
        let missing = OllamaModelRequest {
            name: "missing:latest".into(),
            expected_digest: "old-digest".into(),
        };

        assert_eq!(
            validate_ollama_model_request(&installed, &changed).unwrap_err(),
            "This model changed after it was listed. Refresh the list before deleting it."
        );
        assert_eq!(
            validate_ollama_model_request(&installed, &missing).unwrap_err(),
            "This model is no longer installed. Refresh the list and try again."
        );
    }

    #[test]
    fn cancelling_a_paused_scan_releases_its_checkpoint() {
        let control = ScanControl::default();
        control.begin().unwrap();
        control.pause().unwrap();
        assert_eq!(control.progress().unwrap().status, "paused");

        let worker_control = control.clone();
        let worker = std::thread::spawn(move || worker_control.checkpoint().unwrap());
        control.cancel().unwrap();

        assert!(!worker.join().unwrap());
        control.finish().unwrap();
    }

    #[test]
    fn scan_progress_counts_files_and_reports_completion() {
        let temp = tempfile::tempdir().unwrap();
        for size in 0..SCAN_BATCH_SIZE + 1 {
            fs::write(temp.path().join(format!("file-{size}")), vec![b'x'; size]).unwrap();
        }

        let result = scan_folders(vec![temp.path().to_path_buf()]).unwrap();

        assert_eq!(result.scanned_files, SCAN_BATCH_SIZE + 1);
        assert!(!result.cancelled);
    }

    #[test]
    fn activity_history_appends_and_reads_path_free_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("activity.jsonl");
        let first = ActivityEvent {
            timestamp_ms: 1_700_000_000_000,
            bytes_moved: 2048,
            items_moved: 2,
            operation: "Duplicate cleanup".into(),
        };
        let second = ActivityEvent {
            timestamp_ms: 1_700_000_001_000,
            bytes_moved: 512,
            items_moved: 1,
            operation: "Space cleanup".into(),
        };

        append_activity_file(&path, &first).unwrap();
        append_activity_file(&path, &second).unwrap();
        let records = read_activity_file(&path).unwrap();

        assert_eq!(records.len(), 2);
        assert_eq!(records[0].timestamp_ms, first.timestamp_ms);
        assert_eq!(records[0].bytes_moved, 2048);
        assert_eq!(records[0].items_moved, 2);
        assert_eq!(records[1].operation, "Space cleanup");
        assert!(!fs::read_to_string(path)
            .unwrap()
            .contains(temp.path().to_str().unwrap()));
    }

    #[test]
    fn invalid_activity_history_is_reported_instead_of_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("activity.jsonl");
        fs::write(&path, "{\"timestampMs\":invalid}\n").unwrap();

        let error = read_activity_file(&path).unwrap_err();

        assert!(error.contains("line 1 is invalid"));
    }

    #[test]
    fn groups_content_copies_even_when_names_and_timestamps_differ() {
        use std::time::{Duration, SystemTime};

        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let original = first.join("photo-original.jpg");
        let copy = second.join("renamed-copy.bin");
        fs::write(&original, b"identical file bytes").unwrap();
        fs::write(&copy, b"identical file bytes").unwrap();
        File::open(&original)
            .unwrap()
            .set_times(
                fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
            )
            .unwrap();
        File::open(&copy)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(10_000)),
            )
            .unwrap();
        fs::write(second.join("photo-original.jpg"), b"different file bytes").unwrap();

        let result = scan_folders(vec![first, second]).unwrap();

        assert_eq!(result.scanned_files, 3);
        assert_eq!(result.duplicate_groups.len(), 1);
        assert_eq!(result.duplicate_groups[0].files.len(), 2);
        assert_ne!(
            result.duplicate_groups[0].files[0].name,
            result.duplicate_groups[0].files[1].name
        );
        assert_ne!(
            result.duplicate_groups[0].files[0].modified,
            result.duplicate_groups[0].files[1].modified
        );
    }

    #[test]
    fn reports_unavailable_folders_without_aborting_other_roots() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("available");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("one.txt"), b"one").unwrap();
        let missing = temp.path().join("missing");

        let result = scan_folders(vec![missing, folder]).unwrap();

        assert_eq!(result.scanned_files, 1);
        assert_eq!(result.issues.len(), 1);
    }

    #[test]
    fn overlapping_roots_do_not_count_the_same_file_twice() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("outer");
        let nested = outer.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(outer.join("top.txt"), b"top").unwrap();
        fs::write(nested.join("inside.txt"), b"inside").unwrap();

        let result = scan_folders(vec![outer, nested]).unwrap();

        assert_eq!(result.scanned_files, 2);
        assert!(result.duplicate_groups.is_empty());
    }

    #[test]
    fn identifies_common_installers_and_archives_case_insensitively() {
        assert!(is_installable(Path::new("/Downloads/App.DMG")));
        assert!(is_installable(Path::new("/Downloads/source.tar.gz")));
        assert!(!is_installable(Path::new("/Downloads/readme.txt")));
    }

    #[test]
    fn resolves_ai_cache_defaults_and_environment_overrides() {
        let home = Path::new("/home/example");
        let xdg = Path::new("/mnt/cache");
        let hf_home = Path::new("/mnt/huggingface");
        let torch_home = Path::new("/mnt/torch");

        assert_eq!(
            huggingface_cache_paths(Some(home), Some(xdg), Some(hf_home), None),
            vec![hf_home.join("hub")]
        );
        assert_eq!(
            huggingface_cache_paths(Some(home), Some(xdg), None, None),
            vec![xdg.join("huggingface/hub")]
        );
        assert_eq!(
            huggingface_cache_paths(Some(home), None, None, None),
            vec![home.join(".cache/huggingface/hub")]
        );
        assert_eq!(
            huggingface_cache_paths(
                Some(home),
                Some(xdg),
                Some(hf_home),
                Some(PathBuf::from("/mnt/custom-hf-cache")),
            ),
            vec![PathBuf::from("/mnt/custom-hf-cache")]
        );
        assert_eq!(
            pytorch_hub_cache_paths(Some(home), Some(xdg), Some(torch_home)),
            vec![torch_home.join("hub")]
        );
        assert_eq!(
            pytorch_hub_cache_paths(Some(home), Some(xdg), None),
            vec![xdg.join("torch/hub")]
        );
        assert_eq!(
            pytorch_hub_cache_paths(Some(home), None, None),
            vec![home.join(".cache/torch/hub")]
        );
        assert_eq!(
            whisper_cache_paths(Some(home), Some(xdg)),
            vec![xdg.join("whisper")]
        );
        assert_eq!(
            whisper_cache_paths(Some(home), None),
            vec![home.join(".cache/whisper")]
        );
        assert_eq!(path_from_env_value(Some(std::ffi::OsString::new())), None);
    }

    #[test]
    fn scans_ai_cache_roots_as_reviewable_candidates() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("hub");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("model.bin"), b"cached model").unwrap();
        let mut result = HousekeepingResult {
            candidates: Vec::new(),
            issues: Vec::new(),
        };

        scan_ai_cache_roots(
            vec![AiCacheRoot {
                path: cache,
                category: "Hugging Face model cache",
                reason: "Cached models may need downloading again.",
            }],
            &mut HashSet::new(),
            &mut result,
        );

        assert_eq!(result.candidates.len(), 1);
        assert_eq!(result.candidates[0].category, "Hugging Face model cache");
        assert_eq!(
            result.candidates[0].reason,
            "Cached models may need downloading again."
        );
        assert!(result.candidates[0].is_directory);
    }

    #[test]
    fn scans_selected_folders_for_installers_without_flagging_other_files() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("setup.dmg"), b"installer").unwrap();
        fs::write(temp.path().join("notes.txt"), b"keep").unwrap();
        let mut result = HousekeepingResult {
            candidates: Vec::new(),
            issues: Vec::new(),
        };

        scan_installable_roots(
            [temp.path().to_path_buf()],
            &mut HashSet::new(),
            &mut result,
        );

        assert_eq!(result.candidates.len(), 1);
        assert_eq!(result.candidates[0].name, "setup.dmg");
        assert!(result.issues.is_empty());
    }

    #[test]
    fn directory_fingerprint_changes_when_contents_change() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("cached-item"), b"old").unwrap();
        let before = fingerprint_path(temp.path()).unwrap().2;

        fs::write(temp.path().join("cached-item"), b"new contents").unwrap();
        let after = fingerprint_path(temp.path()).unwrap().2;

        assert_ne!(before, after);
    }

    #[test]
    fn identifies_permission_errors_that_need_user_action() {
        assert!(error_may_require_access(
            "The operation was not authorized by the user (-1743)"
        ));
        assert!(error_may_require_access("Access denied"));
        assert!(!error_may_require_access(
            "File contents changed after the scan"
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn marks_system_and_application_roots_for_warning() {
        assert!(is_system_path(Path::new("/System/Library/Fonts")));
        assert!(is_system_path(Path::new("/Applications/Example.app")));
        assert!(!is_system_path(Path::new(
            "/Users/example/Downloads/installer.dmg"
        )));
    }
}
