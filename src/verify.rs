//! Port 1:1 dari verify.py. Satu-satunya modul yang menyentuh proses eksternal
//! (ffprobe), jadi ini lapisan I/O, bukan logika murni.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use serde::Serialize;
use serde_json::Value;

use crate::core::{codec_family, PROFILE_BY_KEY};

pub const FFPROBE: &str = "ffprobe";

#[derive(Debug, Clone, Serialize)]
pub struct Verified {
    pub ok: bool,
    pub codec: Option<String>,
    pub container: Option<String>,
    pub bitrate_kbps: Option<f64>,
    pub sample_rate: Option<i64>,
    pub duration_s: Option<f64>,
    pub size_bytes: Option<u64>,
    pub has_cover_art: bool,
    pub has_tags: bool,
    pub tags: Option<HashMap<String, String>>,
    pub diagnostics: Option<Vec<String>>,
}

impl Default for Verified {
    fn default() -> Self {
        Self {
            ok: false, codec: None, container: None, bitrate_kbps: None,
            sample_rate: None, duration_s: None, size_bytes: None,
            has_cover_art: false, has_tags: false, tags: None, diagnostics: None,
        }
    }
}

pub fn ffprobe_available() -> bool {
    Command::new(FFPROBE).arg("-version").output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Tiru `_first_float(*vals)` Python: nilai pertama yang bisa di-float.
/// String kosong dan number 0 dilewati (falsy di Python). String "0"
/// dikembalikan sebagai 0.0 (truthy karena non-empty).
fn first_float(vals: &[Option<&Value>]) -> Option<f64> {
    for v in vals.iter().flatten() {
        match v {
            Value::String(s) => {
                if s.is_empty() { continue; }
                if let Ok(f) = s.parse::<f64>() { return Some(f); }
            }
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    if f != 0.0 { return Some(f); }
                }
            }
            _ => {}
        }
    }
    None
}

fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

pub fn verify<P: AsRef<Path>>(path: P) -> Verified {
    let path = path.as_ref();
    if !path.is_file() {
        return Verified {
            ok: false,
            diagnostics: Some(vec![format!(
                "output missing: {}",
                path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            )]),
            ..Verified::default()
        };
    }

    let output = match Command::new(FFPROBE)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
    {
        Ok(o) => o,
        Err(e) => return Verified {
            ok: false, size_bytes: file_size(path),
            diagnostics: Some(vec![e.to_string()]),
            ..Verified::default()
        },
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Verified {
            ok: false, size_bytes: file_size(path),
            diagnostics: Some(vec![if stderr.is_empty() {
                "ffprobe failed".into()
            } else { stderr }]),
            ..Verified::default()
        };
    }

    let data: Value = match serde_json::from_slice(&output.stdout) {
        Ok(d) => d,
        Err(e) => return Verified {
            ok: false, size_bytes: file_size(path),
            diagnostics: Some(vec![e.to_string()]),
            ..Verified::default()
        },
    };

    let streams: &[Value] = data.get("streams")
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    let audio = streams.iter().find(|s|
        s.get("codec_type").and_then(|v| v.as_str()) == Some("audio"));
    let fmt = data.get("format");

    let tags_audio = audio.and_then(|a| a.get("tags")).and_then(|v| v.as_object());
    let tags_fmt = fmt.and_then(|f| f.get("tags")).and_then(|v| v.as_object());
    let tags = tags_audio.or(tags_fmt);

    let br = first_float(&[
        audio.and_then(|a| a.get("bit_rate")),
        fmt.and_then(|f| f.get("bit_rate")),
    ]);
    let dur = first_float(&[
        audio.and_then(|a| a.get("duration")),
        fmt.and_then(|f| f.get("duration")),
    ]);
    let sr = audio.and_then(|a| a.get("sample_rate"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<i64>().ok());
    let size_bytes = fmt.and_then(|f| f.get("size"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| file_size(path));

    let has_cover_art = streams.iter().any(|s|
        s.get("disposition")
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("attached_pic"))
            .and_then(|v| v.as_i64())
            .map(|v| v != 0)
            .unwrap_or(false));

    Verified {
        ok: audio.is_some(),
        codec: audio.and_then(|a| a.get("codec_name")).and_then(|v| v.as_str()).map(String::from),
        container: fmt.and_then(|f| f.get("format_name")).and_then(|v| v.as_str()).map(String::from),
        bitrate_kbps: br.map(|b| b / 1000.0),
        sample_rate: sr,
        duration_s: dur,
        size_bytes,
        has_cover_art,
        has_tags: tags.map(|m| !m.is_empty()).unwrap_or(false),
        tags: tags.map(|m| {
            m.iter().take(20).map(|(k, v)| {
                (k.clone(), match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
            }).collect()
        }),
        diagnostics: if audio.is_some() { None }
                     else { Some(vec!["no audio stream in output".into()]) },
    }
}

pub fn check_generation(profile_key: &str, v: &Verified, source_codec: Option<&str>) -> Option<String> {
    let prof = PROFILE_BY_KEY.get(profile_key)?;
    if prof.reencode || v.codec.is_none() || source_codec.is_none() {
        return None;
    }
    let got = codec_family(v.codec.as_deref());
    let want = codec_family(source_codec);
    if got == want { None } else {
        Some(format!(
            "Expected a {} stream copy but the file contains {}. \
             yt-dlp re-encoded it; treat this output as one generation down.",
            want.to_uppercase(), got
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn first_float_skips_empty_and_zero_number() {
        assert_eq!(first_float(&[Some(&json!("")), Some(&json!("128000"))]), Some(128000.0));
        assert_eq!(first_float(&[Some(&json!(0)), Some(&json!("256000"))]), Some(256000.0));
    }

    #[test]
    fn first_float_string_zero_is_returned() {
        // Python: "0" truthy → float("0") = 0.0
        assert_eq!(first_float(&[Some(&json!("0"))]), Some(0.0));
    }

    #[test]
    fn first_float_returns_none_for_all_invalid() {
        assert_eq!(first_float(&[Some(&json!("abc")), Some(&json!(""))]), None);
    }

    #[test]
    fn verify_missing_file_has_diagnostic() {
        let v = verify("/nonexistent/audiopull_no_such_file.mp3");
        assert!(!v.ok);
        assert!(v.diagnostics.unwrap()[0].contains("output missing"));
    }

    #[test]
    fn check_generation_none_for_reencode_profile() {
        let v = Verified { ok: true, codec: Some("mp3".into()), ..Verified::default() };
        assert!(check_generation("mp3-v0", &v, Some("aac")).is_none());
    }

    #[test]
    fn check_generation_none_when_codecs_match() {
        let v = Verified { ok: true, codec: Some("aac".into()), ..Verified::default() };
        assert!(check_generation("m4a", &v, Some("mp4a.40.2")).is_none());
    }

    #[test]
    fn check_generation_warns_on_mismatch() {
        let v = Verified { ok: true, codec: Some("opus".into()), ..Verified::default() };
        let msg = check_generation("m4a", &v, Some("aac")).unwrap();
        assert!(msg.contains("AAC"));
        assert!(msg.contains("opus"));
    }

    #[test]
    fn check_generation_none_when_missing_inputs() {
        let v = Verified { ok: true, codec: None, ..Verified::default() };
        assert!(check_generation("m4a", &v, Some("aac")).is_none());
        let v2 = Verified { ok: true, codec: Some("aac".into()), ..Verified::default() };
        assert!(check_generation("m4a", &v2, None).is_none());
    }

    #[test]
    fn verify_on_generated_sine_wave() {
        if !ffprobe_available() { eprintln!("ffprobe missing, skipping"); return; }
        let tmp = std::env::temp_dir().join("audiopull_test_sine.mp3");
        let gen = Command::new("ffmpeg")
            .args(["-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
            .args(["-b:a", "128k", "-metadata", "title=Test", "-metadata", "artist=Unit"])
            .arg(&tmp)
            .output();
        let ok = gen.as_ref().map(|o| o.status.success()).unwrap_or(false);
        if !ok { eprintln!("ffmpeg missing, skipping"); return; }
        let v = verify(&tmp);
        assert!(v.ok);
        assert_eq!(v.codec.as_deref(), Some("mp3"));
        assert!(v.has_tags);
        assert!(v.tags.as_ref().unwrap().contains_key("title"));
        let _ = std::fs::remove_file(&tmp);
    }
}
