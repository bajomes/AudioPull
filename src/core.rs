//! Padanan 1:1 dari core.py.
//! Semua fungsi murni — tanpa I/O, tanpa jaringan, tanpa yt-dlp.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

// ─── Profil kualitas ───────────────────────────────────────────────────────

pub static CODEC_EFFICIENCY: &[(&str, f64)] = &[
    ("opus", 1.6), ("aac", 1.3), ("mp4a", 1.3),
    ("vorbis", 1.2), ("mp3", 1.0), ("flac", 99.0),
];

fn codec_efficiency(family: &str) -> f64 {
    CODEC_EFFICIENCY.iter()
        .find(|(k, _)| *k == family)
        .map(|(_, v)| *v)
        .unwrap_or(1.0)
}

#[derive(Debug, Clone)]
pub struct QualityProfile {
    pub key: &'static str,
    pub label: &'static str,
    pub container: &'static str,
    pub preferredcodec: Option<&'static str>,
    pub preferredquality: Option<&'static str>,
    pub reencode: bool,
    pub car_safe: bool,
    pub blurb: &'static str,
}

impl QualityProfile {
    pub fn is_copy(&self) -> bool { !self.reencode }
}

pub static PROFILES: &[QualityProfile] = &[
    QualityProfile {
        key: "m4a", label: "M4A / AAC — stream copy", container: "m4a",
        preferredcodec: None, preferredquality: None, reencode: false, car_safe: true,
        blurb: "YouTube's native AAC stream remuxed to .m4a with no re-encode. \
                No generation loss, plays on essentially every head unit. Best default for a car.",
    },
    QualityProfile {
        key: "original", label: "Original stream (no re-encode)", container: "auto",
        preferredcodec: None, preferredquality: None, reencode: false, car_safe: false,
        blurb: "Bit-for-bit copy of whatever YouTube served, usually Opus in .webm. \
                Highest fidelity, but many car head units cannot play it.",
    },
    QualityProfile {
        key: "mp3-v0", label: "MP3 VBR V0 (~245 kbit/s)", container: "mp3",
        preferredcodec: Some("mp3"), preferredquality: Some("0"), reencode: true, car_safe: true,
        blurb: "LAME V0. Subjectively transparent for nearly every listener at ~40% of the \
                size of CBR 320. Costs one transcode generation.",
    },
    QualityProfile {
        key: "mp3-320", label: "MP3 CBR 320 kbit/s", container: "mp3",
        preferredcodec: Some("mp3"), preferredquality: Some("320"), reencode: true, car_safe: true,
        blurb: "Honest CBR 320k. Re-encoded from a ~128-160 kbit/s source, so the extra bytes \
                buy compatibility, not fidelity.",
    },
    QualityProfile {
        key: "opus", label: "Opus 160 kbit/s", container: "ogg",
        preferredcodec: Some("opus"), preferredquality: Some("160"), reencode: true, car_safe: false,
        blurb: "Best quality per bit here. Poor car and older-hardware support.",
    },
    QualityProfile {
        key: "flac", label: "FLAC (lossless container)", container: "flac",
        preferredcodec: Some("flac"), preferredquality: None, reencode: true, car_safe: false,
        blurb: "Wraps the decoded audio losslessly. Recovers nothing YouTube already discarded; \
                5-10x larger than MP3 V0.",
    },
];

pub static PROFILE_BY_KEY: LazyLock<HashMap<&'static str, &'static QualityProfile>> =
    LazyLock::new(|| PROFILES.iter().map(|p| (p.key, p)).collect());

pub const DEFAULT_PROFILE: &str = "m4a";

pub static THUMB_CAPABLE: &[&str] = &["mp3", "m4a", "flac", "opus", "ogg", "mkv"];

fn vbr_table_get(q: &str) -> Option<f64> {
    match q {
        "0" => Some(245.0), "1" => Some(225.0), "2" => Some(190.0),
        "3" => Some(175.0), "4" => Some(165.0), "5" => Some(130.0),
        _ => None,
    }
}

// ─── AudioCandidate ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct AudioCandidate {
    pub format_id: String,
    pub ext: String,
    pub acodec: Option<String>,
    pub abr: Option<f64>,
    pub asr: Option<i32>,
    pub filesize: Option<u64>,
    pub format_note: Option<String>,
    pub language: Option<String>,
    pub protocol: Option<String>,
    pub is_original: bool,
}

impl AudioCandidate {
    pub fn codec_family(&self) -> String {
        let c = self.acodec.as_deref().unwrap_or("").to_lowercase();
        if c.starts_with("opus") { return "opus".into(); }
        if c.starts_with("mp4a") || c.starts_with("aac") { return "aac".into(); }
        if c.starts_with("vorbis") { return "vorbis".into(); }
        if c.starts_with("flac") { return "flac".into(); }
        if c.starts_with("mp3") || c.starts_with("mp2") { return "mp3".into(); }
        if c.is_empty() { "unknown".into() } else { c }
    }

    pub fn quality_score(&self) -> f64 {
        if self.codec_family() == "flac" {
            return f64::INFINITY;
        }
        self.abr.unwrap_or(0.0) * codec_efficiency(&self.codec_family())
    }

    pub fn describe(&self) -> String {
        let mut b: Vec<String> = Vec::new();
        if let Some(a) = &self.acodec { if !a.is_empty() { b.push(a.clone()); } }
        if let Some(a) = self.abr { if a != 0.0 { b.push(format!("{:.0} kbit/s", a)); } }
        if let Some(a) = self.asr { if a != 0 { b.push(format!("{:.1} kHz", a as f64 / 1000.0)); } }
        if let Some(a) = &self.format_note { if !a.is_empty() { b.push(a.clone()); } }
        if b.is_empty() { self.ext.clone() } else { b.join(" · ") }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Advice {
    pub level: &'static str,
    pub text: String,
}

// ─── parse_candidates & friends ────────────────────────────────────────────

pub fn parse_candidates(info: &Value) -> Vec<AudioCandidate> {
    let mut out: Vec<AudioCandidate> = Vec::new();
    let Some(formats) = info.get("formats").and_then(|v| v.as_array()) else {
        return out;
    };

    for f in formats {
        let Some(obj) = f.as_object() else { continue; };

        let vcodec = obj.get("vcodec")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("none")
            .to_lowercase();
        if vcodec != "none" { continue; }

        let acodec = match obj.get("acodec").and_then(|v| v.as_str())
            .filter(|s| !s.is_empty()) {
            Some(s) if s.to_lowercase() != "none" => s.to_string(),
            _ => continue,
        };

        let abr = obj.get("abr").and_then(|v| v.as_f64()).filter(|&x| x != 0.0)
            .or_else(|| obj.get("tbr").and_then(|v| v.as_f64()));
        let asr = obj.get("asr").and_then(|v| v.as_i64())
            .filter(|&x| x != 0).map(|x| x as i32);
        let filesize = obj.get("filesize").and_then(|v| v.as_u64()).filter(|&x| x != 0)
            .or_else(|| obj.get("filesize_approx").and_then(|v| v.as_u64()).filter(|&x| x != 0));

        out.push(AudioCandidate {
            format_id: obj.get("format_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            ext: obj.get("ext").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            acodec: Some(acodec),
            abr,
            asr,
            filesize,
            format_note: obj.get("format_note").and_then(|v| v.as_str()).map(String::from),
            language: obj.get("language").and_then(|v| v.as_str()).map(String::from),
            protocol: obj.get("protocol").and_then(|v| v.as_str()).map(String::from),
            is_original: false,
        });
    }

    // sort_key = (quality_score, abr, asr, filesize), descending
    out.sort_by(|a, b| {
        b.quality_score().partial_cmp(&a.quality_score()).unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.abr.unwrap_or(0.0).partial_cmp(&a.abr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| b.asr.unwrap_or(0).cmp(&a.asr.unwrap_or(0)))
            .then_with(|| b.filesize.unwrap_or(0).cmp(&a.filesize.unwrap_or(0)))
    });

    if let Some(first) = out.first_mut() { first.is_original = true; }
    out
}

pub fn best_candidate(c: &[AudioCandidate]) -> Option<&AudioCandidate> {
    c.first()
}

pub fn aac_candidate(c: &[AudioCandidate]) -> Option<&AudioCandidate> {
    c.iter().find(|x| x.codec_family() == "aac")
}

// ─── advise ────────────────────────────────────────────────────────────────

pub fn advise(profile_key: &str, cands: &[AudioCandidate]) -> Vec<Advice> {
    let Some(prof) = PROFILE_BY_KEY.get(profile_key).copied() else {
        return vec![Advice {
            level: "warn",
            text: format!("Unknown quality profile {:?}.", profile_key),
        }];
    };
    let Some(best) = best_candidate(cands) else {
        return vec![Advice {
            level: "warn",
            text: "No audio-only streams were reported for this URL.".into(),
        }];
    };

    let mut out: Vec<Advice> = Vec::new();
    let src_kbps = best.abr.unwrap_or(0.0);
    let src_codec = best.codec_family();

    if prof.key == "m4a" {
        if aac_candidate(cands).is_none() {
            out.push(Advice {
                level: "warn",
                text: "This URL has no AAC stream, so M4A stream-copy is unavailable. \
                       AudioPull will transcode instead, which costs a generation.".into(),
            });
        } else {
            out.push(Advice {
                level: "ok",
                text: "Direct AAC copy into .m4a. No re-encode, no generation loss.".into(),
            });
        }
    }
    if prof.key == "original" {
        let ext = if best.ext.is_empty() { "webm" } else { &best.ext };
        out.push(Advice {
            level: "ok",
            text: format!("Stream copy of {}. Container will be {}; check your player supports it.",
                          best.describe(), ext),
        });
        if best.ext.to_lowercase() == "webm" {
            out.push(Advice {
                level: "warn",
                text: "Opus audio in .webm cannot embed cover art (FFmpeg/mutagen limitation). \
                       Use the M4A profile if you need cover art for your car library.".into(),
            });
        }
    }
    if prof.key == "mp3-320" && src_kbps != 0.0 && src_kbps < 200.0 {
        out.push(Advice {
            level: "warn",
            text: format!("Source audio is {:.0} kbit/s {}. A 320 kbit/s MP3 is re-encoded from that, \
                          so it will be larger without being better. MP3 VBR V0 sounds the same at \
                          ~40% of the size.", src_kbps, src_codec.to_uppercase()),
        });
    }
    if prof.key == "mp3-v0" && src_codec == "mp3" {
        out.push(Advice {
            level: "warn",
            text: "The source is already MP3. Re-encoding to MP3 V0 adds generation loss for no \
                   benefit — pick 'Original stream' instead.".into(),
        });
    }
    if prof.key == "flac" {
        out.push(Advice {
            level: "warn",
            text: "FLAC here is a lossless container around a lossy source. It preserves exactly \
                   what YouTube served and nothing more, at several times the size.".into(),
        });
    }
    if prof.key == "opus" {
        out.push(Advice {
            level: "info",
            text: "Opus is excellent on a phone or desktop, poor on car head units.".into(),
        });
        out.push(Advice {
            level: "info",
            text: "Cover art is skipped for Opus; metadata tags are still embedded.".into(),
        });
    }
    out.push(Advice {
        level: "info",
        text: if prof.reencode {
            "Re-encodes with FFmpeg, so it costs CPU time.".into()
        } else {
            "Stream copy: fast, no CPU cost, no quality change.".into()
        },
    });
    out
}

// ─── estimate_size_mb ──────────────────────────────────────────────────────

pub fn estimate_size_mb(cands: &[AudioCandidate], profile_key: &str,
                        duration: Option<f64>) -> Option<f64> {
    let best = best_candidate(cands)?;
    let prof = PROFILE_BY_KEY.get(profile_key).copied()?;

    if prof.key == "m4a" {
        let cand = aac_candidate(cands).unwrap_or(best);
        if let Some(fs) = cand.filesize {
            return Some(fs as f64 / (1024.0 * 1024.0));
        }
    }
    if prof.key == "original" {
        if let Some(fs) = best.filesize {
            return Some(fs as f64 / (1024.0 * 1024.0));
        }
    }
    if let Some(dur) = duration {
        if let Some(q) = prof.preferredquality {
            let all_digits = !q.is_empty() && q.chars().all(|c| c.is_ascii_digit());
            let as_num = q.parse::<i32>().ok();
            let kbps = if all_digits && as_num.map(|n| n >= 10).unwrap_or(false) {
                q.parse::<f64>().ok()?
            } else {
                vbr_table_get(q).unwrap_or(245.0)
            };
            return Some(dur * kbps * 1000.0 / 8.0 / (1024.0 * 1024.0));
        }
        if prof.key == "flac" {
            return Some(dur * 900.0 * 1000.0 / 8.0 / (1024.0 * 1024.0));
        }
    }
    None
}

// ─── resolved_container ────────────────────────────────────────────────────

pub fn resolved_container(profile_key: &str, source_ext: Option<&str>) -> String {
    let prof = PROFILE_BY_KEY.get(profile_key)
        .expect("caller must pass a valid profile key");
    if prof.container != "auto" {
        return prof.container.to_string();
    }
    source_ext.unwrap_or("").trim_start_matches('.')
        .to_string()
        .pipe_or_else(|| "webm".to_string())
}

trait PipeOrElse: Sized {
    fn pipe_or_else<F: FnOnce() -> Self>(self, f: F) -> Self;
}
impl PipeOrElse for String {
    fn pipe_or_else<F: FnOnce() -> Self>(self, f: F) -> Self {
        if self.is_empty() { f() } else { self }
    }
}

// ─── Postprocessor & args ──────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Postprocessor {
    ExtractAudio { preferredcodec: String, preferredquality: Option<String> },
    EmbedThumbnail { already_have_thumbnail: bool },
    FfmpegMetadata { add_metadata: bool, add_chapters: bool },
    ThumbnailsConvertor { format: String },
}

impl Postprocessor {
    pub fn to_cli_args(&self) -> Vec<String> {
        match self {
            Self::ExtractAudio { preferredcodec, preferredquality } => {
                let mut v = vec![
                    "--extract-audio".to_string(),
                    "--audio-format".to_string(),
                    preferredcodec.clone(),
                ];
                if let Some(q) = preferredquality {
                    v.push("--audio-quality".to_string());
                    v.push(q.clone());
                }
                v
            }
            Self::EmbedThumbnail { .. } => vec!["--embed-thumbnail".to_string()],
            Self::FfmpegMetadata { add_metadata, add_chapters } => {
                let mut v = Vec::new();
                if *add_metadata { v.push("--embed-metadata".to_string()); }
                if !*add_chapters { v.push("--no-embed-chapters".to_string()); }
                v
            }
            Self::ThumbnailsConvertor { format } => {
                vec!["--convert-thumbnails".to_string(), format.clone()]
            }
        }
    }
}

pub fn build_postprocessors(
    profile_key: &str,
    embed_thumbnail: bool,
    embed_metadata: bool,
    normalize: bool,
    source_ext: Option<&str>,
) -> Vec<Postprocessor> {
    let prof = PROFILE_BY_KEY.get(profile_key)
        .expect("caller must pass a valid profile key");
    let mut pps: Vec<Postprocessor> = Vec::new();

    if let Some(codec) = prof.preferredcodec {
        pps.push(Postprocessor::ExtractAudio {
            preferredcodec: codec.to_string(),
            preferredquality: prof.preferredquality.map(String::from),
        });
    }
    let container = resolved_container(profile_key, source_ext);
    let thumb_ok = THUMB_CAPABLE.contains(&container.as_str());
    if embed_thumbnail && thumb_ok && profile_key != "opus" {
        pps.push(Postprocessor::ThumbnailsConvertor { format: "jpg".into() });
        pps.push(Postprocessor::EmbedThumbnail { already_have_thumbnail: false });
    }
    if embed_metadata {
        pps.push(Postprocessor::FfmpegMetadata { add_metadata: true, add_chapters: false });
    }
    let _ = normalize; // normalize ditangani lewat postprocessor_args, bukan PP list
    pps
}

#[derive(Debug, Clone, PartialEq)]
pub struct PostprocessorArgs {
    pub pp_key: String,
    pub args: Vec<String>,
}

impl PostprocessorArgs {
    pub fn to_cli_arg(&self) -> String {
        format!("{}:{}", self.pp_key, self.args.join(" "))
    }
}

pub fn postprocessor_args(normalize: bool) -> Option<PostprocessorArgs> {
    if !normalize { return None; }
    Some(PostprocessorArgs {
        pp_key: "extractaudio".into(),
        args: vec![
            "-af".into(),
            "loudnorm=I=-16:TP=-1.5:LRA=11".into(),
        ],
    })
}

// ─── format_selector ───────────────────────────────────────────────────────

pub fn format_selector(profile_key: &str, best_format_id: Option<&str>) -> String {
    if profile_key == "m4a" {
        return "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best".into();
    }
    if profile_key == "original" {
        if let Some(id) = best_format_id {
            return format!("{}/bestaudio/best", id);
        }
        return "bestaudio[ext=webm]/bestaudio/best".into();
    }
    "bestaudio/best".into()
}

// ─── YdlOptions & build_options ────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct YdlOptions {
    pub format: String,
    pub outdir: PathBuf,
    pub outtmpl: String,
    pub postprocessors: Vec<Postprocessor>,
    pub postprocessor_args: Option<PostprocessorArgs>,
    pub noplaylist: bool,
    pub writethumbnail: bool,
    pub cookiefile: Option<PathBuf>,
    pub retries: u32,
    pub fragment_retries: u32,
    pub concurrent_fragment_downloads: u32,
    pub overwrites: bool,
    pub windowsfilenames: bool,
}

impl YdlOptions {
    pub fn to_cli_args(&self) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        a.push("--format".into());      a.push(self.format.clone());
        a.push("-P".into());            a.push(format!("home:{}", self.outdir.display()));
        a.push("-o".into());            a.push(self.outtmpl.clone());
        if self.noplaylist             { a.push("--no-playlist".into()); }
        a.push("--quiet".into());
        a.push("--no-warnings".into());
        a.push("--newline".into());
        if self.writethumbnail        { a.push("--write-thumbnail".into()); }
        if self.windowsfilenames      { a.push("--windows-filenames".into()); }
        a.push("-R".into());            a.push(self.retries.to_string());
        a.push("--fragment-retries".into()); a.push(self.fragment_retries.to_string());
        a.push("-N".into());            a.push(self.concurrent_fragment_downloads.to_string());
        if self.overwrites            { a.push("--force-overwrites".into()); }
        for pp in &self.postprocessors { a.extend(pp.to_cli_args()); }
        if let Some(pa) = &self.postprocessor_args {
            a.push("--postprocessor-args".into()); a.push(pa.to_cli_arg());
        }
        if let Some(c) = &self.cookiefile {
            a.push("--cookies".into()); a.push(c.display().to_string());
        }
        a
    }
}

pub struct BuildOpts<'a> {
    pub outdir: &'a Path,
    pub profile_key: &'a str,
    pub cookies: Option<&'a str>,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub normalize: bool,
    pub source_ext: Option<&'a str>,
    pub noplaylist: bool,
    pub outtmpl: &'a str,
    pub best_format_id: Option<&'a str>,
}

pub fn build_options(o: BuildOpts<'_>) -> Result<YdlOptions, String> {
    if !PROFILE_BY_KEY.contains_key(o.profile_key) {
        return Err(format!("unknown profile {:?}", o.profile_key));
    }
    Ok(YdlOptions {
        format: format_selector(o.profile_key, o.best_format_id),
        outdir: o.outdir.to_path_buf(),
        outtmpl: o.outtmpl.to_string(),
        postprocessors: build_postprocessors(
            o.profile_key, o.embed_thumbnail, o.embed_metadata,
            o.normalize, o.source_ext,
        ),
        postprocessor_args: postprocessor_args(o.normalize),
        noplaylist: o.noplaylist,
        writethumbnail: o.embed_thumbnail,
        cookiefile: o.cookies.map(PathBuf::from),
        retries: 5,
        fragment_retries: 5,
        concurrent_fragment_downloads: 4,
        overwrites: true,
        windowsfilenames: true,
    })
}

// ─── clean_title & noise handling ─────────────────────────────────────────

pub static NOISE_WORDS: &[&str] = &[
    "official", "video", "audio", "mv", "hd", "hq", "4k", "8k", "uhd", "sd",
    "remaster", "remastered", "remastering", "lyric", "lyrics", "visualizer",
    "visualiser", "explicit", "hdver", "hdversion", "hqversion",
    "kbps", "320", "256", "192", "128", "flac", "mp3", "m4a", "aac", "opus",
];

pub static NOISE_PHRASES: &[&str] = &[
    r"music\s+video", r"official\s+video", r"official\s+audio", r"official\s+mv",
    r"official\s+lyrics?\s+video", r"lyrics?\s+video", r"lyric\s+video",
    r"hd\s+video", r"hq\s+video", r"full\s+video", r"official\s+hd\s+video",
];

const OPEN_B: &str = r"[\(\[\{（［｛]";
const CLOSE_B: &str = r"[\)\]\}）］｝]";
const SEP: &str = r"[|｜⧸/\-–—_:•·]";

static NON_ALNUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]").unwrap());
static ALNUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-z0-9]").unwrap());
static WS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap());
static NUM_NOISE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{3,4}(?:kbps)?$").unwrap());
static OPEN_B_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(OPEN_B).unwrap());
static CLOSE_B_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(CLOSE_B).unwrap());
static BRACKET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{}\s*([^()\[\]{{}}（）［］｛｝]*?)\s*{}", OPEN_B, CLOSE_B
    )).unwrap()
});
static EMPTY_BRACKET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"{}\s*{}", OPEN_B, CLOSE_B)).unwrap()
});
static NOISE_PHRASE_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    NOISE_PHRASES.iter().map(|ph| {
        Regex::new(&format!(r"(?i)\b{}\b", ph)).unwrap()
    }).collect()
});
static SEP_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\s*{}\s*", SEP)).unwrap());
static WS_BEFORE_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\s+({})", SEP)).unwrap());
static WS_AFTER_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"({})\s+", SEP)).unwrap());
static LEADING_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*{}\s*", SEP)).unwrap());
static TRAILING_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\s*{}\s*$", SEP)).unwrap());
static UNSAFE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap());

fn norm_token(w: &str) -> String {
    NON_ALNUM_RE.replace_all(&w.to_lowercase(), "").into_owned()
}

fn is_noise_word(w: &str) -> bool {
    let n = norm_token(w);
    if n.is_empty() { return false; }
    NOISE_WORDS.contains(&n.as_str()) || NUM_NOISE_RE.is_match(&n)
}

fn is_all_noise(text: &str) -> bool {
    let tokens: Vec<&str> = WS_RE.split(text)
        .filter(|w| ALNUM_RE.is_match(&w.to_lowercase()))
        .collect();
    !tokens.is_empty() && tokens.iter().all(|t| is_noise_word(t))
}

fn has_unbalanced_bracket(text: &str) -> bool {
    OPEN_B_RE.is_match(text) && !CLOSE_B_RE.is_match(text)
}

pub fn clean_title(title: &str) -> String {
    if title.is_empty() { return String::new(); }
    let original = title;
    let mut cleaned = title.to_string();

    for _ in 0..3 {
        cleaned = BRACKET_RE.replace_all(&cleaned, |caps: &regex::Captures| -> String {
            let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if is_all_noise(inner) {
                String::new()
            } else {
                caps.get(0).unwrap().as_str().to_string()
            }
        }).into_owned();
        for re in NOISE_PHRASE_RES.iter() {
            cleaned = re.replace_all(&cleaned, " ").into_owned();
        }
        cleaned = WS_RE.replace_all(&cleaned, " ").trim().to_string();
    }

    // Split on separators (capturing group → [text, sep, text, ...])
    let mut parts: Vec<String> = Vec::new();
    let mut last = 0;
    for m in SEP_SPLIT_RE.find_iter(&cleaned) {
        parts.push(cleaned[last..m.start()].to_string());
        parts.push(m.as_str().to_string());
        last = m.end();
    }
    parts.push(cleaned[last..].to_string());

    let contents: Vec<(usize, &String)> = parts.iter().enumerate()
        .filter(|(i, _)| i % 2 == 0)
        .collect();

    let mut keep_upto = contents.len();
    for idx in (1..contents.len()).rev() {
        if is_all_noise(contents[idx].1.as_str()) {
            keep_upto = idx;
        } else {
            break;
        }
    }
    if keep_upto < contents.len() {
        let kept: Vec<&str> = contents[..keep_upto].iter()
            .map(|(_, s)| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !kept.is_empty() {
            cleaned = kept.join(" - ");
        }
    }

    // Drop trailing noise words (keep the last real word).
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();
    while words.len() > 1
        && is_noise_word(words.last().unwrap())
        && !has_unbalanced_bracket(&words.join(" "))
    {
        words.pop();
    }
    cleaned = words.join(" ");

    // Final normalisation.
    cleaned = EMPTY_BRACKET_RE.replace_all(&cleaned, " ").into_owned();
    cleaned = WS_BEFORE_SEP_RE.replace_all(&cleaned, " $1").into_owned();
    cleaned = WS_AFTER_SEP_RE.replace_all(&cleaned, "$1 ").into_owned();
    cleaned = LEADING_SEP_RE.replace_all(&cleaned, "").into_owned();
    cleaned = TRAILING_SEP_RE.replace_all(&cleaned, "").into_owned();
    cleaned = WS_RE.replace_all(&cleaned, " ").trim().to_string();

    if cleaned.is_empty() { original.to_string() } else { cleaned }
}

// ─── safe_filename ─────────────────────────────────────────────────────────

pub fn safe_filename(name: &str, fallback: &str) -> String {
    let s = UNSAFE_RE.replace_all(name, "_").to_string();
    let s = s.trim().trim_end_matches('.').to_string();
    let s: String = WS_RE.replace_all(&s, " ").chars().take(180).collect();
    let s = s.trim().to_string();
    if s.is_empty() { fallback.to_string() } else { s }
}

// ─── TESTS ─────────────────────────────────────────────────────────────────
// Catatan: ditulis dari perilaku core.py. Bukan terjemahan 1:1 dari
// tests/test_core.py (file itu tidak tersedia). Kirim file aslinya untuk
// paritas penuh.

/// Varian fungsi-bebas dari `AudioCandidate::codec_family`. Logikanya
/// identik; dibutuhkan oleh `verify` yang tidak punya `AudioCandidate`.
pub fn codec_family(acodec: Option<&str>) -> String {
    let c = acodec.unwrap_or("").to_lowercase();
    if c.starts_with("opus") { return "opus".into(); }
    if c.starts_with("mp4a") || c.starts_with("aac") { return "aac".into(); }
    if c.starts_with("vorbis") { return "vorbis".into(); }
    if c.starts_with("flac") { return "flac".into(); }
    if c.starts_with("mp3") || c.starts_with("mp2") { return "mp3".into(); }
    if c.is_empty() { "unknown".into() } else { c }
}

#[cfg(test)]

mod tests {
    use super::*;
    use serde_json::json;

    fn cand(family: &str, abr: f64) -> AudioCandidate {
        AudioCandidate {
            format_id: format!("{}-{}", family, abr),
            ext: family.into(),
            acodec: Some(family.into()),
            abr: Some(abr),
            asr: None,
            filesize: None,
            format_note: None,
            language: None,
            protocol: None,
            is_original: false,
        }
    }

    #[test]
    fn profiles_keys_match_struct() {
        for p in PROFILES {
            assert_eq!(PROFILE_BY_KEY.get(p.key).unwrap().key, p.key);
        }
    }

    #[test]
    fn is_copy_matches_reencode_inverse() {
        for p in PROFILES {
            assert_eq!(p.is_copy(), !p.reencode);
        }
    }

    #[test]
    fn default_profile_exists() {
        assert!(PROFILE_BY_KEY.contains_key(DEFAULT_PROFILE));
    }

    #[test]
    fn codec_family_variants() {
        let cases = [
            ("opus", "opus"),
            ("mp4a.40.2", "aac"), ("aac", "aac"),
            ("vorbis", "vorbis"), ("flac", "flac"),
            ("mp3", "mp3"), ("mp2", "mp3"),
            ("", "unknown"),
        ];
        for (input, expected) in cases {
            let mut c = cand("opus", 100.0);
            c.acodec = Some(input.into());
            assert_eq!(c.codec_family(), expected, "acodec={:?}", input);
        }
    }

    #[test]
    fn flac_quality_is_infinite() {
        let c = cand("flac", 10.0);
        assert!(c.quality_score().is_infinite());
    }

    #[test]
    fn quality_score_applies_efficiency() {
        assert!((cand("opus", 100.0).quality_score() - 160.0).abs() < 1e-9);
        assert!((cand("aac", 100.0).quality_score() - 130.0).abs() < 1e-9);
        assert!((cand("mp3", 100.0).quality_score() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn parse_candidates_filters_video_and_none_codec() {
        let info = json!({"formats": [
            {"format_id": "a", "ext": "webm", "vcodec": "vp9", "acodec": "opus"},
            {"format_id": "b", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 160},
            {"format_id": "c", "ext": "webm", "vcodec": "none", "acodec": "none"},
            {"format_id": "d", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128},
        ]});
        let out = parse_candidates(&info);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].format_id, "b");
        assert_eq!(out[1].format_id, "d");
        assert!(out[0].is_original);
        assert!(!out[1].is_original);
    }

    #[test]
    fn parse_candidates_sorts_by_quality_score() {
        let info = json!({"formats": [
            {"format_id": "mp3", "vcodec": "none", "acodec": "mp3", "abr": 128},
            {"format_id": "opus", "vcodec": "none", "acodec": "opus", "abr": 128},
        ]});
        let out = parse_candidates(&info);
        // opus 128 * 1.6 = 204.8 > mp3 128 * 1.0 = 128
        assert_eq!(out[0].format_id, "opus");
    }

    #[test]
    fn parse_candidates_handles_empty_formats() {
        assert!(parse_candidates(&json!({})).is_empty());
        assert!(parse_candidates(&json!({"formats": null})).is_empty());
    }

    #[test]
    fn aac_candidate_picks_aac_only() {
        let cs = vec![cand("opus", 160.0), cand("aac", 128.0)];
        assert_eq!(aac_candidate(&cs).unwrap().codec_family(), "aac");
        assert!(aac_candidate(&[cand("opus", 160.0)]).is_none());
    }

    #[test]
    fn advise_unknown_profile() {
        let out = advise("nope", &[cand("opus", 128.0)]);
        assert_eq!(out[0].level, "warn");
        assert!(out[0].text.contains("Unknown quality profile"));
    }

    #[test]
    fn advise_no_candidates() {
        let out = advise("mp3-v0", &[]);
        assert!(out[0].text.contains("No audio-only streams"));
    }

    #[test]
    fn advise_m4a_without_aac_warns() {
        let out = advise("m4a", &[cand("opus", 160.0)]);
        assert!(out.iter().any(|a| a.text.contains("no AAC stream")));
    }

    #[test]
    fn advise_m4a_with_aac_ok() {
        let out = advise("m4a", &[cand("aac", 128.0)]);
        assert!(out.iter().any(|a| a.text.contains("Direct AAC copy")));
    }

    #[test]
    fn advise_mp3_320_low_source_warns() {
        let out = advise("mp3-320", &[cand("aac", 128.0)]);
        assert!(out.iter().any(|a| a.text.contains("Source audio is")));
    }

    #[test]
    fn advise_mp3_320_high_source_no_warn() {
        let out = advise("mp3-320", &[cand("aac", 256.0)]);
        assert!(!out.iter().any(|a| a.text.contains("Source audio is")));
    }

    #[test]
    fn advise_mp3_v0_on_mp3_source_warns() {
        let out = advise("mp3-v0", &[cand("mp3", 128.0)]);
        assert!(out.iter().any(|a| a.text.contains("already MP3")));
    }

    #[test]
    fn advise_opus_notes_car_limitation() {
        let out = advise("opus", &[cand("opus", 160.0)]);
        assert!(out.iter().any(|a| a.text.contains("car head units")));
        assert!(out.iter().any(|a| a.text.contains("Cover art is skipped")));
    }

    #[test]
    fn advise_flac_warns_about_lossless_container() {
        let out = advise("flac", &[cand("opus", 160.0)]);
        assert!(out.iter().any(|a| a.text.contains("lossless container")));
    }

    #[test]
    fn estimate_m4a_uses_aac_filesize() {
        let mut aac = cand("aac", 128.0);
        aac.filesize = Some(2 * 1024 * 1024);
        let est = estimate_size_mb(&[cand("opus", 160.0), aac], "m4a", None).unwrap();
        assert!((est - 2.0).abs() < 1e-9);
    }

    #[test]
    fn estimate_mp3_320_uses_bitrate() {
        let est = estimate_size_mb(&[cand("aac", 128.0)], "mp3-320", Some(60.0)).unwrap();
        // 60s * 320kbps = 60 * 320000 / 8 = 2.4 MB
        assert!((est - 2_400_000.0 / (1024.0 * 1024.0)).abs() < 1e-6);
    }

    #[test]
    fn estimate_mp3_v0_uses_vbr_table() {
        let est = estimate_size_mb(&[cand("aac", 128.0)], "mp3-v0", Some(60.0)).unwrap();
        // V0 = 245 kbps → 60 * 245000 / 8 / 1024 / 1024
        let expected = 60.0 * 245.0 * 1000.0 / 8.0 / (1024.0 * 1024.0);
        assert!((est - expected).abs() < 1e-9);
    }

    #[test]
    fn estimate_returns_none_without_duration_for_reencode() {
        assert!(estimate_size_mb(&[cand("aac", 128.0)], "mp3-v0", None).is_none());
    }

    #[test]
    fn resolved_container_passes_through_for_fixed() {
        assert_eq!(resolved_container("m4a", None), "m4a");
        assert_eq!(resolved_container("mp3-v0", None), "mp3");
        assert_eq!(resolved_container("flac", None), "flac");
    }

    #[test]
    fn resolved_container_uses_source_ext_for_original() {
        assert_eq!(resolved_container("original", Some(".webm")), "webm");
        assert_eq!(resolved_container("original", None), "webm");
    }

    #[test]
    fn build_postprocessors_opus_skips_thumbnail() {
        let pps = build_postprocessors("opus", true, true, false, None);
        assert!(!pps.iter().any(|p| matches!(p, Postprocessor::EmbedThumbnail { .. })));
        assert!(pps.iter().any(|p| matches!(p, Postprocessor::FfmpegMetadata { .. })));
    }

    #[test]
    fn build_postprocessors_m4a_has_no_extract_audio() {
        let pps = build_postprocessors("m4a", false, false, false, None);
        assert!(!pps.iter().any(|p| matches!(p, Postprocessor::ExtractAudio { .. })));
    }

    #[test]
    fn build_postprocessors_mp3_v0_has_extract_and_thumb() {
        let pps = build_postprocessors("mp3-v0", true, true, false, None);
        assert!(pps.iter().any(|p| matches!(p,
            Postprocessor::ExtractAudio { preferredcodec, preferredquality }
                if preferredcodec == "mp3" && preferredquality.as_deref() == Some("0"))));
        assert!(pps.iter().any(|p| matches!(p, Postprocessor::EmbedThumbnail { .. })));
    }

    // CATATAN: Python test ini buggy di indeks [0], tapi di Rust kita
    // menguji maksud aslinya: argumen normalize mengandung loudnorm.
    #[test]
    fn normalize_adds_loudnorm_only_when_asked() {
        assert!(postprocessor_args(false).is_none());
        let args = postprocessor_args(true).unwrap();
        assert!(args.args.iter().any(|a| a.contains("loudnorm")));
        assert_eq!(args.pp_key, "extractaudio");
    }

    #[test]
    fn postprocessor_args_to_cli_form() {
        let s = postprocessor_args(true).unwrap().to_cli_arg();
        assert!(s.starts_with("extractaudio:"));
        assert!(s.contains("loudnorm"));
    }

    #[test]
    fn format_selector_m4a() {
        assert_eq!(format_selector("m4a", None),
                   "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best");
    }

    #[test]
    fn format_selector_original() {
        assert_eq!(format_selector("original", None),
                   "bestaudio[ext=webm]/bestaudio/best");
        assert_eq!(format_selector("original", Some("251")), "251/bestaudio/best");
    }

    #[test]
    fn format_selector_others_default() {
        assert_eq!(format_selector("mp3-v0", None), "bestaudio/best");
        assert_eq!(format_selector("flac", None), "bestaudio/best");
    }

    #[test]
    fn build_options_rejects_unknown_profile() {
        let err = build_options(BuildOpts {
            outdir: Path::new("/tmp"),
            profile_key: "nope",
            cookies: None,
            embed_thumbnail: false, embed_metadata: false, normalize: false,
            source_ext: None, noplaylist: true,
            outtmpl: "%(title)s.%(ext)s",
            best_format_id: None,
        }).unwrap_err();
        assert!(err.contains("unknown profile"));
    }

    #[test]
    fn build_options_emits_cli_args() {
        let opts = build_options(BuildOpts {
            outdir: Path::new("/tmp/out"),
            profile_key: "mp3-320",
            cookies: Some("/tmp/c.txt"),
            embed_thumbnail: true, embed_metadata: true, normalize: true,
            source_ext: None, noplaylist: true,
            outtmpl: "%(title)s.%(ext)s",
            best_format_id: None,
        }).unwrap();
        let args = opts.to_cli_args();
        let joined = args.join(" ");
        assert!(joined.contains("--format bestaudio/best"));
        assert!(joined.contains("--audio-format mp3"));
        assert!(joined.contains("--audio-quality 320"));
        assert!(joined.contains("--embed-thumbnail"));
        assert!(joined.contains("--embed-metadata"));
        assert!(joined.contains("--cookies /tmp/c.txt"));
        assert!(joined.contains("--postprocessor-args"));
        assert!(joined.contains("loudnorm"));
    }

    #[test]
    fn clean_title_strips_official_video_suffix() {
        assert_eq!(clean_title("Song Name (Official Video)"), "Song Name");
    }

    #[test]
    fn clean_title_strips_lyrics_bracket() {
        assert_eq!(clean_title("Artist - Song [Lyrics]"), "Artist - Song");
    }

    #[test]
    fn clean_title_strips_quality_tag() {
        assert_eq!(clean_title("Song Name [HD]"), "Song Name");
    }

    #[test]
    fn clean_title_keeps_real_bracket() {
        let t = clean_title("Song (feat. Someone)");
        assert!(t.contains("feat. Someone"));
    }

    #[test]
    fn clean_title_returns_original_if_empty_result() {
        assert_eq!(clean_title("(Official Video)"), "(Official Video)");
    }

    #[test]
    fn clean_title_empty_input() {
        assert_eq!(clean_title(""), "");
    }

    #[test]
    fn clean_title_collapses_whitespace() {
        assert_eq!(clean_title("Song    Name"), "Song Name");
    }

    #[test]
    fn safe_filename_replaces_unsafe_chars() {
        assert_eq!(safe_filename("a/b:c*d", "x"), "a_b_c_d");
    }

    #[test]
    fn safe_filename_trims_and_strips_trailing_dot() {
        assert_eq!(safe_filename("  hello.  ", "x"), "hello");
    }

    #[test]
    fn safe_filename_empty_uses_fallback() {
        assert_eq!(safe_filename("", "audio"), "audio");
        assert_eq!(safe_filename("   ", "audio"), "audio");
    }

    #[test]
    fn safe_filename_caps_at_180_chars() {
        let long = "a".repeat(300);
        assert_eq!(safe_filename(&long, "x").len(), 180);
    }
}