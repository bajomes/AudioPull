from __future__ import annotations

import threading
import time
import uuid
from dataclasses import dataclass, field
from enum import Enum
from typing import Any

TTL_SECONDS = 30 * 60


class State(str, Enum):
    QUEUED = "queued"
    DOWNLOADING = "downloading"
    POSTPROCESSING = "postprocessing"
    VERIFYING = "verifying"
    DONE = "done"
    FAILED = "failed"
    CANCELLED = "cancelled"


TERMINAL = {State.DONE, State.FAILED, State.CANCELLED}


@dataclass(frozen=True)
class Snapshot:
    id: str
    url: str
    profile: str
    state: str
    percent: float | None
    speed: str | None
    eta: str | None
    stage: str | None
    files: tuple[dict[str, Any], ...]
    warnings: tuple[str, ...]
    error: str | None
    created_at: float
    updated_at: float


@dataclass(eq=False)
class Job:
    id: str
    url: str
    profile: str
    outdir: str
    state: State = State.QUEUED
    percent: float | None = None
    speed: str | None = None
    eta: str | None = None
    stage: str | None = None
    files: list[dict[str, Any]] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    error: str | None = None
    cancel: bool = False
    created_at: float = field(default_factory=time.time)
    updated_at: float = field(default_factory=time.time)
    _lock: threading.Lock = field(default_factory=threading.Lock, repr=False, compare=False)

    def snapshot(self) -> Snapshot:
        with self._lock:
            return Snapshot(
                id=self.id, url=self.url, profile=self.profile, state=self.state.value,
                percent=self.percent, speed=self.speed, eta=self.eta, stage=self.stage,
                files=tuple(dict(f) for f in self.files), warnings=tuple(self.warnings),
                error=self.error, created_at=self.created_at, updated_at=self.updated_at)

    def update(self, **kw: Any) -> None:
        with self._lock:
            for k, v in kw.items():
                setattr(self, k, v)
            self.updated_at = time.time()

    def warn(self, msg: str) -> None:
        with self._lock:
            if msg and msg not in self.warnings:
                self.warnings.append(msg)
                self.updated_at = time.time()

    def add_file(self, rec: dict[str, Any]) -> None:
        with self._lock:
            self.files.append(dict(rec))
            self.updated_at = time.time()


class JobRegistry:
    def __init__(self, concurrency: int = 1) -> None:
        self._jobs: dict[str, Job] = {}
        self._lock = threading.Lock()
        self._sem = threading.BoundedSemaphore(max(1, concurrency))

    def try_acquire(self) -> bool:
        return self._sem.acquire(blocking=False)

    def release(self) -> None:
        self._sem.release()

    def create(self, url: str, profile: str, outdir: str) -> Job:
        job = Job(id=uuid.uuid4().hex, url=url, profile=profile, outdir=outdir)
        with self._lock:
            self._jobs[job.id] = job
        return job

    def get(self, job_id: str) -> Job | None:
        with self._lock:
            return self._jobs.get(job_id)

    def snapshot(self, job_id: str) -> Snapshot | None:
        job = self.get(job_id)
        return job.snapshot() if job else None

    def list_snapshots(self) -> list[Snapshot]:
        with self._lock:
            jobs = list(self._jobs.values())
        return sorted((j.snapshot() for j in jobs), key=lambda s: s.created_at, reverse=True)

    def forget(self, job_id: str) -> Job | None:
        with self._lock:
            return self._jobs.pop(job_id, None)

    def reap(self, *, now: float | None = None) -> list[str]:
        now = now or time.time()
        with self._lock:
            stale = [jid for jid, j in self._jobs.items()
                     if j.state in TERMINAL and now - j.updated_at > TTL_SECONDS]
            for jid in stale:
                del self._jobs[jid]
        return stale
