# Changelog

All notable changes to AudioPull.

## [0.1.0] — Rust rewrite

Complete rewrite of the backend from Python (FastAPI) to Rust (axum + tokio).
The Python implementation was removed; `yt-dlp` and `ffmpeg` remain external
subprocesses and are the only dependencies that need updating when YouTube
changes its API.

### Added
- Rust backend: `app.rs` (HTTP), `core.rs` (quality logic), `jobs.rs` (state),
  `verify.rs` (ffprobe wrapper), `ytdlp.rs` (subprocess), `main.rs`.
- Six quality profiles with per-profile advice: `m4a`, `original`, `mp3-v0`,
  `mp3-320`, `opus`, `flac`.
- Cover art and metadata embedding (verified via `attached_pic=1`).
- Job queue with cancellation and 30-minute TTL reaper.
- 81 unit tests + 8 HTTP integration tests.
- Multi-stage Docker image bundling `yt-dlp`, `deno`, and `ffmpeg`.
- GitHub Actions CI: `cargo test` + container build with health smoke test.

### Changed
- Progress reporting reads `--progress-template` output instead of Python
  progress hooks.
- File paths captured via `--print after_move:` instead of
  `requested_downloads[].filepath`.
- HTTP routing moved from FastAPI decorators to axum `Router`.

### Removed
- `app.py`, `core.py`, `jobs.py`, `verify.py`, `requirements.txt`,
  `pytest.ini`, Python-based Dockerfile.
- `pytest` test suite (replaced by `cargo test`).

### Verified
- E2E against a real YouTube URL: job completes with `state: done`,
  `has_cover_art: true`, `has_tags: true`, `attached_pic=1`.
- Docker image runs standalone with `yt-dlp 2026.11.23`, `deno 2.9.8`,
  `ffmpeg 5.1.9`.
