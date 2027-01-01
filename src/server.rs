use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path as FsPath, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tinyasr::{Models, Transcription, Word};

use crate::config::Config;
use crate::render;
use crate::scan::{self, MediaFile};

#[derive(Clone, Serialize)]
pub struct ModelInfo {
    pub pack: String,
    pub languages: Vec<String>,
    pub lid: bool,
    pub models_dir: String,
}

#[derive(Clone)]
pub struct ModelPaths {
    pub pack_path: PathBuf,
    pub vad_path: PathBuf,
    pub para_path: Option<PathBuf>,
}

pub struct AppState {
    pub root: PathBuf,
    pub models: RwLock<Arc<Models>>,
    pub model_paths: ModelPaths,
    pub lid: Option<Arc<tinyasr::lid::Model>>,
    pub info: ModelInfo,
    pub config: Mutex<Config>,
    pub queue: Mutex<Queue>,
    pub files: Mutex<Vec<MediaFile>>,
    pub active: AtomicUsize,
}

pub fn load_models(paths: &ModelPaths, threads: usize) -> Result<Models, String> {
    let mut models = Models::load_file(&paths.pack_path, &paths.vad_path)
        .map_err(|e| format!("loading TinyASR models: {e}"))?;
    if let Some(para) = &paths.para_path
        && let Err(e) = models.set_para_file(Some(para))
    {
        eprintln!(
            "Warning: could not load paragraph model {}: {e}",
            para.display()
        );
    }
    models.set_threads(threads);
    Ok(models)
}

#[derive(Default)]
pub struct Queue {
    pub jobs: Vec<Job>,
    pub next_id: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Done,
    Error,
}

#[derive(Clone, Serialize)]
pub struct Job {
    pub id: u64,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub status: Status,
    pub progress: f32,
    pub position_secs: f32,
    pub duration_secs: f32,
    pub error: Option<String>,
    pub outputs: Vec<String>,
    pub language: Option<String>,
    pub tail: String,
    pub added_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    #[serde(skip)]
    pub cancel: Arc<AtomicBool>,
}

#[derive(Serialize)]
struct StateResponse {
    root: String,
    config: Config,
    model: ModelInfo,
    active_workers: usize,
    queue: Vec<Job>,
}

#[derive(Serialize)]
struct FileView {
    path: String,
    name: String,
    size: u64,
    processed: bool,
}

#[derive(Serialize)]
struct FilesResponse {
    root: String,
    files: Vec<FileView>,
}

struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/api/state", get(get_state))
        .route("/api/files", get(get_files))
        .route("/api/queue", post(enqueue))
        .route("/api/queue/clear", post(clear_finished))
        .route("/api/queue/{id}", delete(remove_job))
        .route("/api/config", put(put_config))
        .with_state(state)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn app_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/app.js"),
    )
}

async fn style_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/style.css"),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn state_snapshot(state: &Arc<AppState>) -> StateResponse {
    let config = state.config.lock().unwrap().clone();
    let mut queue = state.queue.lock().unwrap().jobs.clone();
    queue.sort_by_key(|job| match job.status {
        Status::Running => 0,
        Status::Queued => 1,
        Status::Done | Status::Error => 2,
    });
    StateResponse {
        root: state.root.display().to_string(),
        config,
        model: state.info.clone(),
        active_workers: state.active.load(Ordering::SeqCst),
        queue,
    }
}

async fn get_state(State(state): State<Arc<AppState>>) -> Json<StateResponse> {
    Json(state_snapshot(&state))
}

async fn get_files(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<FilesResponse>, ApiError> {
    if params.get("refresh").map(|v| v == "1").unwrap_or(false) {
        let root = state.root.clone();
        let files = tokio::task::spawn_blocking(move || scan::scan(&root))
            .await
            .map_err(|e| ApiError::bad(format!("scanning directory: {e}")))?;
        *state.files.lock().unwrap() = files;
    }
    let cfg = state.config.lock().unwrap().clone();
    let files = state.files.lock().unwrap().clone();
    let views = files
        .into_iter()
        .map(|file| {
            let processed = is_processed(&state.root, &file.path, &cfg);
            FileView {
                path: file.path,
                name: file.name,
                size: file.size,
                processed,
            }
        })
        .collect();
    Ok(Json(FilesResponse {
        root: state.root.display().to_string(),
        files: views,
    }))
}

async fn put_config(
    State(state): State<Arc<AppState>>,
    Json(mut cfg): Json<Config>,
) -> Result<Json<Config>, ApiError> {
    cfg.validate(&state.info.languages, state.lid.is_some())
        .map_err(ApiError::bad)?;
    let threads_changed = state.config.lock().unwrap().threads != cfg.threads;
    let new_models = if threads_changed {
        let paths = state.model_paths.clone();
        let threads = cfg.threads;
        let loaded = tokio::task::spawn_blocking(move || load_models(&paths, threads))
            .await
            .map_err(|e| ApiError::bad(format!("loading models: {e}")))?;
        Some(loaded.map_err(ApiError::bad)?)
    } else {
        None
    };
    *state.config.lock().unwrap() = cfg.clone();
    if let Some(models) = new_models {
        *state.models.write().unwrap() = Arc::new(models);
    }
    schedule(&state);
    Ok(Json(cfg))
}

fn clean_rel(rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err("empty file path".to_string());
    }
    let path = FsPath::new(trimmed);
    if path.is_absolute() {
        return Err("absolute paths are not accepted".to_string());
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return Err(format!("invalid path: {rel}")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("empty file path".to_string());
    }
    Ok(out)
}

#[derive(Deserialize)]
struct EnqueueReq {
    paths: Vec<String>,
}

async fn enqueue(
    State(state): State<Arc<AppState>>,
    Json(req): Json<EnqueueReq>,
) -> Result<Json<StateResponse>, ApiError> {
    {
        let mut q = state.queue.lock().unwrap();
        for rel in req.paths {
            let clean = clean_rel(&rel).map_err(ApiError::bad)?;
            let full = state.root.join(&clean);
            let canon = std::fs::canonicalize(&full)
                .map_err(|e| ApiError::bad(format!("{}: {e}", clean.display())))?;
            if !canon.starts_with(&state.root) {
                return Err(ApiError::bad("path is outside the scanned directory"));
            }
            let meta = std::fs::metadata(&canon)
                .map_err(|e| ApiError::bad(format!("{}: {e}", clean.display())))?;
            if !meta.is_file() {
                return Err(ApiError::bad(format!("{} is not a file", clean.display())));
            }
            if !scan::is_media(&canon) {
                return Err(ApiError::bad(format!(
                    "{} is not a supported audio or video file",
                    clean.display()
                )));
            }
            let rel_str = clean.to_string_lossy().replace('\\', "/");
            if q.jobs
                .iter()
                .any(|j| j.path == rel_str && matches!(j.status, Status::Queued | Status::Running))
            {
                continue;
            }
            let name = clean
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| rel_str.clone());
            let id = q.next_id;
            q.next_id += 1;
            q.jobs.push(Job {
                id,
                path: rel_str,
                name,
                size: meta.len(),
                status: Status::Queued,
                progress: 0.0,
                position_secs: 0.0,
                duration_secs: 0.0,
                error: None,
                outputs: Vec::new(),
                language: None,
                tail: String::new(),
                added_at: now_ms(),
                started_at: None,
                finished_at: None,
                cancel: Arc::new(AtomicBool::new(false)),
            });
        }
    }
    schedule(&state);
    Ok(Json(state_snapshot(&state)))
}

async fn remove_job(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Result<Json<StateResponse>, ApiError> {
    {
        let mut q = state.queue.lock().unwrap();
        let Some(pos) = q.jobs.iter().position(|j| j.id == id) else {
            return Err(ApiError::not_found("job not found"));
        };
        let job = q.jobs.remove(pos);
        job.cancel.store(true, Ordering::SeqCst);
    }
    Ok(Json(state_snapshot(&state)))
}

async fn clear_finished(State(state): State<Arc<AppState>>) -> Json<StateResponse> {
    {
        let mut q = state.queue.lock().unwrap();
        q.jobs
            .retain(|j| matches!(j.status, Status::Queued | Status::Running));
    }
    Json(state_snapshot(&state))
}

fn update_job(state: &AppState, id: u64, f: impl FnOnce(&mut Job)) {
    let mut q = state.queue.lock().unwrap();
    if let Some(job) = q.jobs.iter_mut().find(|j| j.id == id) {
        f(job);
    }
}

fn schedule(state: &Arc<AppState>) {
    let cfg = state.config.lock().unwrap().clone();
    let mut launched: Vec<(u64, String, Arc<AtomicBool>)> = Vec::new();
    {
        let mut q = state.queue.lock().unwrap();
        let active = state.active.load(Ordering::SeqCst);
        let mut slots = cfg.workers.saturating_sub(active);
        if slots == 0 {
            return;
        }
        for job in q.jobs.iter_mut() {
            if slots == 0 {
                break;
            }
            if job.status == Status::Queued {
                job.status = Status::Running;
                job.started_at = Some(now_ms());
                job.error = None;
                job.progress = 0.0;
                job.position_secs = 0.0;
                job.outputs.clear();
                job.language = None;
                job.tail.clear();
                launched.push((job.id, job.path.clone(), job.cancel.clone()));
                state.active.fetch_add(1, Ordering::SeqCst);
                slots -= 1;
            }
        }
    }
    for (id, rel, cancel) in launched {
        let state2 = state.clone();
        let cfg2 = cfg.clone();
        let cancel_for_job = cancel.clone();
        tokio::spawn(async move {
            let s = state2.clone();
            let res =
                tokio::task::spawn_blocking(move || run_job(&s, id, &rel, &cfg2, &cancel_for_job))
                    .await;
            let outcome = match res {
                Ok(r) => r,
                Err(e) => Err(format!("worker task failed: {e}")),
            };
            {
                let mut q = state2.queue.lock().unwrap();
                if let Some(job) = q.jobs.iter_mut().find(|j| j.id == id) {
                    match outcome {
                        Ok(out) => {
                            job.status = Status::Done;
                            job.progress = 1.0;
                            job.outputs = out.outputs;
                            job.language = Some(out.language);
                            job.finished_at = Some(now_ms());
                            if job.duration_secs > 0.0 {
                                job.position_secs = job.duration_secs;
                            }
                        }
                        Err(err) => {
                            if cancel.load(Ordering::SeqCst) {
                                job.status = Status::Error;
                                job.error = Some("Cancelled".to_string());
                            } else {
                                job.status = Status::Error;
                                job.error = Some(err);
                            }
                            job.finished_at = Some(now_ms());
                        }
                    }
                }
            }
            state2.active.fetch_sub(1, Ordering::SeqCst);
            schedule(&state2);
        });
    }
}

struct JobOutcome {
    outputs: Vec<String>,
    language: String,
}

fn probe_duration(path: &FsPath) -> Option<f32> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|d| d.is_finite() && *d > 0.0)
}

fn drain_pieces(t: &mut Transcription<'_>, words: &mut Vec<Word>) {
    for piece in t.by_ref() {
        words.extend(piece);
    }
}

fn detect_language(state: &AppState, audio: &[f32], fallback: &str) -> String {
    if let Some(lid) = &state.lid {
        let langs: Vec<&str> = state.info.languages.iter().map(|s| s.as_str()).collect();
        if let Some((lang, _p)) = lid.detect(audio, &langs) {
            return lang;
        }
    }
    fallback.to_string()
}

fn run_job(
    state: &Arc<AppState>,
    job_id: u64,
    rel_path: &str,
    cfg: &Config,
    cancel: &Arc<AtomicBool>,
) -> Result<JobOutcome, String> {
    let source = state.root.join(rel_path);
    let models = state.models.read().unwrap().clone();
    let duration = probe_duration(&source);
    if let Some(d) = duration {
        update_job(state, job_id, |job| job.duration_secs = d);
    }

    let auto = cfg.language == "auto";
    let fallback_lang = if state
        .info
        .languages
        .iter()
        .any(|l| l.eq_ignore_ascii_case("en"))
    {
        state
            .info
            .languages
            .iter()
            .find(|l| l.eq_ignore_ascii_case("en"))
            .cloned()
            .unwrap_or_else(|| "en".to_string())
    } else {
        state
            .info
            .languages
            .first()
            .cloned()
            .unwrap_or_else(|| "en".to_string())
    };

    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(&source)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout unavailable".to_string())?;
    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s);
            s
        })
    });

    let mut reader = std::io::BufReader::new(stdout);
    let mut raw = vec![0u8; 64 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut trans: Option<Transcription<'_>> = None;
    let mut buffered: Vec<f32> = Vec::new();
    let mut detected_lang = fallback_lang.clone();
    let mut cancelled = false;

    if !auto {
        let t = Transcription::new(models.as_ref(), &cfg.language, cfg.beam)?;
        detected_lang = t.lang().to_string();
        let lang_for_job = detected_lang.clone();
        update_job(state, job_id, |job| job.language = Some(lang_for_job));
        trans = Some(t);
    }

    loop {
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        let n = match reader.read(&mut raw) {
            Ok(n) => n,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(format!("reading ffmpeg output: {e}"));
            }
        };
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&raw[..n]);
        let whole = carry.len() / 4 * 4;
        if whole == 0 {
            continue;
        }
        let (chunks, _) = carry[..whole].as_chunks::<4>();
        let samples: Vec<f32> = chunks.iter().map(|b| f32::from_le_bytes(*b)).collect();
        carry.drain(..whole);
        if samples.is_empty() {
            continue;
        }

        if trans.is_none() && auto {
            buffered.extend_from_slice(&samples);
            if buffered.len() < 30 * 16_000 {
                let secs = buffered.len() as f32 / 16_000.0;
                if let Some(d) = duration {
                    let prog = (secs / d).clamp(0.0, 1.0);
                    update_job(state, job_id, |job| {
                        job.position_secs = secs;
                        job.progress = prog;
                    });
                }
                continue;
            }
            let lang = detect_language(state, &buffered, &fallback_lang);
            let t = Transcription::new(models.as_ref(), &lang, cfg.beam)?;
            detected_lang = t.lang().to_string();
            let lang_for_job = detected_lang.clone();
            update_job(state, job_id, |job| job.language = Some(lang_for_job));
            trans = Some(t);
            if let Some(t) = trans.as_mut() {
                t.push(&buffered);
                drain_pieces(t, &mut words);
                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
                }
                let pos = Transcription::position(t);
                let tail = render::tail(&words, 10);
                update_job(state, job_id, |job| {
                    job.position_secs = pos;
                    if job.duration_secs > 0.0 {
                        job.progress = (pos / job.duration_secs).clamp(0.0, 1.0);
                    }
                    job.tail = tail;
                });
            }
            buffered.clear();
            continue;
        }

        if let Some(t) = trans.as_mut() {
            t.push(&samples);
            drain_pieces(t, &mut words);
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            let pos = Transcription::position(t);
            let tail = render::tail(&words, 10);
            update_job(state, job_id, |job| {
                job.position_secs = pos;
                if job.duration_secs > 0.0 {
                    job.progress = (pos / job.duration_secs).clamp(0.0, 1.0);
                }
                job.tail = tail;
            });
        }
    }

    if cancelled || cancel.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }
        return Err("cancelled".to_string());
    }

    if trans.is_none() {
        let lang = if auto {
            detect_language(state, &buffered, &fallback_lang)
        } else {
            fallback_lang.clone()
        };
        let mut t = Transcription::new(models.as_ref(), &lang, cfg.beam)?;
        detected_lang = t.lang().to_string();
        let lang_for_job = detected_lang.clone();
        update_job(state, job_id, |job| job.language = Some(lang_for_job));
        if !buffered.is_empty() {
            t.push(&buffered);
            drain_pieces(&mut t, &mut words);
        }
        trans = Some(t);
    }
    if let Some(t) = trans.as_mut() {
        t.finish();
        drain_pieces(t, &mut words);
    }

    let status = child
        .wait()
        .map_err(|e| format!("waiting for ffmpeg to finish: {e}"))?;
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let msg = stderr_text.trim();
        return Err(if msg.is_empty() {
            format!("ffmpeg failed ({status})")
        } else {
            format!("ffmpeg failed: {}", msg.lines().last().unwrap_or(msg))
        });
    }
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }

    let outputs = write_outputs(state, rel_path, cfg, &words)?;
    Ok(JobOutcome {
        outputs,
        language: detected_lang,
    })
}

fn output_dir_for(
    root: &FsPath,
    rel_path: &str,
    cfg: &Config,
) -> Result<(PathBuf, String), String> {
    let source = root.join(rel_path);
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "invalid file name".to_string())?
        .to_string();
    let rel = FsPath::new(rel_path);
    let parent_rel = rel.parent().unwrap_or_else(|| FsPath::new(""));
    let out_dir = if cfg.output_dir.is_empty() {
        source
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| root.to_path_buf())
    } else {
        let base = PathBuf::from(&cfg.output_dir);
        let base = if base.is_absolute() {
            base
        } else {
            root.join(base)
        };
        base.join(parent_rel)
    };
    Ok((out_dir, stem))
}

fn output_paths(root: &FsPath, rel_path: &str, cfg: &Config) -> Vec<PathBuf> {
    let Ok((out_dir, stem)) = output_dir_for(root, rel_path, cfg) else {
        return Vec::new();
    };
    let formats: [(bool, &str); 5] = [
        (cfg.formats.text, "txt"),
        (cfg.formats.srt, "srt"),
        (cfg.formats.vtt, "vtt"),
        (cfg.formats.jsonl, "jsonl"),
        (cfg.formats.markdown, "md"),
    ];
    formats
        .into_iter()
        .filter(|(enabled, _)| *enabled)
        .map(|(_, ext)| out_dir.join(format!("{stem}.{ext}")))
        .collect()
}

fn is_processed(root: &FsPath, rel_path: &str, cfg: &Config) -> bool {
    let paths = output_paths(root, rel_path, cfg);
    !paths.is_empty() && paths.iter().all(|path| path.is_file())
}

fn write_outputs(
    state: &AppState,
    rel_path: &str,
    cfg: &Config,
    words: &[Word],
) -> Result<Vec<String>, String> {
    let (out_dir, stem) = output_dir_for(&state.root, rel_path, cfg)?;
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("creating output directory {}: {e}", out_dir.display()))?;
    let rendered = render::render_all(words, &cfg.formats, cfg.cue_max_chars, cfg.cue_max_secs);
    let items: [(&str, Option<String>); 5] = [
        ("txt", rendered.text),
        ("srt", rendered.srt),
        ("vtt", rendered.vtt),
        ("jsonl", rendered.jsonl),
        ("md", rendered.markdown),
    ];
    let mut outputs = Vec::new();
    for (ext, content) in items {
        if let Some(content) = content {
            let path = out_dir.join(format!("{stem}.{ext}"));
            std::fs::write(&path, content)
                .map_err(|e| format!("writing {}: {e}", path.display()))?;
            outputs.push(
                path.strip_prefix(&state.root)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| path.display().to_string()),
            );
        }
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_rel_rejects_traversal_and_absolute_paths() {
        assert!(clean_rel("../secret.wav").is_err());
        assert!(clean_rel("/etc/passwd").is_err());
        assert!(clean_rel("").is_err());
        assert_eq!(
            clean_rel("./sub/./clip.mp3").unwrap(),
            PathBuf::from("sub/clip.mp3")
        );
    }

    #[test]
    fn output_paths_only_enabled_formats_and_mirror_subfolders() {
        let mut cfg = Config {
            output_dir: "out".to_string(),
            ..Default::default()
        };
        cfg.formats.srt = true;
        cfg.formats.vtt = false;
        let paths = output_paths(FsPath::new("/media"), "sub/talk.mp3", &cfg);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/media/out/sub/talk.txt"),
                PathBuf::from("/media/out/sub/talk.srt"),
            ]
        );
    }

    #[test]
    fn processed_requires_every_configured_output() {
        let dir = std::env::temp_dir().join(format!("tinyasr-batch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("clip.wav"), b"x").unwrap();
        let mut cfg = Config {
            output_dir: "out".to_string(),
            ..Default::default()
        };
        assert!(!is_processed(&dir, "clip.wav", &cfg));
        std::fs::write(dir.join("out/clip.txt"), "x").unwrap();
        assert!(!is_processed(&dir, "clip.wav", &cfg));
        std::fs::write(dir.join("out/clip.srt"), "x").unwrap();
        assert!(is_processed(&dir, "clip.wav", &cfg));
        cfg.formats.vtt = true;
        assert!(!is_processed(&dir, "clip.wav", &cfg));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
