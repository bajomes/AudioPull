//! Port dari app.py. Bedanya dengan Python hanya di lapisan I/O:
//! yt-dlp dipanggil sebagai subprocess, bukan library.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path as AxumPath, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response, Json},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::{self, YdlOptions};
use crate::jobs::{Job, JobRegistry, State as JobState};
use crate::verify;
use crate::ytdlp;

/// Penanda build; muncul di /api/health supaya bisa dipastikan binary
/// mana yang menjawab saat testing. Naikkan angka saat binary berubah.
pub const BUILD_MARKER: &str = "rust-port-2";

const AUDIO_EXTS: &[&str] = &["m4a", "mp3", "webm", "opus", "flac", "ogg", "mkv", "mka"];

#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<JobRegistry>,
    pub jobs_dir: PathBuf,
    pub downloads_dir: Option<PathBuf>,
    pub cookies: Option<String>,
    pub concurrency: usize,
    pub playlist_max: usize,
    pub probe_timeout: u64,
}

impl AppState {
    pub fn from_env() -> Self {
        let jobs_dir = std::env::var("AUDIO_PULL_JOBS").ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("audiopull-jobs"));
        let downloads_dir = std::env::var("AUDIO_PULL_DOWNLOADS").ok()
            .map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(PathBuf::from);
        let cookies = std::env::var("YOUTUBE_COOKIES").ok()
            .map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let concurrency = std::env::var("AUDIO_PULL_CONCURRENCY").ok()
            .and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).clamp(1, 2);
        let playlist_max = std::env::var("AUDIO_PULL_PLAYLIST_MAX").ok()
            .and_then(|s| s.parse::<usize>().ok()).unwrap_or(50);
        let probe_timeout = std::env::var("AUDIO_PULL_PROBE_TIMEOUT").ok()
            .and_then(|s| s.parse::<u64>().ok()).unwrap_or(45);
        Self {
            registry: Arc::new(JobRegistry::new(concurrency)),
            jobs_dir, downloads_dir, cookies, concurrency, playlist_max, probe_timeout,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ProbeRequest {
    pub url: String,
    #[serde(default)] pub playlist: bool,
}

#[derive(Debug, Deserialize)]
pub struct JobRequest {
    pub url: String,
    #[serde(default = "default_profile")] pub profile: String,
    #[serde(default)] pub playlist: bool,
    #[serde(default = "default_true")] pub embed_thumbnail: bool,
    #[serde(default = "default_true")] pub embed_metadata: bool,
    #[serde(default)] pub normalize: bool,
    #[serde(default)] pub save_to_downloads: bool,
    #[serde(default = "default_true")] pub clean_title: bool,
}

fn default_profile() -> String { core::DEFAULT_PROFILE.into() }
fn default_true() -> bool { true }

#[derive(Serialize)]
struct ErrorJson { detail: String }

fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(ErrorJson { detail: msg.into() })).into_response()
}

// ── Helpers ────────────────────────────────────────────────────────────────

#[allow(dead_code)]
fn collect_paths(info: &Value) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(rd) = info.get("requested_downloads").and_then(|v| v.as_array()) {
        for r in rd {
            if let Some(fp) = r.get("filepath").and_then(|v| v.as_str()) {
                if !fp.is_empty() { out.push(PathBuf::from(fp)); }
            }
        }
    }
    if let Some(entries) = info.get("entries").and_then(|v| v.as_array()) {
        for e in entries { out.extend(collect_paths(e)); }
    }
    out
}

fn is_audio_ext(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

async fn clean_downloaded_files(outdir: &Path, video_title: Option<&str>) -> Vec<PathBuf> {
    let mut result = Vec::new();
    let Ok(mut rd) = tokio::fs::read_dir(outdir).await else { return result };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let p = entry.path();
        if !p.is_file() || !is_audio_ext(&p) { continue; }

        let title = tokio::task::spawn_blocking({
            let p = p.clone();
            move || verify::verify(&p).tags
                .and_then(|t| t.get("title").cloned())
        }).await.ok().flatten()
            .or_else(|| video_title.map(String::from))
            .unwrap_or_else(|| p.file_stem().and_then(|s| s.to_str()).unwrap_or("audio").to_string());

        let clean = core::clean_title(&title);
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        let new_name = format!("{}.{}", core::safe_filename(&clean, "audio"), ext);
        let new_path = p.parent().unwrap_or(outdir).join(&new_name);

        if new_path == p {
            result.push(p);
        } else {
            let _ = tokio::fs::remove_file(&new_path).await;
            match tokio::fs::rename(&p, &new_path).await {
                Ok(()) => result.push(new_path),
                Err(_) => result.push(p),
            }
        }
    }
    result
}

// ── Job worker ────────────────────────────────────────────────────────────

struct PermitGuard { registry: Arc<JobRegistry> }
impl Drop for PermitGuard {
    fn drop(&mut self) { self.registry.release(); }
}

pub async fn run_job(state: AppState, job: Arc<Job>, req: JobRequest, outdir: PathBuf) {
    if !state.registry.try_acquire() {
        job.set_state(JobState::Failed);
        job.set_error(Some("All download slots are busy. Try again shortly.".into()));
        return;
    }
    let _guard = PermitGuard { registry: state.registry.clone() };

    let res = run_job_inner(&state, &job, &req, &outdir).await;
    if let Err(e) = res {
        if e == "cancelled" {
            job.set_state(JobState::Cancelled);
        } else {
            job.set_state(JobState::Failed);
            job.set_error(Some(e));
        }
    }
}

async fn run_job_inner(
    state: &AppState, job: &Arc<Job>, req: &JobRequest, outdir: &Path,
) -> Result<(), String> {
    let info = ytdlp::probe(&req.url, false, state.cookies.as_deref(), state.probe_timeout)
        .await.map_err(|e| format!("probe: {e}"))?;
    let cands = core::parse_candidates(&info);
    let best = cands.first();
    let source_ext = best.map(|b| b.ext.as_str());
    let source_codec = best.and_then(|b| b.acodec.as_deref());
    let best_format_id = best.map(|b| b.format_id.as_str());

    let opts: YdlOptions = core::build_options(core::BuildOpts {
        outdir,
        profile_key: &req.profile,
        cookies: None,
        embed_thumbnail: req.embed_thumbnail,
        embed_metadata: req.embed_metadata,
        normalize: req.normalize,
        source_ext,
        noplaylist: !req.playlist,
        outtmpl: "%(title)s.%(ext)s",
        best_format_id,
    })?;

    job.set_state(JobState::Queued);
    job.set_stage(Some("starting".into()));

    let mut paths = ytdlp::download(job.clone(), &req.url, &opts, state.cookies.as_deref()).await?;

    if paths.is_empty() {
        let mut rd = tokio::fs::read_dir(outdir).await.map_err(|e| e.to_string())?;
        while let Ok(Some(e)) = rd.next_entry().await {
            let p = e.path();
            if p.is_file() { paths.push(p); }
        }
    }

    if req.clean_title {
        let title = info.get("title").and_then(|v| v.as_str());
        paths = clean_downloaded_files(outdir, title).await;
    }
    if paths.is_empty() {
        return Err("download reported success but produced no file".into());
    }

    job.set_state(JobState::Verifying);
    job.set_stage(Some("verifying output".into()));
    for p in &paths {
        let p2 = p.clone();
        let v = tokio::task::spawn_blocking(move || verify::verify(&p2))
            .await.map_err(|e| e.to_string())?;
        if let Some(w) = verify::check_generation(&req.profile, &v, source_codec) {
            job.warn(w);
        }
        if !v.ok {
            job.warn(format!("{} failed verification: {:?}",
                             p.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
                             v.diagnostics));
        }
        let bytes = v.size_bytes
            .or_else(|| std::fs::metadata(p).ok().map(|m| m.len()))
            .unwrap_or(0);
        let mut rec = serde_json::json!({
            "name": p.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
            "bytes": bytes,
            "path": p.to_string_lossy(),
            "ok": v.ok, "codec": v.codec, "container": v.container,
            "bitrate_kbps": v.bitrate_kbps, "sample_rate": v.sample_rate,
            "duration_s": v.duration_s, "size_bytes": v.size_bytes,
            "has_cover_art": v.has_cover_art, "has_tags": v.has_tags,
        });
        if let Some(d) = v.diagnostics { rec["diagnostics"] = json!(d); }
        job.add_file(rec);
    }

    if let (Some(dl), true) = (&state.downloads_dir, req.save_to_downloads) {
        for f in job.snapshot().files {
            if let Some(src) = f.get("path").and_then(|v| v.as_str()) {
                let src = PathBuf::from(src);
                if src.is_file() {
                    let dest = dl.join(core::safe_filename(
                        src.file_name().and_then(|s| s.to_str()).unwrap_or("audio"), "audio"));
                    let _ = tokio::fs::copy(&src, &dest).await;
                }
            }
        }
        job.warn(format!("Also copied to the mounted downloads folder: {}", dl.display()));
    }

    let final_state = if job.is_cancelled() { JobState::Cancelled } else { JobState::Done };
    job.set_state(final_state);
    job.set_progress(Some(100.0), None, None);
    job.set_stage(None);
    Ok(())
}

// ── Router ────────────────────────────────────────────────────────────────

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/profiles", get(profiles))
        .route("/api/probe", post(probe))
        .route("/api/jobs", post(create_job).get(list_jobs))
        .route("/api/jobs/:id", get(get_job).delete(delete_job))
        .route("/api/jobs/:id/cancel", post(cancel_job))
        .route("/api/jobs/:id/download", get(download))
        .fallback_service(tower_http::services::ServeDir::new("static"))
        .with_state(state)
}

async fn health(State(s): State<AppState>) -> Json<Value> {
    let version = tokio::process::Command::new("yt-dlp")
        .arg("--version").output().await.ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let ffmpeg = tokio::process::Command::new("ffmpeg")
        .arg("-version").output().await.ok().map(|o| o.status.success()).unwrap_or(false);
    Json(json!({
        "status": "ok",
        "yt_dlp": version,
        "ffprobe": verify::ffprobe_available(),
        "ffmpeg": ffmpeg,
        "cookies": s.cookies.is_some(),
        "downloads_dir": s.downloads_dir.as_ref().map(|p| p.display().to_string()),
        "concurrency": s.concurrency,
        "build": BUILD_MARKER,
    }))
}

async fn profiles() -> Json<Value> {
    let list: Vec<Value> = core::PROFILES.iter().map(|p| json!({
        "key": p.key, "label": p.label, "container": p.container,
        "preferredcodec": p.preferredcodec, "preferredquality": p.preferredquality,
        "reencode": p.reencode, "car_safe": p.car_safe, "blurb": p.blurb,
        "is_copy": p.is_copy(),
    })).collect();
    Json(json!({ "default": core::DEFAULT_PROFILE, "profiles": list }))
}

async fn probe(State(s): State<AppState>, Json(req): Json<ProbeRequest>) -> Response {
    if req.url.is_empty() || req.url.len() > 2048 {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "url must be 1..2048 chars");
    }
    let info = match ytdlp::probe(&req.url, req.playlist, s.cookies.as_deref(), s.probe_timeout).await {
        Ok(v) => v, Err(e) => return err(StatusCode::UNPROCESSABLE_ENTITY, format!("probe failed: {e}")),
    };
    let entries: Vec<&Value> = info.get("entries").and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_else(|| vec![&info]);
    let first = entries[0];
    let cands = core::parse_candidates(first);
    let is_playlist = info.get("entries").is_some();

    let items: Vec<Value> = if is_playlist {
        entries.iter().take(s.playlist_max).map(|e| {
            let ec = if e.get("formats").is_some() { core::parse_candidates(e) } else { vec![] };
            json!({ "id": e.get("id"), "title": e.get("title"),
                    "duration": e.get("duration"),
                    "source": ec.first().map(|c| c.describe()) })
        }).collect()
    } else { vec![] };

    let advice: serde_json::Map<String, Value> = core::PROFILES.iter().map(|p| {
        (p.key.to_string(), json!(core::advise(p.key, &cands)))
    }).collect();
    let estimates: serde_json::Map<String, Value> = core::PROFILES.iter().map(|p| {
        let dur = info.get("duration").and_then(|v| v.as_f64());
        (p.key.to_string(), json!(core::estimate_size_mb(&cands, p.key, dur)))
    }).collect();

    Json(json!({
        "id": info.get("id"), "title": info.get("title"),
        "uploader": info.get("uploader").or_else(|| info.get("channel")),
        "duration": info.get("duration"), "thumbnail": info.get("thumbnail"),
        "playlist": is_playlist,
        "entry_count": if is_playlist { entries.len() } else { 1 },
        "candidates": cands,
        "items": items, "advice": advice, "estimates": estimates,
    })).into_response()
}

async fn create_job(State(s): State<AppState>, Json(req): Json<JobRequest>) -> Response {
    if req.url.is_empty() || req.url.len() > 2048 {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "url must be 1..2048 chars");
    }
    if !core::PROFILE_BY_KEY.contains_key(req.profile.as_str()) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, format!("unknown profile {:?}", req.profile));
    }
    let pending = s.jobs_dir.join("pending");
    let job = s.registry.create(req.url.clone(), req.profile.clone(), pending.to_string_lossy().into());
    let outdir = s.jobs_dir.join(&job.id);
    if let Err(e) = tokio::fs::create_dir_all(&outdir).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let state = s.clone();
    let job_clone = job.clone();
    let outdir_clone = outdir.clone();
    tokio::spawn(async move {
        run_job(state, job_clone, req, outdir_clone).await;
    });
    (StatusCode::ACCEPTED, Json(job.snapshot())).into_response()
}

async fn list_jobs(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "jobs": s.registry.list_snapshots() }))
}

async fn get_job(State(s): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match s.registry.snapshot(&id) {
        Some(snap) => Json(snap).into_response(),
        None => err(StatusCode::NOT_FOUND, "no such job"),
    }
}

async fn cancel_job(State(s): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let Some(job) = s.registry.get(&id) else {
        return err(StatusCode::NOT_FOUND, "no such job");
    };
    job.request_cancel();
    let st = job.state();
    if st.is_terminal() {
        Json(json!({ "cancelled": false, "state": st.as_str(), "reason": "already finished" })).into_response()
    } else {
        Json(json!({ "cancelled": true, "state": st.as_str() })).into_response()
    }
}

async fn download(State(s): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let Some(snap) = s.registry.snapshot(&id) else {
        return err(StatusCode::NOT_FOUND, "no such job");
    };
    if snap.state != "done" || snap.files.is_empty() {
        return err(StatusCode::CONFLICT, format!("job is {} with {} file(s)", snap.state, snap.files.len()));
    }

    if snap.files.len() == 1 {
        let p = PathBuf::from(snap.files[0].get("path").and_then(|v| v.as_str()).unwrap_or(""));
        if !p.is_file() { return err(StatusCode::GONE, "file was reaped"); }
        return match tokio::fs::read(&p).await {
            Ok(bytes) => {
                let fname = core::safe_filename(p.file_name().and_then(|s| s.to_str()).unwrap_or("audio"), "audio");
                ([(header::CONTENT_TYPE, "application/octet-stream"),
                  (header::CONTENT_DISPOSITION, &format!("attachment; filename=\"{}\"", fname))],
                 Body::from(bytes)).into_response()
            }
            Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    // Multi-file: buat ZIP di tempat.
    let zip_path = s.jobs_dir.join(&id).join(format!("{id}.zip"));
    let files: Vec<(String, PathBuf)> = snap.files.iter().filter_map(|f| {
        let path = PathBuf::from(f.get("path")?.as_str()?);
        let name = core::safe_filename(path.file_name()?.to_str()?, "audio");
        path.is_file().then_some((name, path))
    }).collect();
    let zip_path_c = zip_path.clone();
    let make = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let f = std::fs::File::create(&zip_path_c).map_err(|e| e.to_string())?;
        let mut z = zip::ZipWriter::new(f);
        let opts: zip::write::SimpleFileOptions =
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, path) in files {
            z.start_file(name, opts).map_err(|e| e.to_string())?;
            let mut src = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            std::io::copy(&mut src, &mut z).map_err(|e| e.to_string())?;
        }
        z.finish().map_err(|e| e.to_string())?;
        Ok(())
    }).await;
    match make {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }

    match tokio::fs::read(&zip_path).await {
        Ok(bytes) => {
            let fname = format!("audiopull-{}.zip", &id[..id.len().min(8)]);
            ([(header::CONTENT_TYPE, "application/zip"),
              (header::CONTENT_DISPOSITION, &format!("attachment; filename=\"{}\"", fname))],
             Body::from(bytes)).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn delete_job(State(s): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let known = s.registry.forget(&id).is_some();
    let _ = tokio::fs::remove_dir_all(s.jobs_dir.join(&id)).await;
    Json(json!({ "deleted": id, "known": known }))
}

// ── Background reaper ─────────────────────────────────────────────────────

pub async fn reaper_task(state: AppState) {
    let mut interval = tokio::time::interval(Duration::from_secs(300));
    interval.tick().await; // interval fires immediately; skip
    loop {
        interval.tick().await;
        for jid in state.registry.reap(None) {
            let _ = tokio::fs::remove_dir_all(state.jobs_dir.join(&jid)).await;
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collect_paths_from_requested_downloads() {
        let info = json!({
            "requested_downloads": [
                {"filepath": "/tmp/a.mp3"},
                {"filepath": "/tmp/b.mp3"},
            ]
        });
        let paths = collect_paths(&info);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].to_string_lossy(), "/tmp/a.mp3");
    }

    #[test]
    fn collect_paths_walks_entries() {
        let info = json!({
            "entries": [
                {"requested_downloads": [{"filepath": "/tmp/x.mp3"}]},
                {"requested_downloads": [{"filepath": "/tmp/y.mp3"}]},
            ]
        });
        let paths = collect_paths(&info);
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn collect_paths_skips_missing_filepath() {
        let info = json!({ "requested_downloads": [{"filepath": ""}, {}] });
        assert!(collect_paths(&info).is_empty());
    }

    #[test]
    fn is_audio_ext_matches_python_set() {
        for ext in ["mp3", "M4A", "opus", "FLAC", "webm"] {
            assert!(is_audio_ext(Path::new(&format!("x.{ext}"))), "{ext}");
        }
        assert!(!is_audio_ext(Path::new("x.jpg")));
        assert!(!is_audio_ext(Path::new("x.part")));
        assert!(!is_audio_ext(Path::new("x")));
    }
}
