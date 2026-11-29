const $ = (s) => document.querySelector(s);
let PROFILES = [], PICK = null, ADV = {}, EST = {}, JOB = null, POLL = null;

const mb = (v) => v == null ? "?" : v < 1 ? `${(v*1024).toFixed(0)} KB` : `${v.toFixed(1)} MB`;

async function boot() {
  try {
    const h = await (await fetch("/api/health")).json();
    const bad = [];
    if (!h.yt_dlp) bad.push("yt-dlp missing");
    if (!h.ffmpeg) bad.push("ffmpeg missing");
    $("#health").textContent = bad.length ? `⚠ ${bad.join(", ")}`
      : `yt-dlp ${h.yt_dlp} · ffmpeg ✓ · ffprobe ${h.ffprobe ? "✓" : "✗"}`
        + ` · cookies ${h.cookies ? "✓" : "–"} · concurrency ${h.concurrency}`;
    if (h.downloads_dir) $("#save-wrap").hidden = false;
  } catch { $("#health").textContent = "⚠ server unreachable"; }

  const p = await (await fetch("/api/profiles")).json();
  PROFILES = p.profiles; PICK = p.default;
  $("#profiles").innerHTML = PROFILES.map(pr => `
    <label class="prof" data-k="${pr.key}">
      <input type="radio" name="prof" value="${pr.key}" ${pr.key === PICK ? "checked" : ""}>
      <span><b>${pr.label}
        ${pr.is_copy ? '<i class="tag copy">copy</i>' : '<i class="tag re">re-encode</i>'}
        ${pr.car_safe ? '<i class="tag car">car-safe</i>' : ''}</b>
        <span>${pr.blurb}</span></span>
    </label>`).join("");
  document.querySelectorAll('input[name=prof]').forEach(r =>
    r.addEventListener("change", () => { PICK = r.value; renderAdvice(); }));
}

function renderAdvice() {
  document.querySelectorAll(".prof").forEach(el => el.classList.toggle("sel", el.dataset.k === PICK));
  const a = (ADV[PICK] || []).map(x => `<div class="adv ${x.level}">${x.text}</div>`).join("");
  const e = EST[PICK];
  $("#advice").innerHTML = a + `<div class="adv info">Estimated size: <b>${mb(e)}</b></div>`;
}

$("#probe").addEventListener("click", async () => {
  const url = $("#url").value.trim();
  if (!url) return;
  $("#probe").disabled = true; $("#probe").textContent = "Probing…";
  try {
    const r = await fetch("/api/probe", {
      method: "POST", headers: {"Content-Type": "application/json"},
      body: JSON.stringify({url, playlist: $("#playlist").checked})});
    const d = await r.json();
    if (!r.ok) throw new Error(d.detail || r.status);
    showProbe(d);
  } catch (e) { alert("Probe failed: " + e.message); }
  finally { $("#probe").disabled = false; $("#probe").textContent = "Probe"; }
});

function showProbe(d) {
  $("#result").hidden = false;
  $("#thumb").src = d.thumbnail || "";
  $("#thumb").hidden = !d.thumbnail;
  $("#title").textContent = d.playlist ? `${d.title} (${d.entry_count} items)` : d.title;
  const dur = d.duration ? `${Math.floor(d.duration/60)}:${String(Math.round(d.duration%60)).padStart(2,"0")}` : "?";
  $("#meta").textContent = `${d.uploader || "?"} · ${dur}`;

  const rows = d.candidates.map((c, i) => `<tr>
    <td>${c.format_id}</td><td>${c.acodec || "?"}</td>
    <td>${c.abr ? c.abr.toFixed(0) + " k" : "?"}</td>
    <td>${c.asr ? (c.asr/1000).toFixed(1) + " kHz" : "?"}</td>
    <td>${c.filesize ? mb(c.filesize/1048576) : "?"}</td>
    <td>${i === 0 ? '<span class="badge best">best</span>' : ""}</td></tr>`).join("");
  $("#sources tbody").innerHTML = rows || `<tr><td colspan="6">no audio streams</td></tr>`;

  ADV = d.advice; EST = d.estimates;
  renderAdvice();
  $("#result").scrollIntoView({behavior: "smooth"});
}

$("#go").addEventListener("click", async () => {
  const url = $("#url").value.trim();
  if (!url || !PICK) return;
  $("#go").disabled = true;
  try {
    const r = await fetch("/api/jobs", {
      method: "POST", headers: {"Content-Type": "application/json"},
      body: JSON.stringify({url, profile: PICK, playlist: $("#playlist").checked,
        embed_thumbnail: $("#thumb-opt").checked, embed_metadata: $("#meta-opt").checked,
        normalize: $("#norm-opt").checked, clean_title: $("#clean-opt").checked, save_to_downloads: $("#save-opt").checked})});
    const d = await r.json();
    if (!r.ok) throw new Error(d.detail || r.status);
    JOB = d.id; $("#progress").hidden = false; $("#dl").hidden = true;
    $("#files").innerHTML = ""; $("#warnings").innerHTML = "";
    $("#progress").scrollIntoView({behavior: "smooth"});
    POLL = setInterval(poll, 700); poll();
  } catch (e) { alert("Failed to start: " + e.message); }
  finally { $("#go").disabled = false; }
});

async function poll() {
  if (!JOB) return;
  let s; try { s = await (await fetch(`/api/jobs/${JOB}`)).json(); } catch { return; }
  $("#bar-fill").style.width = (s.percent ?? 0) + "%";
  $("#stage").textContent = s.percent != null
    ? `${s.state} · ${s.percent.toFixed(0)}%${s.speed ? " · " + s.speed : ""}${s.eta ? " · eta " + s.eta : ""}${s.stage ? " · " + s.stage : ""}`
    : s.state;

  $("#files").innerHTML = s.files.map(f => {
    const bits = [f.codec && f.codec.toUpperCase(), f.bitrate_kbps && f.bitrate_kbps.toFixed(0) + " kbit/s",
                  f.sample_rate && (f.sample_rate/1000).toFixed(1) + " kHz",
                  f.has_cover_art && "🖼 cover", f.has_tags && "🏷 tags"].filter(Boolean).join(" · ");
    return `<div class="file"><b>${f.name}</b> — ${mb(f.bytes/1048576)}<br>
            <span style="color:var(--mut)">verified: ${bits || "n/a"}</span></div>`;
  }).join("");
  $("#warnings").innerHTML = s.warnings.map(w => `<div class="adv warn">${w}</div>`).join("");

  if (["done","failed","cancelled"].includes(s.state)) {
    clearInterval(POLL); POLL = null; $("#go").disabled = false;
    if (s.state === "done") { const a = $("#dl"); a.hidden = false; a.href = `/api/jobs/${JOB}/download`;
      a.textContent = s.files.length > 1 ? `Download ZIP (${s.files.length} files)` : "Download result"; }
    else if (s.error) $("#stage").textContent = `failed: ${s.error}`;
    $("#stage").textContent ||= s.state;
  }
}

$("#cancel").addEventListener("click", async () => {
  if (JOB) await fetch(`/api/jobs/${JOB}/cancel`, {method: "POST"});
});
$("#url").addEventListener("keydown", (e) => { if (e.key === "Enter") $("#probe").click(); });
boot();
