from __future__ import annotations

import logging
import os
import glob
import shutil
import tempfile
import threading
import time
import zipfile
from contextlib import asynccontextmanager
from dataclasses import asdict
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException
from fastapi.responses import FileResponse, JSONResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field

import core
import jobs as jobs_mod
import verify
from jobs import State

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s - %(name)s - %(levelname)s - %(message)s",
    handlers=[logging.StreamHandler()]
)
log = logging.getLogger("audiopull")

JOBS_DIR = Path(os.environ.get("AUDIO_PULL_JOBS", Path(tempfile.gettempdir()) / "audiopull-jobs"))
_downloads = os.environ.get("AUDIO_PULL_DOWNLOADS", "").strip()
DOWNLOADS_DIR = Path(_downloads) if _downloads else None
COOKIES = os.environ.get("YOUTUBE_COOKIES", "").strip() or None
CONCURRENCY = max(1, min(2, int(os.environ.get("AUDIO_PULL_CONCURRENCY", "1"))))
PLAYLIST_MAX = int(os.environ.get("AUDIO_PULL_PLAYLIST_MAX", "50"))
PROBE_TIMEOUT = int(os.environ.get("AUDIO_PULL_PROBE_TIMEOUT", "45"))

JOBS_DIR.mkdir(parents=True, exist_ok=True)
if DOWNLOADS_DIR:
    DOWNLOADS_DIR.mkdir(parents=True, exist_ok=True)

registry = jobs_mod.JobRegistry(CONCURRENCY)


class Cancelled(Exception):
    pass


class ProbeRequest(BaseModel):
    url: str = Field(min_length=1, max_length=2048)
    playlist: bool = False


class JobRequest(BaseModel):
    url: str = Field(min_length=1, max_length=2048)
    profile: str = core.DEFAULT_PROFILE
    playlist: bool = False
    embed_thumbnail: bool = True
    embed_metadata: bool = True
    normalize: bool = False
    save_to_downloads: bool = False
    clean_title: bool = True


def _ytdl():
    try:
        from yt_dlp import YoutubeDL
    except ImportError as e:
        raise HTTPException(503, f"yt-dlp is not installed: {e}") from e
    return YoutubeDL


def _probe_info(url: str, playlist: bool) -> dict[str, Any]:
    YoutubeDL = _ytdl()
    opts: dict[str, Any] = {
        "quiet": True, "no_warnings": True, "skip_download": True,
        "noplaylist": not playlist,
        "extract_flat": "in_playlist" if playlist else False,
        "socket_timeout": PROBE_TIMEOUT,
    }
    if COOKIES:
        opts["cookiefile"] = COOKIES
    try:
        with YoutubeDL(opts) as ydl:
            info = ydl.extract_info(url, download=False)
    except Exception as e:
        raise HTTPException(422, f"probe failed: {type(e).__name__}: {e}") from e
    if not isinstance(info, dict):
        raise HTTPException(422, "extractor returned no usable info")
    return info


def _entries(info: dict[str, Any]) -> list[dict[str, Any]]:
    if info.get("entries"):
        return [e for e in info["entries"] if isinstance(e, dict)]
    return [info]


def _collect_paths(info: Any) -> list[Path]:
    out: list[Path] = []
    if not isinstance(info, dict):
        return out
    for rd in info.get("requested_downloads") or ():
        fp = (rd or {}).get("filepath") if isinstance(rd, dict) else None
        if fp:
            out.append(Path(fp))
    for e in info.get("entries") or ():
        out.extend(_collect_paths(e))
    return out


def _clean_downloaded_files(outdir: Path, video_title: str | None = None) -> list[Path]:
    """Scan outdir for audio files, clean their titles, and rename them.
    
    Returns list of final file paths after renaming.
    """
    log.info(f"Starting title cleanup in {outdir}")
    audio_exts = {".m4a", ".mp3", ".webm", ".opus", ".flac", ".ogg", ".mkv", ".mka"}
    files = [p for p in outdir.iterdir() if p.is_file() and p.suffix.lower() in audio_exts]
    log.info(f"Found {len(files)} audio file(s)")
    
    result_paths = []
    for p in files:
        log.info(f"Processing: {p.name}")
        
        title = None
        try:
            import subprocess, json
            r = subprocess.run(
                ["ffprobe", "-v", "error", "-show_entries", "format_tags=title",
                 "-of", "json", str(p)],
                capture_output=True, text=True, timeout=10)
            data = json.loads(r.stdout)
            tags = (data.get("format") or {}).get("tags") or {}
            title = tags.get("title")
            if title:
                log.info(f"Extracted title from metadata: '{title}'")
        except Exception as e:
            log.warning(f"Failed to extract title from metadata: {e}")
        
        if not title:
            title = video_title or p.stem
            log.info(f"Using fallback title: '{title}'")
        
        clean = core.clean_title(title)
        new_name = core.safe_filename(clean) + p.suffix
        new_path = p.parent / new_name
        
        log.info(f"Clean: '{title}' -> '{clean}'")
        log.info(f"Rename: {p.name} -> {new_name}")
        
        if new_path != p:
            try:
                if new_path.exists():
                    log.warning(f"Target {new_name} already exists, will overwrite")
                    new_path.unlink()
                p.rename(new_path)
                log.info(f"Successfully renamed to {new_name}")
                result_paths.append(new_path)
            except OSError as e:
                log.error(f"Failed to rename {p} to {new_path}: {e}")
                result_paths.append(p)
        else:
            log.info(f"Name already clean: {p.name}")
            result_paths.append(p)
    
    log.info(f"Title cleanup complete. {len(result_paths)} file(s) processed.")
    return result_paths


def _progress_hook(job: jobs_mod.Job):
    def hook(d: dict) -> None:
        if job.cancel:
            raise Cancelled()
        st = d.get("status")
        title = (d.get("info_dict") or {}).get("title") or job.stage
        if st == "downloading":
            tot = d.get("total_bytes") or d.get("total_bytes_estimate")
            got = d.get("downloaded_bytes") or 0
            pct = (got / tot * 100.0) if tot else None
            spd, eta = d.get("speed"), d.get("eta")
            job.update(state=State.DOWNLOADING, percent=pct, stage=title,
                       speed=f"{spd / 1024:.0f} KiB/s" if spd else None,
                       eta=f"{eta}s" if eta is not None else None)
        elif st == "finished":
            job.update(state=State.POSTPROCESSING, percent=100.0, stage=f"converting — {title or ''}".strip())
    return hook


def _pp_hook(job: jobs_mod.Job):
    def hook(d: dict) -> None:
        if job.cancel:
            raise Cancelled()
        if d.get("status") in ("started", "processing"):
            job.update(state=State.POSTPROCESSING, stage=f"{d.get('postprocessor', 'ffmpeg')}")
    return hook


def _run_job(job: jobs_mod.Job, req: JobRequest, outdir: Path) -> None:
    acquired = False
    try:
        if not registry.try_acquire():
            job.update(state=State.FAILED, error="All download slots are busy. Try again shortly.")
            return
        acquired = True

        YoutubeDL = _ytdl()
        info = _probe_info(req.url, playlist=False)
        best_cands = core.parse_candidates(info)
        best = best_cands[0] if best_cands else None
        source_ext = best.ext if best else None
        source_codec = best.acodec if best else None
        best_format_id = best.format_id if best else None

        opts = core.build_opts(
            outdir=outdir, profile_key=req.profile, cookies=COOKIES,
            embed_thumbnail=req.embed_thumbnail, embed_metadata=req.embed_metadata,
            normalize=req.normalize, source_ext=source_ext, noplaylist=not req.playlist,
            best_format_id=best_format_id,
            progress=_progress_hook(job), pp_progress=_pp_hook(job))
        if req.playlist:
            opts["playlistend"] = PLAYLIST_MAX

        job.update(state=State.QUEUED, stage="starting")
        with YoutubeDL(opts) as ydl:
            info = ydl.extract_info(req.url, download=True)

        paths = _collect_paths(info)
        log.info(f"Collected {len(paths)} paths from yt-dlp")
        
        if not paths:
            log.info("No paths from yt-dlp, scanning outdir directly")
            paths = [p for p in outdir.iterdir() if p.is_file()]
        
        if req.clean_title:
            log.info(f"Clean title enabled, calling _clean_downloaded_files")
            video_title = info.get("title") if isinstance(info, dict) else None
            paths = _clean_downloaded_files(outdir, video_title)
            log.info(f"After cleanup: {len(paths)} path(s)")
        else:
            log.info(f"Clean title disabled")
        if not paths:
            fallback = sorted(outdir.rglob("*"))
            paths = [p for p in fallback if p.is_file() and not p.suffix.lower() in
                     (".jpg", ".jpeg", ".png", ".webp", ".part", ".ytdl")]
        if not paths:
            raise RuntimeError("download reported success but produced no file")

        job.update(state=State.VERIFYING, stage="verifying output")
        for p in paths:
            v = verify.verify(p)
            warn = verify.check_generation(req.profile, v, source_codec)
            if warn:
                job.warn(warn)
            if not v.ok:
                job.warn(f"{p.name} failed verification: {v.diagnostics}")
            rec = {"name": p.name, "bytes": v.size_bytes or p.stat().st_size, "path": str(p)}
            rec.update({k: val for k, val in v.to_dict().items() if k not in ("tags", "diagnostics")})
            if v.diagnostics:
                rec["diagnostics"] = v.diagnostics
            job.add_file(rec)

        if DOWNLOADS_DIR and req.save_to_downloads:
            target = DOWNLOADS_DIR
            for f in job.snapshot().files:
                src = Path(f["path"])
                if src.is_file():
                    shutil.copy2(src, target / core.safe_filename(src.name))
            job.warn(f"Also copied to the mounted downloads folder: {target}")

        job.update(state=State.CANCELLED if job.cancel else State.DONE,
                   percent=100.0, stage=None, speed=None, eta=None)
    except Cancelled:
        job.update(state=State.CANCELLED, stage=None, speed=None, eta=None)
    except HTTPException as e:
        job.update(state=State.FAILED, error=str(e.detail))
    except Exception as e:
        log.exception("job %s failed", job.id)
        job.update(state=State.FAILED, error=f"{type(e).__name__}: {e}")
    finally:
        if acquired:
            registry.release()


def _reaper() -> None:
    while True:
        time.sleep(300)
        for jid in registry.reap():
            shutil.rmtree(JOBS_DIR / jid, ignore_errors=True)


@asynccontextmanager
async def lifespan(_: FastAPI):
    t = threading.Thread(target=_reaper, daemon=True)
    t.start()
    yield


app = FastAPI(title="AudioPull", version="0.1.0", lifespan=lifespan)


@app.get("/api/health")
def health() -> dict:
    try:
        import yt_dlp
        ytdlp_version = yt_dlp.version.__version__
    except Exception:
        ytdlp_version = None
    return {"status": "ok", "yt_dlp": ytdlp_version,
            "ffprobe": verify.ffprobe_available(),
            "ffmpeg": shutil.which("ffmpeg") is not None,
            "cookies": bool(COOKIES), "downloads_dir": str(DOWNLOADS_DIR) if DOWNLOADS_DIR else None,
            "concurrency": CONCURRENCY}


@app.get("/api/profiles")
def profiles() -> dict:
    return {"default": core.DEFAULT_PROFILE,
            "profiles": [asdict(p) | {"is_copy": p.is_copy} for p in core.PROFILES]}


@app.post("/api/probe")
def probe(req: ProbeRequest) -> JSONResponse:
    info = _probe_info(req.url, req.playlist)
    entries = _entries(info)
    first = entries[0]
    cands = core.parse_candidates(first)
    playlist = bool(info.get("entries"))

    items = []
    if playlist:
        for e in entries[:PLAYLIST_MAX]:
            ec = core.parse_candidates(e) if e.get("formats") else []
            items.append({"id": e.get("id"), "title": e.get("title"),
                          "duration": e.get("duration"),
                          "source": ec[0].describe() if ec else None})
    return JSONResponse({
        "id": info.get("id"), "title": info.get("title"),
        "uploader": info.get("uploader") or info.get("channel"),
        "duration": info.get("duration"), "thumbnail": info.get("thumbnail"),
        "playlist": playlist, "entry_count": len(entries) if playlist else 1,
        "candidates": [asdict(c) | {"describe": c.describe(), "codec_family": c.codec_family}
                       for c in cands],
        "items": items,
        "advice": {p.key: [asdict(a) for a in core.advise(p.key, cands)] for p in core.PROFILES},
        "estimates": {p.key: core.estimate_size_mb(cands, p.key, info.get("duration"))
                      for p in core.PROFILES},
    })


@app.post("/api/jobs", status_code=202)
def create_job(req: JobRequest) -> JSONResponse:
    if req.profile not in core.PROFILE_BY_KEY:
        raise HTTPException(422, f"unknown profile {req.profile!r}")
    outdir = JOBS_DIR / "pending"
    job = registry.create(req.url, req.profile, str(outdir))
    outdir = JOBS_DIR / job.id
    job.update(outdir=str(outdir))
    outdir.mkdir(parents=True, exist_ok=True)
    threading.Thread(target=_run_job, args=(job, req, outdir), daemon=True).start()
    return JSONResponse(status_code=202, content=job.snapshot().__dict__ | {"files": list(job.snapshot().files)})


@app.get("/api/jobs")
def list_jobs() -> dict:
    return {"jobs": [asdict(s) | {"files": list(s.files)} for s in registry.list_snapshots()]}


@app.get("/api/jobs/{job_id}")
def get_job(job_id: str) -> dict:
    s = registry.snapshot(job_id)
    if s is None:
        raise HTTPException(404, "no such job")
    return asdict(s) | {"files": list(s.files)}


@app.post("/api/jobs/{job_id}/cancel")
def cancel_job(job_id: str) -> dict:
    job = registry.get(job_id)
    if job is None:
        raise HTTPException(404, "no such job")
    job.cancel = True
    if job.state in jobs_mod.TERMINAL:
        return {"cancelled": False, "state": job.state.value, "reason": "already finished"}
    return {"cancelled": True, "state": job.state.value}


@app.get("/api/jobs/{job_id}/download")
def download(job_id: str):
    s = registry.snapshot(job_id)
    if s is None:
        raise HTTPException(404, "no such job")
    if s.state != State.DONE.value or not s.files:
        raise HTTPException(409, f"job is {s.state} with {len(s.files)} file(s)")

    if len(s.files) == 1:
        p = Path(s.files[0]["path"])
        if not p.is_file():
            raise HTTPException(410, "file was reaped")
        return FileResponse(p, filename=core.safe_filename(p.name))

    zp = JOBS_DIR / job_id / f"{job_id}.zip"
    with zipfile.ZipFile(zp, "w", zipfile.ZIP_STORED) as z:
        for f in s.files:
            p = Path(f["path"])
            if p.is_file():
                z.write(p, core.safe_filename(p.name))
    return FileResponse(zp, filename=f"audiopull-{job_id[:8]}.zip", media_type="application/zip")


@app.delete("/api/jobs/{job_id}")
def delete_job(job_id: str) -> dict:
    job = registry.forget(job_id)
    shutil.rmtree(JOBS_DIR / job_id, ignore_errors=True)
    return {"deleted": job_id, "known": job is not None}


app.mount("/", StaticFiles(directory="static", html=True), name="static")
