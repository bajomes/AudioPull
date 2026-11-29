# AudioPull

Local YouTube audio extractor with explicit quality profiles. Rust backend,
with `yt-dlp` and `ffmpeg` as subprocesses.

## Architecture

AudioPull is a Rust service that orchestrates two well-maintained tools:

- **`yt-dlp`** handles YouTube extraction, format selection, and download.
- **`ffmpeg`** handles audio transcoding and metadata embedding.

The Rust layer owns the HTTP API, job queue, quality-profile logic, title
cleaning, and output verification. It does not reimplement YouTube
extraction — that would mean maintaining a moving target against a
changing private API, which is exactly the problem `yt-dlp` exists to
solve. `yt-dlp` remains the sole dependency that needs updating when
YouTube changes; the Rust code does not.

## Prerequisites

- `yt-dlp` in `$PATH`
- `ffmpeg` and `ffprobe` in `$PATH`
- `deno` for YouTube JS challenges (required since yt-dlp 2025+)
- Rust 1.75+ to build from source

## Build and run

```bash
cargo build --release
AUDIO_PULL_BIND=127.0.0.1:8000 ./target/release/audiopull

Docker

With compose:
bash

docker compose up -d --build

Without compose:
bash

docker build -t audiopull:rust .
docker run --rm -p 8000:8000 audiopull:rust

The image bundles yt-dlp, deno, and ffmpeg so the container is
self-contained.
Environment variables

    AUDIO_PULL_BIND — bind address, default 127.0.0.1:8000.

    AUDIO_PULL_JOBS — job working directory, default $TMPDIR/audiopull-jobs.

    AUDIO_PULL_DOWNLOADS — optional folder for a copy of each final file; empty by default.

    AUDIO_PULL_CONCURRENCY — parallel jobs, default 1 (maximum 2).

    AUDIO_PULL_PLAYLIST_MAX — maximum playlist entries, default 50.

    AUDIO_PULL_PROBE_TIMEOUT — probe timeout in seconds, default 45.

    YOUTUBE_COOKIES — path to cookies.txt for restricted videos; empty by default.

Quality profiles

The default is m4a because it plays on virtually every car head unit
with no re-encoding.

    m4a — AAC stream copy, no re-encode. Plays on virtually every car head unit.

    original — Native stream (Opus/AAC), no re-encode. Highest source fidelity, limited player support.

    mp3-v0 — MP3 VBR ~245 kbps, re-encoded. Subjectively transparent, saves space.

    mp3-320 — MP3 CBR 320 kbps, re-encoded. Maximum compatibility.

    opus — Opus 160 kbps, re-encoded. Best quality per bit, poor car support.

    flac — FLAC lossless container, re-encoded. Archival; 3-5x MP3 V0 size.

API

    GET /api/health — status, dependency versions, build marker.

    GET /api/profiles — quality profiles.

    POST /api/probe — metadata, audio candidates, per-profile advice.

    POST /api/jobs — create a download job (202 Accepted).

    GET /api/jobs — list all jobs, newest first.

    GET /api/jobs/{id} — job snapshot.

    POST /api/jobs/{id}/cancel — request cancellation.

    GET /api/jobs/{id}/download — download the file (single file or ZIP).

    DELETE /api/jobs/{id} — delete job and its files.

Testing
bash

cargo test                # all tests
cargo test --test http    # integration only

The suite is 81 unit tests plus 8 HTTP integration tests.
Disclaimer

This tool violates YouTube's Terms of Service. Use it for personal use
with content you have the right to download. No warranty; use at your
own risk.
