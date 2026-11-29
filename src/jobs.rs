//! Port 1:1 dari jobs.py. State in-memory, bukan I/O.
//!
//! Perbedaan kecil dari Python (sengaja, lebih idiomatis):
//! - `update(**kw)` dipecah jadi setter spesifik (`set_state`, `set_progress`, ...).
//! - `cancel` bool diganti `request_cancel()` / `is_cancelled()`.
//! - `BoundedSemaphore` Python diganti `Mutex<usize>` (semantik sama untuk
//!   `try_acquire` non-blocking; `release` di-clamp alih-alih panik).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TTL_SECONDS: f64 = 30.0 * 60.0;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Queued,
    Downloading,
    Postprocessing,
    Verifying,
    Done,
    Failed,
    Cancelled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Downloading => "downloading",
            State::Postprocessing => "postprocessing",
            State::Verifying => "verifying",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
        }
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub id: String,
    pub url: String,
    pub profile: String,
    pub state: String,
    pub percent: Option<f64>,
    pub speed: Option<String>,
    pub eta: Option<String>,
    pub stage: Option<String>,
    pub files: Vec<Value>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug)]
struct JobInner {
    state: State,
    percent: Option<f64>,
    speed: Option<String>,
    eta: Option<String>,
    stage: Option<String>,
    files: Vec<Value>,
    warnings: Vec<String>,
    error: Option<String>,
    cancel: bool,
    created_at: f64,
    updated_at: f64,
}

#[derive(Debug)]
pub struct Job {
    pub id: String,
    pub url: String,
    pub profile: String,
    pub outdir: String,
    inner: Mutex<JobInner>,
}

impl Job {
    fn new(id: String, url: String, profile: String, outdir: String) -> Self {
        let t = now();
        Self {
            id, url, profile, outdir,
            inner: Mutex::new(JobInner {
                state: State::Queued,
                percent: None, speed: None, eta: None, stage: None,
                files: Vec::new(), warnings: Vec::new(), error: None,
                cancel: false, created_at: t, updated_at: t,
            }),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let g = self.inner.lock().unwrap();
        Snapshot {
            id: self.id.clone(),
            url: self.url.clone(),
            profile: self.profile.clone(),
            state: g.state.as_str().to_string(),
            percent: g.percent,
            speed: g.speed.clone(),
            eta: g.eta.clone(),
            stage: g.stage.clone(),
            files: g.files.clone(),
            warnings: g.warnings.clone(),
            error: g.error.clone(),
            created_at: g.created_at,
            updated_at: g.updated_at,
        }
    }

    pub fn state(&self) -> State { self.inner.lock().unwrap().state }

    pub fn set_state(&self, s: State) {
        let mut g = self.inner.lock().unwrap();
        g.state = s;
        g.updated_at = now();
    }

    pub fn set_progress(&self, percent: Option<f64>, speed: Option<String>, eta: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        g.percent = percent;
        g.speed = speed;
        g.eta = eta;
        g.updated_at = now();
    }

    pub fn set_stage(&self, stage: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        g.stage = stage;
        g.updated_at = now();
    }

    pub fn set_error(&self, err: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        g.error = err;
        g.updated_at = now();
    }

    pub fn warn(&self, msg: impl Into<String>) {
        let msg = msg.into();
        let mut g = self.inner.lock().unwrap();
        if !msg.is_empty() && !g.warnings.contains(&msg) {
            g.warnings.push(msg);
            g.updated_at = now();
        }
    }

    pub fn add_file(&self, rec: Value) {
        let mut g = self.inner.lock().unwrap();
        g.files.push(rec);
        g.updated_at = now();
    }

    pub fn request_cancel(&self) {
        let mut g = self.inner.lock().unwrap();
        g.cancel = true;
        g.updated_at = now();
    }

    pub fn is_cancelled(&self) -> bool { self.inner.lock().unwrap().cancel }
}

// ── Registry ───────────────────────────────────────────────────────────────

pub struct JobRegistry {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    permits: Mutex<usize>,
    max_concurrency: usize,
}

impl JobRegistry {
    pub fn new(concurrency: usize) -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            permits: Mutex::new(0),
            max_concurrency: concurrency.max(1),
        }
    }

    pub fn try_acquire(&self) -> bool {
        let mut p = self.permits.lock().unwrap();
        if *p < self.max_concurrency { *p += 1; true } else { false }
    }

    pub fn release(&self) {
        let mut p = self.permits.lock().unwrap();
        if *p > 0 { *p -= 1; }
    }

    pub fn create(&self, url: String, profile: String, outdir: String) -> Arc<Job> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let job = Arc::new(Job::new(id.clone(), url, profile, outdir));
        self.jobs.lock().unwrap().insert(id, job.clone());
        job
    }

    pub fn get(&self, job_id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().get(job_id).cloned()
    }

    pub fn snapshot(&self, job_id: &str) -> Option<Snapshot> {
        self.get(job_id).map(|j| j.snapshot())
    }

    pub fn list_snapshots(&self) -> Vec<Snapshot> {
        // Ambil referensi dulu, lepas lock registry, baru snapshot per-job.
        let jobs: Vec<Arc<Job>> = self.jobs.lock().unwrap().values().cloned().collect();
        let mut snaps: Vec<Snapshot> = jobs.iter().map(|j| j.snapshot()).collect();
        snaps.sort_by(|a, b|
            b.created_at.partial_cmp(&a.created_at).unwrap_or(std::cmp::Ordering::Equal));
        snaps
    }

    pub fn forget(&self, job_id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().remove(job_id)
    }

    /// Hapus job terminal yang lebih tua dari TTL. Lock order: registry → job,
    /// sama seperti Python; tidak ada jalur job → registry, jadi bebas deadlock.
    pub fn reap(&self, at: Option<f64>) -> Vec<String> {
        let at = at.unwrap_or_else(now);
        let mut g = self.jobs.lock().unwrap();
        let stale: Vec<String> = g.iter()
            .filter(|(_, j)| {
                let inner = j.inner.lock().unwrap();
                inner.state.is_terminal() && at - inner.updated_at > TTL_SECONDS
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &stale { g.remove(id); }
        stale
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fresh() -> JobRegistry { JobRegistry::new(1) }

    #[test]
    fn state_terminal_set() {
        for s in [State::Done, State::Failed, State::Cancelled] {
            assert!(s.is_terminal(), "{:?}", s);
        }
        for s in [State::Queued, State::Downloading, State::Postprocessing, State::Verifying] {
            assert!(!s.is_terminal(), "{:?}", s);
        }
    }

    #[test]
    fn state_as_str_matches_python_values() {
        assert_eq!(State::Queued.as_str(), "queued");
        assert_eq!(State::Downloading.as_str(), "downloading");
        assert_eq!(State::Postprocessing.as_str(), "postprocessing");
        assert_eq!(State::Verifying.as_str(), "verifying");
        assert_eq!(State::Done.as_str(), "done");
        assert_eq!(State::Failed.as_str(), "failed");
        assert_eq!(State::Cancelled.as_str(), "cancelled");
    }

    #[test]
    fn create_starts_queued() {
        let r = fresh();
        let j = r.create("u".into(), "m4a".into(), "/tmp".into());
        assert_eq!(j.state(), State::Queued);
        assert!(!j.is_cancelled());
        let s = j.snapshot();
        assert_eq!(s.state, "queued");
        assert!(s.files.is_empty());
        assert!(s.warnings.is_empty());
        assert!(s.error.is_none());
    }

    #[test]
    fn get_unknown_returns_none() {
        let r = fresh();
        assert!(r.get("nope").is_none());
        assert!(r.snapshot("nope").is_none());
    }

    #[test]
    fn set_state_reflected_in_snapshot() {
        let r = fresh();
        let j = r.create("u".into(), "m4a".into(), "/tmp".into());
        j.set_state(State::Downloading);
        assert_eq!(j.snapshot().state, "downloading");
    }

    #[test]
    fn set_progress_stage_error() {
        let j = Job::new("id".into(), "u".into(), "p".into(), "/tmp".into());
        j.set_progress(Some(42.5), Some("1.2 MiB/s".into()), Some("00:05".into()));
        j.set_stage(Some("postprocess".into()));
        j.set_error(Some("boom".into()));
        let s = j.snapshot();
        assert_eq!(s.percent, Some(42.5));
        assert_eq!(s.speed.as_deref(), Some("1.2 MiB/s"));
        assert_eq!(s.eta.as_deref(), Some("00:05"));
        assert_eq!(s.stage.as_deref(), Some("postprocess"));
        assert_eq!(s.error.as_deref(), Some("boom"));
    }

    #[test]
    fn warn_deduplicates_and_skips_empty() {
        let j = Job::new("id".into(), "u".into(), "p".into(), "/tmp".into());
        j.warn("a");
        j.warn("a");
        j.warn("");
        j.warn("b");
        assert_eq!(j.snapshot().warnings, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn add_file_appends() {
        let j = Job::new("id".into(), "u".into(), "p".into(), "/tmp".into());
        j.add_file(json!({"name": "a.mp3"}));
        j.add_file(json!({"name": "b.mp3"}));
        let files = j.snapshot().files;
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["name"], "a.mp3");
        assert_eq!(files[1]["name"], "b.mp3");
    }

    #[test]
    fn cancel_flag_roundtrip() {
        let j = Job::new("id".into(), "u".into(), "p".into(), "/tmp".into());
        assert!(!j.is_cancelled());
        j.request_cancel();
        assert!(j.is_cancelled());
    }

    #[test]
    fn list_snapshots_sorted_newest_first() {
        let r = fresh();
        let j1 = r.create("u1".into(), "p".into(), "/tmp".into());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let j2 = r.create("u2".into(), "p".into(), "/tmp".into());
        let list = r.list_snapshots();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, j2.id);
        assert_eq!(list[1].id, j1.id);
    }

    #[test]
    fn forget_removes() {
        let r = fresh();
        let j = r.create("u".into(), "p".into(), "/tmp".into());
        assert!(r.forget(&j.id).is_some());
        assert!(r.get(&j.id).is_none());
    }

    #[test]
    fn reap_only_terminal_and_old() {
        let r = fresh();
        let j = r.create("u".into(), "p".into(), "/tmp".into());
        // Belum terminal → tidak dibuang
        assert!(r.reap(Some(now() + TTL_SECONDS + 10.0)).is_empty());
        j.set_state(State::Done);
        // Terminal tapi belum lewat TTL → tidak dibuang
        assert!(r.reap(Some(now())).is_empty());
        // Terminal dan lewat TTL → dibuang
        let reaped = r.reap(Some(now() + TTL_SECONDS + 10.0));
        assert_eq!(reaped, vec![j.id.clone()]);
        assert!(r.get(&j.id).is_none());
    }

    #[test]
    fn try_acquire_respects_max() {
        let r = JobRegistry::new(1);
        assert!(r.try_acquire());
        assert!(!r.try_acquire());
        r.release();
        assert!(r.try_acquire());
    }

    #[test]
    fn release_below_zero_is_clamped() {
        let r = JobRegistry::new(2);
        r.release();
        r.release();
        assert!(r.try_acquire());
        assert!(r.try_acquire());
        assert!(!r.try_acquire());
    }
}
