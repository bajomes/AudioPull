from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Sequence

CODEC_EFFICIENCY = {"opus": 1.6, "aac": 1.3, "mp4a": 1.3, "vorbis": 1.2,
                    "mp3": 1.0, "flac": 99.0}


@dataclass(frozen=True)
class QualityProfile:
    key: str
    label: str
    container: str
    preferredcodec: str | None
    preferredquality: str | None
    reencode: bool
    car_safe: bool
    blurb: str

    @property
    def is_copy(self) -> bool:
        return not self.reencode


PROFILES: tuple[QualityProfile, ...] = (
    QualityProfile("m4a", "M4A / AAC — stream copy", "m4a", None, None, False, True,
                   "YouTube's native AAC stream remuxed to .m4a with no re-encode. "
                   "No generation loss, plays on essentially every head unit. Best default for a car."),
    QualityProfile("original", "Original stream (no re-encode)", "auto", None, None, False, False,
                   "Bit-for-bit copy of whatever YouTube served, usually Opus in .webm. "
                   "Highest fidelity, but many car head units cannot play it."),
    QualityProfile("mp3-v0", "MP3 VBR V0 (~245 kbit/s)", "mp3", "mp3", "0", True, True,
                   "LAME V0. Subjectively transparent for nearly every listener at ~40% of the "
                   "size of CBR 320. Costs one transcode generation."),
    QualityProfile("mp3-320", "MP3 CBR 320 kbit/s", "mp3", "mp3", "320", True, True,
                   "Honest CBR 320k. Re-encoded from a ~128-160 kbit/s source, so the extra bytes "
                   "buy compatibility, not fidelity."),
    QualityProfile("opus", "Opus 160 kbit/s", "ogg", "opus", "160", True, False,
                   "Best quality per bit here. Poor car and older-hardware support."),
    QualityProfile("flac", "FLAC (lossless container)", "flac", "flac", None, True, False,
                   "Wraps the decoded audio losslessly. Recovers nothing YouTube already discarded; "
                   "5-10x larger than MP3 V0."),
)
PROFILE_BY_KEY = {p.key: p for p in PROFILES}
DEFAULT_PROFILE = "m4a"
THUMB_CAPABLE = {"mp3", "m4a", "flac", "opus", "ogg", "mkv"}
_VBR_TABLE = {"0": 245.0, "1": 225.0, "2": 190.0, "3": 175.0, "4": 165.0, "5": 130.0}


@dataclass
class AudioCandidate:
    format_id: str
    ext: str
    acodec: str | None
    abr: float | None
    asr: int | None
    filesize: int | None
    format_note: str | None
    language: str | None
    protocol: str | None
    is_original: bool = False

    @property
    def codec_family(self) -> str:
        c = (self.acodec or "").lower()
        if c.startswith("opus"): return "opus"
        if c.startswith(("mp4a", "aac")): return "aac"
        if c.startswith("vorbis"): return "vorbis"
        if c.startswith("flac"): return "flac"
        if c.startswith(("mp3", "mp2")): return "mp3"
        return c or "unknown"

    @property
    def quality_score(self) -> float:
        if self.codec_family == "flac":
            return float("inf")
        return (self.abr or 0.0) * CODEC_EFFICIENCY.get(self.codec_family, 1.0)

    @property
    def sort_key(self) -> tuple:
        return (self.quality_score, self.abr or 0.0, self.asr or 0, self.filesize or 0)

    def describe(self) -> str:
        b = []
        if self.acodec: b.append(self.acodec)
        if self.abr: b.append(f"{self.abr:.0f} kbit/s")
        if self.asr: b.append(f"{self.asr / 1000:.1f} kHz")
        if self.format_note: b.append(str(self.format_note))
        return " · ".join(b) or self.ext


@dataclass
class Advice:
    level: str
    text: str


def parse_candidates(info: dict[str, Any]) -> list[AudioCandidate]:
    out: list[AudioCandidate] = []
    for f in info.get("formats") or ():
        if not isinstance(f, dict):
            continue
        vcodec = (f.get("vcodec") or "none").lower()
        acodec = f.get("acodec")
        if vcodec != "none" or not acodec or acodec.lower() == "none":
            continue
        abr = f.get("abr") or f.get("tbr")
        out.append(AudioCandidate(
            format_id=str(f.get("format_id") or ""), ext=str(f.get("ext") or ""),
            acodec=str(acodec), abr=float(abr) if abr else None,
            asr=int(f["asr"]) if f.get("asr") else None,
            filesize=(int(f["filesize"]) if f.get("filesize")
                      else int(f["filesize_approx"]) if f.get("filesize_approx") else None),
            format_note=f.get("format_note"), language=f.get("language"),
            protocol=f.get("protocol")))
    out.sort(key=lambda c: c.sort_key, reverse=True)
    if out:
        out[0].is_original = True
    return out


def best_candidate(c: Sequence[AudioCandidate]) -> AudioCandidate | None:
    return c[0] if c else None


def aac_candidate(c: Sequence[AudioCandidate]) -> AudioCandidate | None:
    a = [x for x in c if x.codec_family == "aac"]
    return a[0] if a else None


def advise(profile_key: str, cands: Sequence[AudioCandidate]) -> list[Advice]:
    prof = PROFILE_BY_KEY.get(profile_key)
    best = best_candidate(cands)
    if prof is None:
        return [Advice("warn", f"Unknown quality profile {profile_key!r}.")]
    if best is None:
        return [Advice("warn", "No audio-only streams were reported for this URL.")]

    out: list[Advice] = []
    src_kbps = best.abr or 0.0
    src_codec = best.codec_family

    if prof.key == "m4a":
        if aac_candidate(cands) is None:
            out.append(Advice("warn", "This URL has no AAC stream, so M4A stream-copy is unavailable. "
                                      "AudioPull will transcode instead, which costs a generation."))
        else:
            out.append(Advice("ok", "Direct AAC copy into .m4a. No re-encode, no generation loss."))
    if prof.key == "original":
        out.append(Advice("ok", f"Stream copy of {best.describe()}. Container will be "
                                f"{best.ext or 'webm'}; check your player supports it."))
        if (best.ext or "").lower() == "webm":
            out.append(Advice("warn", "Opus audio in .webm cannot embed cover art (FFmpeg/mutagen "
                                      "limitation). Use the M4A profile if you need cover art for "
                                      "your car library."))
    if prof.key == "mp3-320" and src_kbps and src_kbps < 200:
        out.append(Advice("warn", f"Source audio is {src_kbps:.0f} kbit/s {src_codec.upper()}. A 320 kbit/s "
                                  f"MP3 is re-encoded from that, so it will be larger without being "
                                  f"better. MP3 VBR V0 sounds the same at ~40% of the size."))
    if prof.key == "mp3-v0" and src_codec == "mp3":
        out.append(Advice("warn", "The source is already MP3. Re-encoding to MP3 V0 adds generation "
                                  "loss for no benefit — pick 'Original stream' instead."))
    if prof.key == "flac":
        out.append(Advice("warn", "FLAC here is a lossless container around a lossy source. It preserves "
                                  "exactly what YouTube served and nothing more, at several times the size."))
    if prof.key == "opus":
        out.append(Advice("info", "Opus is excellent on a phone or desktop, poor on car head units."))
        out.append(Advice("info", "Cover art is skipped for Opus; metadata tags are still embedded."))
    out.append(Advice("info", "Re-encodes with FFmpeg, so it costs CPU time." if prof.reencode
                      else "Stream copy: fast, no CPU cost, no quality change."))
    return out


def estimate_size_mb(cands: Sequence[AudioCandidate], profile_key: str,
                     duration: float | None) -> float | None:
    best = best_candidate(cands)
    prof = PROFILE_BY_KEY.get(profile_key)
    if best is None or prof is None:
        return None
    if prof.key == "m4a":
        cand = aac_candidate(cands) or best
        if cand.filesize:
            return cand.filesize / (1024 * 1024)
    if prof.key == "original" and best.filesize:
        return best.filesize / (1024 * 1024)
    if duration and prof.preferredquality:
        q = prof.preferredquality
        kbps = float(q) if q.isdigit() and int(q) >= 10 else _VBR_TABLE.get(q, 245.0)
        return duration * kbps * 1000 / 8 / (1024 * 1024)
    if duration and prof.key == "flac":
        return duration * 900 * 1000 / 8 / (1024 * 1024)
    return None


def resolved_container(profile_key: str, source_ext: str | None = None) -> str:
    prof = PROFILE_BY_KEY[profile_key]
    if prof.container != "auto":
        return prof.container
    return (source_ext or "").lstrip(".") or "webm"


def build_postprocessors(profile_key: str, *, embed_thumbnail: bool = True,
                         embed_metadata: bool = True, normalize: bool = False,
                         source_ext: str | None = None) -> list[dict]:
    prof = PROFILE_BY_KEY[profile_key]
    pps: list[dict] = []
    if prof.preferredcodec:
        pps.append({"key": "FFmpegExtractAudio",
                    "preferredcodec": prof.preferredcodec,
                    "preferredquality": prof.preferredquality})
    container = resolved_container(profile_key, source_ext)
    if embed_thumbnail and container in THUMB_CAPABLE and profile_key != "opus":
        pps.append({"key": "FFmpegThumbnailsConvertor", "format": "jpg"})
        pps.append({"key": "EmbedThumbnail", "already_have_thumbnail": False})
    if embed_metadata:
        pps.append({"key": "FFmpegMetadata", "add_metadata": True, "add_chapters": False})
    return pps


def postprocessor_args(normalize: bool) -> dict:
    if not normalize:
        return {}
    return {"extractaudio": ["-af", "loudnorm=I=-16:TP=-1.5:LRA=11"]}


def format_selector(profile_key: str, best_format_id: str | None = None) -> str:
    if profile_key == "m4a":
        return "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best"
    if profile_key == "original":
        if best_format_id:
            return f"{best_format_id}/bestaudio/best"
        return "bestaudio[ext=webm]/bestaudio/best"
    return "bestaudio/best"


def build_opts(*, outdir: str | Path, profile_key: str, cookies: str | None,
               embed_thumbnail: bool, embed_metadata: bool, normalize: bool,
               source_ext: str | None = None, noplaylist: bool = True,
               outtmpl: str = "%(title)s.%(ext)s",
               best_format_id: str | None = None,
               progress: Callable[[dict], None] | None = None,
               pp_progress: Callable[[dict], None] | None = None) -> dict:
    if profile_key not in PROFILE_BY_KEY:
        raise ValueError(f"unknown profile {profile_key!r}")
    outdir = Path(outdir)
    outdir.mkdir(parents=True, exist_ok=True)
    opts: dict[str, Any] = {
        "format": format_selector(profile_key, best_format_id),
        "paths": {"home": str(outdir)},
        "outtmpl": {"default": outtmpl},
        "postprocessors": build_postprocessors(profile_key, embed_thumbnail=embed_thumbnail,
                                              embed_metadata=embed_metadata,
                                              normalize=normalize, source_ext=source_ext),
        "noplaylist": noplaylist,
        "quiet": True,
        "no_warnings": True,
        "writethumbnail": bool(embed_thumbnail),
        "restrictfilenames": False,
        "windowsfilenames": True,
        "retries": 5,
        "fragment_retries": 5,
        "concurrent_fragment_downloads": 4,
        "nopostoverwrites": False,
        "overwrites": True,
    }
    pa = postprocessor_args(normalize)
    if pa:
        opts["postprocessor_args"] = pa
    if cookies:
        opts["cookiefile"] = cookies
    if progress:
        opts["progress_hooks"] = [progress]
    if pp_progress:
        opts["postprocessor_hooks"] = [pp_progress]
    return opts


NOISE_WORDS = {
    "official", "video", "audio", "mv", "hd", "hq", "4k", "8k", "uhd", "sd",
    "remaster", "remastered", "remastering", "lyric", "lyrics", "visualizer",
    "visualiser", "explicit", "hdver", "hdversion", "hqversion",
    "kbps", "320", "256", "192", "128", "flac", "mp3", "m4a", "aac", "opus",
}

NOISE_PHRASES = (
    r"music\s+video", r"official\s+video", r"official\s+audio", r"official\s+mv",
    r"official\s+lyrics?\s+video", r"lyrics?\s+video", r"lyric\s+video",
    r"hd\s+video", r"hq\s+video", r"full\s+video", r"official\s+hd\s+video",
)

OPEN_B = r"[\(\[\{（［｛]"
CLOSE_B = r"[\)\]\}）］｝]"
SEP = r"[|｜⧸/\-–—_:•·]"


def _norm_token(w: str) -> str:
    return re.sub(r"[^a-z0-9]", "", w.lower())


def _is_noise_word(w: str) -> bool:
    n = _norm_token(w)
    if not n:
        return False
    return n in NOISE_WORDS or bool(re.fullmatch(r"\d{3,4}(?:kbps)?", n))


def _is_all_noise(text: str) -> bool:
    tokens = [w for w in re.split(r"\s+", text or "") if re.search(r"[a-z0-9]", w.lower())]
    return bool(tokens) and all(_is_noise_word(t) for t in tokens)


def _has_unbalanced_bracket(text: str) -> bool:
    return bool(re.search(OPEN_B, text)) and not bool(re.search(CLOSE_B, text))


def clean_title(title: str) -> str:
    if not title:
        return title
    original = title
    cleaned = title

    def bracket_sub(m):
        return "" if _is_all_noise(m.group(1)) else m.group(0)

    for _ in range(3):
        cleaned = re.sub(rf"{OPEN_B}\s*([^()\[\]{{}}（）［］｛｝]*?)\s*{CLOSE_B}",
                         bracket_sub, cleaned)
        for ph in NOISE_PHRASES:
            cleaned = re.sub(rf"\b{ph}\b", " ", cleaned, flags=re.IGNORECASE)
        cleaned = re.sub(r"\s+", " ", cleaned).strip()

    parts = re.split(rf"(\s*{SEP}\s*)", cleaned)
    contents = [(i, p) for i, p in enumerate(parts) if i % 2 == 0]
    keep_upto = len(contents)
    for idx in range(len(contents) - 1, 0, -1):
        if _is_all_noise(contents[idx][1]):
            keep_upto = idx
        else:
            break
    if keep_upto < len(contents):
        kept = [c[1].strip() for c in contents[:keep_upto] if c[1].strip()]
        if kept:
            cleaned = " - ".join(kept)

    words = cleaned.split()
    while len(words) > 1 and _is_noise_word(words[-1]) and not _has_unbalanced_bracket(" ".join(words)):
        words.pop()
    cleaned = " ".join(words)

    cleaned = re.sub(rf"{OPEN_B}\s*{CLOSE_B}", " ", cleaned)
    cleaned = re.sub(rf"\s+({SEP})", r" \1", cleaned)
    cleaned = re.sub(rf"({SEP})\s+", r"\1 ", cleaned)
    cleaned = re.sub(rf"^\s*{SEP}\s*", "", cleaned)
    cleaned = re.sub(rf"\s*{SEP}\s*$", "", cleaned)
    cleaned = re.sub(r"\s+", " ", cleaned).strip()
    return cleaned or original


_UNSAFE = re.compile(r'[<>:"/\\|?*\x00-\x1f]')


def safe_filename(name: str, fallback: str = "audio") -> str:
    name = _UNSAFE.sub("_", name or "").strip().rstrip(".")
    name = re.sub(r"\s+", " ", name)[:180].strip()
    return name or fallback
