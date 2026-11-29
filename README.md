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
