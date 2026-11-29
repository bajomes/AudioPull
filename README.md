# AudioPull

AudioPull extracts audio from a YouTube link using yt-dlp and saves it to your
local folder at the quality it actually has, not a quality that sounds
impressive. All processing runs inside your own Docker container; no media is
sent to any third-party service.

## Why not "MP3 320kbps"

YouTube's audio source is almost always 128-160 kbit/s. Converting it to MP3
320kbps produces a file about 2.5x larger with no extra fidelity. AudioPull
probes the source first, shows the real codec and bitrate, and warns you when
the requested option cannot improve the result.

The default is M4A stream copy. YouTube's native AAC is remuxed with no
re-encode, so there is no generation loss, and it plays on essentially every
car head unit.

## Quick start

    docker compose up --build -d

Open http://127.0.0.1:8001 (the port is bound to localhost). Results are
written to ./downloads on the host and can also be downloaded from the browser
as a single file or a ZIP.

For private or age-restricted videos, place a cookies.txt (Netscape format) in
the repository root. It is mounted read-only to /secrets/cookies.txt and is
listed in .gitignore.

## Output verification

The same principle as PhotoLUT: never trust the pipeline, verify the output.
Every file is probed with ffprobe after it finishes, and the UI reports the
codec, bitrate, sample rate, cover art, and tags that are actually present. If
a stream-copy profile was silently re-encoded by yt-dlp, AudioPull flags it as
a warning instead of staying quiet.

## Limits

- Up to 50 entries per playlist (AUDIO_PULL_PLAYLIST_MAX).
- One download at a time by default; AUDIO_PULL_CONCURRENCY=2 for two.
- YouTube changes its extractor periodically. When downloads start failing,
  rebuild the image to pick up the latest yt-dlp: docker compose up --build -d

## Development

    python -m venv .venv && source .venv/bin/activate
    pip install -r requirements.txt pytest
    pytest -q

The unit tests need neither network access nor yt-dlp. They cover format
ranking, the quality matrix, the warning messages, filename normalisation, and
the generation-loss checker.

## Scope

This tool is intended for personal use of content you own or are permitted to
download. Downloading from YouTube violates that platform's Terms of Service;
responsibility for its use rests with you.

## License

MIT. See LICENSE.
