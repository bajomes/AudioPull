//! Bungkus yt-dlp sebagai subprocess. Ini pengganti `YoutubeDL` library di
//! Python. Sebagai gantinya, kita:
//!   - `--dump-json` untuk probe (format sama dengan `extract_info` Python)
//!   - `--progress-template` untuk streaming progress ke stdout
//!   - `--print after_move:...` untuk capture path final tiap file
//!
//! `--quiet` sengaja di-strip dari args (lihat `download()`): ia bisa
//! menekan output progress template. Noise yang lolos disaring lewat marker.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::core::YdlOptions;
use crate::jobs::{Job, State};

pub const PROGRESS_MARKER: &str = "__AUDIOPULL_PROGRESS__";
pub const PATH_MARKER: &str = "AUDIOPULL_PATH:";

pub fn progress_template() -> String {
    format!(
        "download:{}|%(progress.status)s|%(progress.downloaded_bytes)s|\
         %(progress.total_bytes)s|%(progress.total_bytes_estimate)s|\
         %(progress.speed)s|%(progress.eta)s",
        PROGRESS_MARKER
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProgressUpdate {
    pub status: String,
    pub percent: Option<f64>,
    pub speed: Option<String>,
    pub eta: Option<String>,
}

/// `NA` adalah sentinel yt-dlp untuk nilai tak tersedia. Format angka bisa
/// berupa float atau string; kita terima keduanya.
fn parse_num(s: &str) -> Option<f64> {
    if s.is_empty() || s == "NA" { return None; }
    s.parse::<f64>().ok()
}

pub fn parse_progress_line(line: &str) -> Option<ProgressUpdate> {
    let rest = line.strip_prefix(PROGRESS_MARKER)?;
    let rest = rest.strip_prefix('|')?;
    let parts: Vec<&str> = rest.split('|').collect();
    if parts.len() < 6 { return None; }

    let status = parts[0].to_string();
    let downloaded = parse_num(parts[1]);
    let total = parse_num(parts[2]).or_else(|| parse_num(parts[3]));
    let speed_bps = parse_num(parts[4]);
    let eta_secs = parse_num(parts[5]);

    let percent = match (downloaded, total) {
        (Some(d), Some(t)) if t > 0.0 => Some((d / t) * 100.0),
        _ => None,
    };
    Some(ProgressUpdate {
        status,
        percent,
        speed: speed_bps.map(|s| format!("{:.0} KiB/s", s / 1024.0)),
        eta: eta_secs.map(|e| format!("{:.0}s", e)),
    })
}

/// Probe: `yt-dlp --dump-json` mengeluarkan satu objek JSON yang formatnya
/// identik dengan `extract_info(url, download=False)` di Python.
pub async fn probe(
    url: &str,
    playlist: bool,
    cookies: Option<&str>,
    timeout_s: u64,
) -> Result<Value, String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--dump-json", "--no-warnings", "--no-simulate"]);
    if playlist {
        cmd.arg("--flat-playlist");
    } else {
        cmd.arg("--no-playlist");
    }
    if let Some(c) = cookies { cmd.args(["--cookies", c]); }
    cmd.arg(url);

    let output = tokio::time::timeout(
        Duration::from_secs(timeout_s),
        cmd.output(),
    ).await
        .map_err(|_| format!("probe timed out after {}s", timeout_s))?
        .map_err(|e| format!("spawn yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() { "probe failed".into() } else { stderr });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next()
        .ok_or_else(|| "yt-dlp returned no JSON".to_string())?;
    serde_json::from_str(line).map_err(|e| format!("invalid JSON from yt-dlp: {e}"))
}

/// Jalankan unduhan. `on_progress` dipanggil saat progress line terdeteksi;
/// path final dikembalikan setelah proses selesai.
/// Bangun argumen `yt-dlp` lengkap termasuk URL di akhir. Fungsi murni,
/// dipisah agar bisa dites tanpa menjalankan subprocess.
pub fn build_download_args(
    url: &str,
    opts: &YdlOptions,
    cookies: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = opts.to_cli_args().into_iter()
        .filter(|a| a != "--quiet")
        .collect();
    // --no-download-archive: abaikan config pribadi yang mungkin men-skip URL
    args.push("--no-download-archive".into());
    args.push("--print".into());
    args.push(format!("after_move:{}%(filepath)s", PATH_MARKER));
    // --print might imply --simulate dan/atau --quiet di beberapa versi
    // yt-dlp. Override keduanya SETELAH --print agar pasti berlaku.
    args.push("--no-simulate".into());
    args.push("--no-quiet".into());
    args.push("--progress-template".into());
    args.push(progress_template());
    args.push("--newline".into());
    if let Some(c) = cookies {
        args.push("--cookies".into());
        args.push(c.to_string());
    }
    args.push(url.to_string());
    args
}

pub async fn download(
    job: Arc<Job>,
    url: &str,
    opts: &YdlOptions,
    cookies: Option<&str>,
) -> Result<Vec<PathBuf>, String> {
    let args = build_download_args(url, opts, cookies);

    let mut child = Command::new("yt-dlp")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn yt-dlp: {e}"))?;

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut paths: Vec<PathBuf> = Vec::new();
    // Baca stderr di task terpisah agar tidak deadlock.
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let stderr_task = tokio::spawn(async move {
        let mut s = String::new();
        let mut r = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = r.next_line().await { s.push_str(&l); s.push('\n'); }
        s
    });

    while let Ok(Some(line)) = lines.next_line().await {
        if job.is_cancelled() {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err("cancelled".into());
        }
        if let Some(p) = parse_progress_line(&line) {
            if p.status == "downloading" {
                job.set_state(State::Downloading);
                job.set_progress(p.percent, p.speed, p.eta);
            } else if p.status == "finished" {
                job.set_state(State::Postprocessing);
                job.set_stage(Some("converting".into()));
            }
        } else if let Some(path) = line.strip_prefix(PATH_MARKER) {
            if !path.is_empty() { paths.push(PathBuf::from(path)); }
        }
    }

    let stderr_buf = stderr_task.await.unwrap_or_default();
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if !status.success() {
        let tail = stderr_buf.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev()
            .collect::<Vec<_>>().join(" | ");
        return Err(if tail.is_empty() {
            format!("yt-dlp exited {:?}", status)
        } else { format!("yt-dlp exited {:?}: {}", status, tail) });
    }
    Ok(paths)
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn line(status: &str, dl: &str, tot: &str, tot_est: &str, spd: &str, eta: &str) -> String {
        format!("{}|{}|{}|{}|{}|{}|{}", PROGRESS_MARKER, status, dl, tot, tot_est, spd, eta)
    }

    #[test]
    fn progress_template_contains_marker() {
        assert!(progress_template().contains(PROGRESS_MARKER));
        assert!(progress_template().starts_with("download:"));
    }

    #[test]
    fn parse_progress_full_line() {
        let l = line("downloading", "1000", "2000", "NA", "1024", "5");
        let p = parse_progress_line(&l).unwrap();
        assert_eq!(p.status, "downloading");
        assert!((p.percent.unwrap() - 50.0).abs() < 1e-9);
        assert_eq!(p.speed.as_deref(), Some("1 KiB/s"));
        assert_eq!(p.eta.as_deref(), Some("5s"));
    }

    #[test]
    fn parse_progress_uses_estimate_when_total_na() {
        let l = line("downloading", "500", "NA", "1000", "NA", "NA");
        let p = parse_progress_line(&l).unwrap();
        assert!((p.percent.unwrap() - 50.0).abs() < 1e-9);
        assert!(p.speed.is_none());
        assert!(p.eta.is_none());
    }

    #[test]
    fn parse_progress_finished_has_no_percent() {
        let l = line("finished", "NA", "NA", "NA", "NA", "NA");
        let p = parse_progress_line(&l).unwrap();
        assert_eq!(p.status, "finished");
        assert!(p.percent.is_none());
    }

    #[test]
    fn parse_progress_ignores_non_marker_lines() {
        assert!(parse_progress_line("[download]  42.5%").is_none());
        assert!(parse_progress_line("").is_none());
        assert!(parse_progress_line("__AUDIOPULL_PROGRESS__|too|few").is_none());
    }

    #[test]
    fn build_download_args_places_url_last() {
        let opts = crate::core::build_options(crate::core::BuildOpts {
            outdir: std::path::Path::new("/tmp"),
            profile_key: "mp3-v0",
            cookies: None,
            embed_thumbnail: true,
            embed_metadata: true,
            normalize: false,
            source_ext: None,
            noplaylist: true,
            outtmpl: "%(title)s.%(ext)s",
            best_format_id: None,
        }).unwrap();
        let args = build_download_args("https://example.com/watch?v=X", &opts, None);
        assert_eq!(args.last().unwrap(), "https://example.com/watch?v=X");
        assert!(args.iter().any(|a| a.contains("after_move:")));
        assert!(args.iter().any(|a| a.contains(PROGRESS_MARKER)));
        assert!(args.iter().any(|a| a == "--no-quiet"));
        assert!(args.iter().any(|a| a == "--no-download-archive"));
        assert!(!args.iter().any(|a| a == "--quiet"));
    }

    #[test]
    fn build_download_args_includes_cookies_before_url() {
        let opts = crate::core::build_options(crate::core::BuildOpts {
            outdir: std::path::Path::new("/tmp"),
            profile_key: "mp3-v0",
            cookies: None,
            embed_thumbnail: false, embed_metadata: false, normalize: false,
            source_ext: None, noplaylist: true,
            outtmpl: "%(title)s.%(ext)s", best_format_id: None,
        }).unwrap();
        let args = build_download_args("https://x/v", &opts, Some("/tmp/c.txt"));
        let cookie_idx = args.iter().position(|a| a == "--cookies").unwrap();
        assert_eq!(args[cookie_idx + 1], "/tmp/c.txt");
        assert_eq!(args.last().unwrap(), "https://x/v");
    }

    #[test]
    fn parse_num_handles_na_and_empty() {
        assert_eq!(parse_num("NA"), None);
        assert_eq!(parse_num(""), None);
        assert_eq!(parse_num("123.5"), Some(123.5));
    }
}
