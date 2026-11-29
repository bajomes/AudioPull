# AudioPull

Local YouTube audio extractor with explicit quality profiles. Rust backend,
with `yt-dlp` and `ffmpeg` as subprocesses.

## Architecture

AudioPull is a Rust service that orchestrates two well-maintained tools:

- `yt-dlp` handles YouTube extraction, format selection, and download.
- `ffmpeg` handles audio transcoding and metadata embedding.

The Rust layer owns the HTTP API, job queue, quality-profile logic, title
cleaning, and output verification. It does not reimplement YouTube
extraction — that would mean maintaining a moving target against a
changing private API, which is exactly the problem `yt-dlp` exists to
solve.

## Prerequisites

- `yt-dlp` in PATH
- `ffmpeg` and `ffprobe` in PATH
- `deno` for YouTube JS challenges (required since yt-dlp 2025+)
- Rust 1.75+ to build from source

## Build and run

    cargo build --release
    AUDIO_PULL_BIND=127.0.0.1:8000 ./target/release/audiopull

## Docker

With compose:

    docker compose up -d --build

Without compose:

    docker build -t audiopull:rust .
    docker run --rm -p 8000:8000 audiopull:rust

The image bundles `yt-dlp`, `deno`, and `ffmpeg`.

## Environment variables

- `AUDIO_PULL_BIND` — bind address, default `127.0.0.1:8000`.
- `AUDIO_PULL_JOBS` — job working directory.
- `AUDIO_PULL_DOWNLOADS` — optional folder for a copy of each final file.
- `AUDIO_PULL_CONCURRENCY` — parallel jobs, default 1 (max 2).
- `AUDIO_PULL_PLAYLIST_MAX` — maximum playlist entries, default 50.
- `AUDIO_PULL_PROBE_TIMEOUT` — probe timeout in seconds, default 45.
- `YOUTUBE_COOKIES` — path to cookies.txt for restricted videos.

## Quality profiles

The default is `m4a` because it plays on virtually every car head unit
with no re-encoding.

- `m4a` — AAC stream copy, no re-encode. Plays on virtually every car head unit.
- `original` — Native stream (Opus/AAC), no re-encode. Highest source fidelity.
- `mp3-v0` — MP3 VBR ~245 kbps, re-encoded. Subjectively transparent.
- `mp3-320` — MP3 CBR 320 kbps, re-encoded. Maximum compatibility.
- `opus` — Opus 160 kbps, re-encoded. Best quality per bit.
- `flac` — FLAC lossless container, re-encoded. Archival.

## API

- `GET /api/health` — status, dependency versions.
- `GET /api/profiles` — quality profiles.
- `POST /api/probe` — metadata, audio candidates, per-profile advice.
- `POST /api/jobs` — create a download job (202 Accepted).
- `GET /api/jobs` — list all jobs, newest first.
- `GET /api/jobs/{id}` — job snapshot.
- `POST /api/jobs/{id}/cancel` — request cancellation.
- `GET /api/jobs/{id}/download` — download the file.
- `DELETE /api/jobs/{id}` — delete job and files.

## Testing

    cargo test
    cargo test --test http

## Disclaimer

This tool violates YouTube's Terms of Service. Use it for personal use
with content you have the right to download. No warranty.
