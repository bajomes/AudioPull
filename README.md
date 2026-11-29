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
bash

docker compose up -d --build
# or
docker build -t audiopull:rust .
docker run --rm -p 8000:8000 audiopull:rust

The image bundles yt-dlp, deno, and ffmpeg so the container is
self-contained.
Environment variables
Variable	Default	Description
AUDIO_PULL_BIND	127.0.0.1:8000	Bind address
AUDIO_PULL_JOBS	$TMPDIR/audiopull-jobs	Job working directory
AUDIO_PULL_DOWNLOADS	(empty)	Optional folder for a copy of each final file
AUDIO_PULL_CONCURRENCY	1	Parallel jobs (max 2)
AUDIO_PULL_PLAYLIST_MAX	50	Maximum playlist entries
AUDIO_PULL_PROBE_TIMEOUT	45	Probe timeout in seconds
YOUTUBE_COOKIES	(empty)	Path to cookies.txt for restricted videos
Quality profiles
Key	Format	Re-encode	Use case
m4a (default)	AAC stream copy	no	Plays on virtually every car head unit
original	Native (Opus/AAC)	no	Highest source fidelity, limited player support
mp3-v0	MP3 VBR ~245 kbps	yes	Subjectively transparent, saves space
mp3-320	MP3 CBR 320 kbps	yes	Maximum compatibility
opus	Opus 160 kbps	yes	Best quality per bit, poor car support
flac	FLAC (lossless container)	yes	Archival; 3-5x MP3 V0 size
API
Method	Path	Purpose
GET	/api/health	Status, dependency versions, build marker
GET	/api/profiles	Quality profiles
POST	/api/probe	Metadata, audio candidates, per-profile advice
POST	/api/jobs	Create a download job (202 Accepted)
GET	/api/jobs	List all jobs (newest first)
GET	/api/jobs/{id}	Job snapshot
POST	/api/jobs/{id}/cancel	Request cancellation
GET	/api/jobs/{id}/download	Download the file (single file or ZIP)
DELETE	/api/jobs/{id}	Delete job and its files
Testing
bash

cargo test                    # 81 unit + 8 HTTP integration tests
cargo test --test http        # integration only

Disclaimer

This tool violates YouTube's Terms of Service. Use it for personal use
with content you have the right to download. No warranty; use at your
own risk.
