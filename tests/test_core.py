import pytest

import core
import verify

FMTS = [
    {"format_id": "18", "ext": "mp4", "vcodec": "avc1.42001E", "acodec": "mp4a.40.2", "abr": 96, "filesize": 12_000_000},
    {"format_id": "137", "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "filesize": 40_000_000},
    {"format_id": "251", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 130.4, "asr": 48000, "filesize": 3_460_000},
    {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128.7, "asr": 44100, "filesize": 3_420_000},
    {"format_id": "250", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 70.1, "asr": 48000, "filesize": 1_860_000},
    {"format_id": "249", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 50.2, "asr": 48000, "filesize": 1_330_000},
]


@pytest.fixture
def cands():
    return core.parse_candidates({"id": "abc", "duration": 212.0, "formats": FMTS})


def test_video_only_streams_excluded(cands):
    ids = [c.format_id for c in cands]
    assert "18" not in ids and "137" not in ids
    assert len(ids) == 4


def test_ranking_is_by_modelled_quality_not_codec_name(cands):
    assert [c.format_id for c in cands] == ["251", "140", "250", "249"]
    assert cands[0].is_original and not cands[1].is_original


def test_aac_candidate_found_for_m4a_copy(cands):
    assert core.aac_candidate(cands).format_id == "140"


def test_m4a_copy_is_clean(cands):
    assert not [a for a in core.advise("m4a", cands) if a.level == "warn"]


def test_mp3_320_warns_about_pointless_upscale(cands):
    w = [a.text for a in core.advise("mp3-320", cands) if a.level == "warn"]
    assert w and "130 kbit/s" in w[0] and "larger without being better" in w[0]


def test_flac_warns_it_recovers_nothing(cands):
    w = [a.text for a in core.advise("flac", cands) if a.level == "warn"]
    assert w and "lossless container around a lossy source" in w[0]


def test_mp3_from_mp3_source_warns():
    c = core.parse_candidates({"formats": [
        {"format_id": "a", "ext": "mp3", "vcodec": "none", "acodec": "mp3", "abr": 192, "filesize": 5_000_000}]})
    w = [a.text for a in core.advise("mp3-v0", c) if a.level == "warn"]
    assert w and "already MP3" in w[0]


def test_m4a_without_aac_warns():
    c = core.parse_candidates({"formats": [
        {"format_id": "251", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 130, "filesize": 3_000_000}]})
    assert core.aac_candidate(c) is None
    assert any(a.level == "warn" for a in core.advise("m4a", c))


@pytest.mark.parametrize("bad", [{}, {"formats": []}, {"formats": [None, 42, {"vcodec": "none"}]},
                                 {"formats": [{"vcodec": "none", "acodec": "none"}]}])
def test_hostile_payloads_never_raise(bad):
    c = core.parse_candidates(bad)
    assert c == []
    assert core.advise("mp3-v0", c)[0].level == "warn"
    assert core.estimate_size_mb(c, "m4a", 100) is None


def test_unknown_profile_is_rejected(cands):
    assert core.advise("nope", cands)[0].level == "warn"
    with pytest.raises(ValueError):
        core.build_opts(outdir="/tmp/x", profile_key="nope", cookies=None,
                        embed_thumbnail=True, embed_metadata=True, normalize=False)


def test_copy_estimates_use_advertised_filesize(cands):
    assert core.estimate_size_mb(cands, "m4a", 212.0) == pytest.approx(3_420_000 / 1048576)
    assert core.estimate_size_mb(cands, "original", 212.0) == pytest.approx(3_460_000 / 1048576)


def test_transcode_estimates_modelled_from_duration(cands):
    assert core.estimate_size_mb(cands, "mp3-320", 212.0) == pytest.approx(212 * 320_000 / 8 / 1048576)
    assert core.estimate_size_mb(cands, "flac", 212.0) > core.estimate_size_mb(cands, "mp3-320", 212.0)


def test_transcode_smaller_than_flac_and_bigger_than_copy(cands):
    copy_mb = core.estimate_size_mb(cands, "m4a", 212.0)
    v0 = core.estimate_size_mb(cands, "mp3-v0", 212.0)
    assert copy_mb < v0 < core.estimate_size_mb(cands, "flac", 212.0)


@pytest.mark.parametrize("profile,src_ext,expected", [
    ("original", "m4a", "m4a"), ("original", "webm", "webm"), ("original", None, "webm"),
    ("m4a", "webm", "m4a"), ("mp3-v0", "webm", "mp3"), ("flac", "webm", "flac")])
def test_resolved_container(profile, src_ext, expected):
    assert core.resolved_container(profile, src_ext) == expected


def test_original_on_m4a_source_still_embeds_thumbnail():
    keys = [p["key"] for p in core.build_postprocessors("original", source_ext="m4a")]
    assert "EmbedThumbnail" in keys


def test_copy_profiles_have_no_extract_audio_pp():
    for k in ("original", "m4a"):
        assert "FFmpegExtractAudio" not in [p["key"] for p in core.build_postprocessors(k)]


def test_transcode_profiles_emit_correct_quality_flag():
    pp = {p["key"]: p for p in core.build_postprocessors("mp3-v0")}
    assert pp["FFmpegExtractAudio"]["preferredquality"] == "0"
    pp = {p["key"]: p for p in core.build_postprocessors("mp3-320")}
    assert pp["FFmpegExtractAudio"]["preferredquality"] == "320"


def test_normalize_adds_loudnorm_only_when_asked():
    assert core.postprocessor_args(False) == {}
    assert "loudnorm" in core.postprocessor_args(True)["extractaudio"][0]


def test_build_opts_omits_unused_keys():
    o = core.build_opts(outdir="/tmp/ap1", profile_key="mp3-v0", cookies=None,
                        embed_thumbnail=True, embed_metadata=True, normalize=True)
    assert "cookiefile" not in o and "progress_hooks" not in o
    assert o["windowsfilenames"] is True


def test_build_opts_wires_cookies_and_hooks():
    o = core.build_opts(outdir="/tmp/ap2", profile_key="m4a", cookies="/secrets/cookies.txt",
                        embed_thumbnail=True, embed_metadata=True, normalize=False,
                        progress=lambda d: None, pp_progress=lambda d: None)
    assert o["cookiefile"] == "/secrets/cookies.txt"
    assert "progress_hooks" in o and "postprocessor_hooks" in o
    assert "postprocessor_args" not in o


def test_format_selector_prefers_native_aac_for_m4a():
    assert core.format_selector("m4a").startswith("bestaudio[ext=m4a]")
    assert core.format_selector("mp3-v0") == "bestaudio/best"


@pytest.mark.parametrize("raw,expected", [
    ("Some Song <Official Video> | 2026", "Some Song _Official Video_ _ 2026"),
    ("Bad/Path:Name?.mp3", "Bad_Path_Name_.mp3"),
    ("", "audio"), ("...", "audio"),
    ("Dots.and-dashes_ok (live) [hq].mp3", "Dots.and-dashes_ok (live) [hq].mp3")])
def test_safe_filename(raw, expected):
    assert core.safe_filename(raw) == expected


def test_safe_filename_caps_length():
    assert len(core.safe_filename("x" * 300)) == 180


@pytest.mark.parametrize("profile,got,src,flagged", [
    ("m4a", "aac", "mp4a.40.2", False),
    ("m4a", "mp4a.40.2", "mp4a.40.2", False),
    ("m4a", "vorbis", "mp4a.40.2", True),
    ("original", "opus", "opus", False),
    ("original", "vorbis", "opus", True),
    ("mp3-v0", "mp3", "opus", False),
    ("nope", "x", "y", False),
    ("m4a", None, "aac", False)])
def test_check_generation(profile, got, src, flagged):
    msg = verify.check_generation(profile, verify.Verified(ok=True, codec=got), src)
    assert (msg is not None) is flagged


def test_check_generation_message_is_actionable():
    msg = verify.check_generation("m4a", verify.Verified(ok=True, codec="vorbis"), "mp4a.40.2")
    assert "AAC" in msg and "re-encoded" in msg


def test_embed_thumbnail_runs_after_extract_audio():
    for k in ("mp3-v0", "mp3-320", "flac"):
        keys = [p["key"] for p in core.build_postprocessors(k)]
        assert keys.index("FFmpegExtractAudio") < keys.index("EmbedThumbnail")


def test_copy_profiles_have_no_extract_audio_and_embed_thumbnail():
    for k in ("original", "m4a"):
        keys = [p["key"] for p in core.build_postprocessors(k, source_ext="m4a")]
        assert "FFmpegExtractAudio" not in keys
        assert keys.index("EmbedThumbnail") < keys.index("FFmpegMetadata")


def test_opus_profile_skips_thumbnail_but_keeps_metadata():
    keys = [p["key"] for p in core.build_postprocessors("opus")]
    assert "EmbedThumbnail" not in keys
    assert "FFmpegThumbnailsConvertor" not in keys
    assert "FFmpegMetadata" in keys
    assert keys.index("FFmpegExtractAudio") == 0
