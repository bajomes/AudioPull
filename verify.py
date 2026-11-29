from __future__ import annotations

import json
import shutil
import subprocess
from dataclasses import dataclass, asdict
from pathlib import Path
from typing import Any

FFPROBE = shutil.which("ffprobe") or "ffprobe"


@dataclass
class Verified:
    ok: bool
    codec: str | None = None
    container: str | None = None
    bitrate_kbps: float | None = None
    sample_rate: int | None = None
    duration_s: float | None = None
    size_bytes: int | None = None
    has_cover_art: bool = False
    has_tags: bool = False
    tags: dict[str, str] | None = None
    diagnostics: list[str] | None = None

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


def ffprobe_available() -> bool:
    try:
        subprocess.run([FFPROBE, "-version"], capture_output=True, timeout=15, check=True)
        return True
    except Exception:
        return False


def _first_float(*vals: Any) -> float | None:
    for v in vals:
        if v:
            try:
                return float(v)
            except (TypeError, ValueError):
                continue
    return None


def verify(path: str | Path) -> Verified:
    path = Path(path)
    if not path.is_file():
        return Verified(ok=False, diagnostics=[f"output missing: {path.name}"])
    try:
        r = subprocess.run([FFPROBE, "-v", "error", "-print_format", "json",
                            "-show_format", "-show_streams", str(path)],
                           capture_output=True, text=True, timeout=60, check=True)
        data = json.loads(r.stdout or "{}")
    except subprocess.CalledProcessError as e:
        return Verified(ok=False, size_bytes=path.stat().st_size,
                        diagnostics=[(e.stderr or "").strip() or "ffprobe failed"])
    except Exception as e:
        return Verified(ok=False, size_bytes=path.stat().st_size, diagnostics=[str(e)])

    streams = data.get("streams") or []
    fmt = data.get("format") or {}
    audio = next((s for s in streams if s.get("codec_type") == "audio"), None)
    tags = (audio or {}).get("tags") or fmt.get("tags") or {}
    br = _first_float((audio or {}).get("bit_rate"), fmt.get("bit_rate"))
    dur = _first_float((audio or {}).get("duration"), fmt.get("duration"))
    sr = (audio or {}).get("sample_rate")

    return Verified(
        ok=audio is not None,
        codec=(audio or {}).get("codec_name"),
        container=fmt.get("format_name"),
        bitrate_kbps=br / 1000.0 if br else None,
        sample_rate=int(sr) if sr else None,
        duration_s=dur,
        size_bytes=int(fmt["size"]) if fmt.get("size") else path.stat().st_size,
        has_cover_art=any((s.get("disposition") or {}).get("attached_pic") for s in streams),
        has_tags=bool(tags),
        tags={k: str(v) for k, v in list(tags.items())[:20]} if tags else None,
        diagnostics=None if audio is not None else ["no audio stream in output"],
    )


def _family(codec: str | None) -> str:
    c = (codec or "").lower()
    if c.startswith("opus"): return "opus"
    if c.startswith(("mp4a", "aac")): return "aac"
    if c.startswith("vorbis"): return "vorbis"
    if c.startswith("flac"): return "flac"
    if c.startswith(("mp3", "mp2")): return "mp3"
    return c or "unknown"


def check_generation(profile_key: str, v: Verified, source_codec: str | None) -> str | None:
    from core import PROFILE_BY_KEY
    prof = PROFILE_BY_KEY.get(profile_key)
    if prof is None or prof.reencode or v.codec is None or source_codec is None:
        return None
    got, want = _family(v.codec), _family(source_codec)
    if got == want:
        return None
    return (f"Expected a {want.upper()} stream copy but the file contains {got}. "
            f"yt-dlp re-encoded it; treat this output as one generation down.")
