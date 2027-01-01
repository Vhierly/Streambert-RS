use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;
use streambert_core::storage::Storage;
use streambert_core::url_guard::UrlPolicy;
use streambert_media::external::{
    build_launch_args, build_launch_args_with_allowed_origin, ExternalPlayerKind,
};
use streambert_media::ffmpeg::{
    container_requires_remux, ensure_ffmpeg_from_url, filename_suggests_audio_remux,
    filename_suggests_hevc, parse_ffmpeg_probe_output, spawn_remux_process_with_hint,
};
use streambert_media::progress::{
    clear_watch_progress, get_watch_progress, list_watch_progress, progress_key,
    remove_watch_progress, save_watch_progress, WatchProgress,
};
use streambert_media::server::{
    LocalMediaServer, MAX_REGISTERED_MEDIA_FILES, MAX_REGISTERED_SUBTITLES,
};
use streambert_media::skip::{SkipClient, SkipKind};
use streambert_media::stremio::{
    build_magnet_uri, build_stream_url, detect_stream_quality, load_addons, normalize_addon_url,
    remove_addon, toggle_addon, upsert_addon, StremioAddon, StremioClient,
};
use streambert_media::subtitles::{
    parse_vtt_cues, shift_vtt_timestamps, srt_to_vtt, SubtitleSearchClient,
};
use streambert_media::torrent::{
    default_p2p_session_options, enrich_magnet_uri, enrich_magnet_uri_with_filter,
    extract_magnet_network_urls, p2p_privacy_notice, sanitize_magnet_uri, select_video_file,
    MagnetStreamer, DEFAULT_PUBLIC_TRACKERS,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn test_srt_and_ass_conversion_shift_and_cue_parsing() {
    let srt = "\u{FEFF}1\r\n00:00:01,500 --> 00:00:04,250\r\n<i>Hello</i>, world!\r\nSecond line\r\n\r\n2\r\n00:00:05,000 --> 00:00:07,000\r\nNext cue\r\n";
    let vtt = srt_to_vtt(srt);
    assert!(vtt.starts_with("WEBVTT\n\n"));
    assert!(vtt.contains("00:00:01.500 --> 00:00:04.250"));
    assert!(vtt.contains("Hello, world!\nSecond line"));

    let shifted = shift_vtt_timestamps(&vtt, -2.0);
    assert!(shifted.contains("00:00:00.000 --> 00:00:02.250"));
    assert!(shifted.contains("00:00:03.000 --> 00:00:05.000"));

    let cues = parse_vtt_cues(&shifted);
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "Hello, world!\nSecond line");
    assert!((cues[1].start_secs - 3.0).abs() < 0.01);

    let ass = "[Script Info]\nTitle: Demo\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:10.00,0:00:12.50,Default,,0,0,0,,{\\an8}First\\NLine\n";
    let ass_vtt = srt_to_vtt(ass);
    let ass_cues = parse_vtt_cues(&ass_vtt);
    assert_eq!(ass_cues.len(), 1);
    assert_eq!(ass_cues[0].text, "First\nLine");
}

#[test]
fn vtt_parse_handles_whitespace_separators_identifier_prefixes_and_br_tags() {
    let whitespace_separated =
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello\n \n00:00:03.000 --> 00:00:04.000\nWorld\n";
    let cues = parse_vtt_cues(whitespace_separated);
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].text, "Hello");
    assert_eq!(cues[1].text, "World");
    assert!((cues[1].start_secs - 3.0).abs() < 0.01);

    let identified = "WEBVTT\n\nNOTEWORTHY\n00:00:01.000 --> 00:00:02.000\nFirst\n\nSTYLED\n00:00:03.000 --> 00:00:04.000\nSecond\n\nNOTE comment\nignored\n\nSTYLE\n::cue { color: red }\n\n00:00:05.000 --> 00:00:06.000\nThird\n";
    let cues = parse_vtt_cues(identified);
    assert_eq!(cues.len(), 3);
    assert_eq!(cues[0].text, "First");
    assert_eq!(cues[1].text, "Second");
    assert_eq!(cues[2].text, "Third");

    let br_vtt =
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello<br>world and <br/>again<i>!</i>\n";
    let cues = parse_vtt_cues(br_vtt);
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "Hello\nworld and \nagain!");

    let srt_with_br = "1\n00:00:01,000 --> 00:00:02,000\nHello<br>world\n";
    let cues = parse_vtt_cues(&srt_to_vtt(srt_with_br));
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "Hello\nworld");
}

#[test]
fn ass_dialogue_keeps_commas_and_uses_timestamps_after_text() {
    for (format, dialogue) in [
        (
            "Layer, Start, End, Text, Style",
            "0,0:00:01.00,0:00:02.50,Hello, world,Default",
        ),
        (
            "Text, Style, Start, End",
            "Hello, world,Default,0:00:01.00,0:00:02.50",
        ),
        (
            "Layer, Start, Text, End, Style",
            "0,0:00:01.00,Hello, world,0:00:02.50,",
        ),
        ("Start, End, Text", "0:00:01.00,0:00:02.50,Hello, world"),
    ] {
        let ass = format!("[Events]\nFormat: {format}\nDialogue: {dialogue}\n");
        let cues = parse_vtt_cues(&srt_to_vtt(&ass));
        assert_eq!(cues.len(), 1, "{format}");
        assert_eq!(cues[0].text, "Hello, world", "{format}");
        assert_eq!(
            (cues[0].start_secs, cues[0].end_secs),
            (1.0, 2.5),
            "{format}"
        );
    }
}

#[test]
fn ass_dialogue_preserves_commas_in_overrides_and_skips_incomplete_rows() {
    let ass = r"[Events]
Format: Start, Text, End, Style
Dialogue: 0:00:00.00,short
Dialogue: 0:00:01.00,{\pos(10,20)}One, two,\Nthree,0:00:02.00,Default
";
    let cues = parse_vtt_cues(&srt_to_vtt(ass));
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "One, two,\nthree");
}

#[tokio::test]
async fn test_stremio_addon_manifest_streams_and_persistence() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/addon/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "org.example.direct",
            "name": "Example Direct Streams",
            "version": "1.2.0",
            "description": "Test addon",
            "resources": ["stream"],
            "types": ["movie", "series"]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/addon/stream/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "streams": [
                {
                    "name": "P2P",
                    "title": "Dune Part Two 720p\n🌱 42",
                    "infoHash": "0123456789abcdef0123456789abcdef01234567",
                    "sources": ["tracker:udp://tracker.example:80/announce"]
                },
                {
                    "name": "Direct CDN",
                    "title": "Dune Part Two 1080p",
                    "url": "https://cdn.example.invalid/dune/master.m3u8",
                    "behaviorHints": {
                        "proxyHeaders": {
                            "request": {
                                "Referer": "https://cdn.example.invalid/\r\nInjected: bad"
                            }
                        }
                    }
                },
                {
                    "name": "External",
                    "title": "4K Browser Watch",
                    "externalUrl": "https://watch.example.invalid/dune"
                },
                {
                    "name": "Broken Hash",
                    "title": "Dune Part Two 1080p",
                    "infoHash": "not-a-valid-info-hash"
                }
            ]
        })))
        .mount(&server)
        .await;

    let (manifest_url, base_url) = normalize_addon_url(&format!("{}/addon", server.uri())).unwrap();
    assert_eq!(
        manifest_url,
        format!("{}/addon/manifest.json", server.uri())
    );
    assert_eq!(base_url, format!("{}/addon", server.uri()));
    let (query_manifest, query_base) =
        normalize_addon_url("HTTPS://Addon.Example/addon?key=abc").unwrap();
    assert_eq!(
        query_manifest,
        "https://addon.example/addon/manifest.json?key=abc"
    );
    assert_eq!(query_base, "https://addon.example/addon?key=abc");
    let query_stream =
        build_stream_url(&query_base, MediaKind::Movie, "tt15239678", None, None).unwrap();
    assert_eq!(
        query_stream,
        "https://addon.example/addon/stream/movie/tt15239678.json?key=abc"
    );
    assert_eq!(detect_stream_quality("Movie 2160p WEB-DL"), "4K");
    assert!(build_stream_url(&base_url, MediaKind::Movie, "bad-id", None, None).is_err());

    let client =
        StremioClient::with_url_policy(reqwest::Client::new(), UrlPolicy::AllowLoopbackForTests);
    let addon = client
        .fetch_manifest(&format!("{}/addon", server.uri()))
        .await
        .unwrap();
    assert_eq!(addon.id, "org.example.direct");

    let storage = Storage::open_in_memory().unwrap();
    upsert_addon(&storage, addon.clone()).unwrap();
    assert_eq!(load_addons(&storage).unwrap().len(), 1);

    let streams = client
        .fetch_streams(
            &load_addons(&storage).unwrap(),
            MediaKind::Movie,
            "tt15239678",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(streams.len(), 3);
    assert_eq!(streams[0].quality, "1080p");
    assert!(streams[0].is_hls);
    assert_eq!(
        streams[0].headers.get("Referer").map(String::as_str),
        Some("https://cdn.example.invalid/Injected: bad")
    );
    assert_eq!(streams[1].seeds, 42);
    assert!(streams[1]
        .magnet_uri
        .as_deref()
        .unwrap()
        .starts_with("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
    assert_eq!(
        streams[2].external_url.as_deref(),
        Some("https://watch.example.invalid/dune")
    );

    let ping = client.ping_addon(&addon).await;
    assert!(ping.ok);

    let toggled = toggle_addon(&storage, &addon.id, false).unwrap();
    assert!(!toggled[0].enabled);
    assert!(remove_addon(&storage, &addon.id).unwrap().is_empty());
    assert!(build_magnet_uri("short", "Bad", &[]).is_none());
}

#[tokio::test]
async fn test_skip_client_introdb_and_aniskip() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/media"))
        .and(query_param("tmdb_id", "209867"))
        .and(query_param("season", "1"))
        .and(query_param("episode", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "intro": [{ "start_ms": 15000, "end_ms": 105000 }],
            "outro": [{ "start_ms": 1300000, "end_ms": 1390000 }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/v2/skip-times/52991/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "found": true,
            "results": [
                { "skipType": "op", "interval": { "startTime": 12.5, "endTime": 102.5 } },
                { "skipType": "ed", "interval": { "startTime": 1320.0, "endTime": 1410.0 } }
            ]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/segments"))
        .and(query_param("imdb_id", "tt0903747"))
        .and(query_param("season", "1"))
        .and(query_param("episode", "2"))
        .and(query_param("duration", "2880"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "imdb_id": "tt0903747",
            "season": 1,
            "episode": 2,
            "segments": {
                "intro": { "start_ms": 61000, "end_ms": 91000, "confidence": 0.93 },
                "recap": null,
                "outro": { "start_ms": 2760000, "end_ms": 2820000, "confidence": 0.88 },
                "preview": { "start_ms": 2830000, "end_ms": 2870000 }
            }
        })))
        .mount(&server)
        .await;

    let skip = SkipClient::with_all_bases(
        reqwest::Client::new(),
        format!("{}/v2", server.uri()),
        format!("{}/v1", server.uri()),
        format!("{}/api", server.uri()),
    );

    let skipdb_segs = skip.fetch_skipdb("tt0903747", 1, 2, Some(2880)).await;
    assert_eq!(skipdb_segs.len(), 3);
    assert_eq!(skipdb_segs[0].kind, SkipKind::Intro);
    assert!((skipdb_segs[0].start_secs - 61.0).abs() < 0.01);
    assert!((skipdb_segs[0].end_secs - 91.0).abs() < 0.01);
    assert_eq!(skipdb_segs[1].kind, SkipKind::Outro);
    assert_eq!(skipdb_segs[2].kind, SkipKind::Preview);

    // Invalid IMDb ID or 404 yields empty gracefully without errors.
    assert!(skip.fetch_skipdb("", 1, 2, None).await.is_empty());
    assert!(skip.fetch_skipdb("tt9999999", 1, 1, None).await.is_empty());

    let tv_skips = skip.fetch_introdb(209867, 1, 2).await;
    assert_eq!(tv_skips.len(), 2);
    assert_eq!(tv_skips[0].kind, SkipKind::Intro);
    assert!((tv_skips[0].start_secs - 15.0).abs() < 0.01);

    let anime_skips = skip.fetch_aniskip(52991, 2, Some(1440)).await;
    assert_eq!(anime_skips.len(), 2);
    assert_eq!(anime_skips[1].kind, SkipKind::Outro);
    assert!((anime_skips[1].end_secs - 1410.0).abs() < 0.01);
}

#[tokio::test]
async fn test_local_media_server_range_requests_subtitles_and_404() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("sample.mp4");
    std::fs::write(&video_path, b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ").unwrap();

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&video_path).unwrap();
    assert_eq!(media.mime_type, "video/mp4");
    assert_eq!(media.size_bytes, 36);

    let client = reqwest::Client::new();

    let full = client.get(&media.url).send().await.unwrap();
    assert_eq!(full.status().as_u16(), 200);
    assert_eq!(full.headers().get("accept-ranges").unwrap(), "bytes");
    assert_eq!(
        full.text().await.unwrap(),
        "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    );

    let partial = client
        .get(&media.url)
        .header("Range", "bytes=10-15")
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status().as_u16(), 206);
    assert_eq!(
        partial.headers().get("content-range").unwrap(),
        "bytes 10-15/36"
    );
    assert_eq!(partial.text().await.unwrap(), "ABCDEF");

    let invalid_range = client
        .get(&media.url)
        .header("Range", "bytes=999-1000")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid_range.status().as_u16(), 416);

    let sub = server
        .register_subtitle_content("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHi\n".to_owned());
    let sub_resp = client.get(&sub.url).send().await.unwrap();
    assert_eq!(sub_resp.status().as_u16(), 200);
    assert!(sub_resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/vtt"));

    let missing = client
        .get(format!("{}/media/nonexistent", server.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404);

    // Ensure HEAD returns headers cleanly with empty body
    let addr = server.base_url().replace("http://", "");
    let mut raw = TcpStream::connect(&addr).await.unwrap();
    let head_req = format!(
        "HEAD /media/{} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n",
        media.token
    );
    raw.write_all(head_req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    raw.read_to_end(&mut buf).await.unwrap();
    let resp_str = String::from_utf8_lossy(&buf);
    assert!(resp_str.starts_with("HTTP/1.1 200 OK"));
    assert!(resp_str.contains("Content-Length: 36"));
}

#[test]
fn test_external_player_args_sanitization_and_watch_progress() {
    let args = build_launch_args(
        ExternalPlayerKind::Mpv,
        "https://cdn.example.invalid/stream.m3u8",
        Some(125.7),
        Some("Frieren\r\nInjected"),
        Some("https://cdn.example.invalid/"),
    )
    .unwrap();
    assert_eq!(
        args,
        vec![
            "--start=125",
            "--force-media-title=FrierenInjected",
            "--referrer=https://cdn.example.invalid/",
            "--",
            "https://cdn.example.invalid/stream.m3u8",
        ]
    );

    assert!(build_launch_args(
        ExternalPlayerKind::Vlc,
        "javascript:alert(1)",
        None,
        None,
        None
    )
    .is_err());

    let dir = tempdir().unwrap();
    let bad_ext = dir.path().join("notes.txt");
    std::fs::write(&bad_ext, "nope").unwrap();
    assert!(build_launch_args(
        ExternalPlayerKind::Mpv,
        &bad_ext.to_string_lossy(),
        None,
        None,
        None
    )
    .is_err());

    let missing = PathBuf::from(dir.path()).join("missing.mp4");
    assert!(build_launch_args(
        ExternalPlayerKind::Mpv,
        &missing.to_string_lossy(),
        None,
        None,
        None
    )
    .is_err());

    let storage = Storage::open_in_memory().unwrap();
    let key = progress_key(MediaKind::Tv, 209867, Some(1), Some(3));
    assert_eq!(key, "tv:209867:s1e3");

    let saved = save_watch_progress(
        &storage,
        WatchProgress {
            key: key.clone(),
            media_kind: MediaKind::Tv,
            tmdb_id: 209867,
            season: Some(1),
            episode: Some(3),
            position_secs: 420.5,
            duration_secs: 1440.0,
            updated_at: 1_700_000_123,
            title: "Frieren: Beyond Journey's End".to_owned(),
            poster_path: Some("/frieren.jpg".to_owned()),
            backdrop_path: Some("/frieren-bg.jpg".to_owned()),
            episode_name: Some("Killing Magic".to_owned()),
        },
    )
    .unwrap();
    assert_eq!(saved.key, key);
    let loaded = get_watch_progress(&storage, &key).unwrap().unwrap();
    assert!((loaded.position_secs - 420.5).abs() < 0.01);
    assert_eq!(loaded.title, "Frieren: Beyond Journey's End");
    assert_eq!(list_watch_progress(&storage).unwrap().len(), 1);
    assert!(remove_watch_progress(&storage, &key).unwrap().is_empty());

    save_watch_progress(
        &storage,
        WatchProgress {
            key: key.clone(),
            media_kind: MediaKind::Tv,
            tmdb_id: 209867,
            season: Some(1),
            episode: Some(4),
            position_secs: 120.0,
            duration_secs: 1440.0,
            updated_at: 1_700_000_200,
            title: "Frieren: Beyond Journey's End".to_owned(),
            poster_path: None,
            backdrop_path: None,
            episode_name: None,
        },
    )
    .unwrap();
    assert_eq!(list_watch_progress(&storage).unwrap().len(), 1);
    clear_watch_progress(&storage).unwrap();
    assert!(list_watch_progress(&storage).unwrap().is_empty());
}

#[test]
fn test_magnet_enrichment_and_video_file_selection() {
    assert!(enrich_magnet_uri("https://example.com/file.torrent").is_err());
    assert!(enrich_magnet_uri("magnet:?dn=NoHash").is_err());

    let enriched = enrich_magnet_uri(
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Demo&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce",
    )
    .unwrap();
    assert_eq!(
        enriched
            .matches("udp%3A%2F%2Ftracker.opentrackr.org%3A1337")
            .count(),
        1
    );
    assert!(enriched.contains("open.stealth.si"));

    let files = vec![
        (0, "README.nfo".to_owned(), 1024),
        (1, "Sample/sample.mkv".to_owned(), 50_000_000),
        (2, "Season 01/S01E01.mkv".to_owned(), 800_000_000),
        (3, "Season 01/S01E02.mp4".to_owned(), 950_000_000),
    ];

    // Respects explicit Stremio fileIdx
    let picked_ep1 = select_video_file(&files, Some(2)).unwrap();
    assert_eq!(picked_ep1.0, 2);

    // Ignores sample.mkv and picks largest non-sample video when fileIdx is absent
    let picked_largest = select_video_file(&files, None).unwrap();
    assert_eq!(picked_largest.0, 3);
}

#[test]
fn test_ffmpeg_probe_parser_audio_remux_and_embedded_subs() {
    let sample_stderr = r#"
Input #0, matroska,webm, from 'http://127.0.0.1:4555/torrent/abc':
  Duration: 02:46:10.50, start: 0.000000, bitrate: 8120 kb/s
  Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv), 1920x1080
  Stream #0:1(eng): Audio: eac3, 48000 Hz, 5.1(side), fltp, 640 kb/s (default)
  Stream #0:2(jpn): Audio: aac (LC), 48000 Hz, stereo, fltp, 192 kb/s
  Stream #0:3(ind): Subtitle: subrip (default)
  Stream #0:4(eng): Subtitle: ass (forced)
"#;

    let probe = parse_ffmpeg_probe_output(sample_stderr);
    assert!((probe.duration_secs - 9970.5).abs() < 0.1);
    assert_eq!(probe.video_codec, "hevc");
    assert!(!probe.needs_video_transcode);
    assert!(probe.needs_audio_remux);
    assert_eq!(probe.audio_tracks.len(), 2);
    assert!(probe.audio_tracks[0].needs_remux);
    assert_eq!(probe.audio_tracks[0].codec, "eac3");
    assert!(!probe.audio_tracks[1].needs_remux);
    assert_eq!(probe.embedded_subs.len(), 2);
    assert_eq!(probe.embedded_subs[0].lang, "ind");
    assert_eq!(probe.embedded_subs[1].lang, "eng");
    assert!(probe.embedded_subs[1].label.contains("(Forced)"));
}

#[tokio::test]
async fn test_online_subtitle_search_and_vtt_fetch() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "subtitles": [
                { "id": "s1", "lang": "eng", "url": format!("{}/sub/en.srt", server.uri()) },
                { "id": "s2", "lang": "ind", "url": format!("{}/sub/id.srt", server.uri()) }
            ]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/sub/id.srt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("1\r\n00:00:02,000 --> 00:00:04,500\r\nHalo dunia\r\n"),
        )
        .mount(&server)
        .await;

    let client = SubtitleSearchClient::with_base(reqwest::Client::new(), server.uri());
    let results = client
        .search(MediaKind::Movie, "tt15239678", None, None, &[])
        .await;
    assert_eq!(results.len(), 2);
    // Indonesian should be prioritized first
    assert_eq!(results[0].lang, "id");
    assert_eq!(results[0].lang_label, "Indonesian");
    assert_eq!(results[1].lang, "en");

    let vtt = client.fetch_vtt(&results[0].url).await.unwrap();
    assert!(vtt.starts_with("WEBVTT\n\n"));
    assert!(vtt.contains("00:00:02.000 --> 00:00:04.500"));
    assert!(vtt.contains("Halo dunia"));
}

#[test]
fn test_ffmpeg_probe_multi_audio_forces_single_track_remux() {
    let sample_stderr = r#"
  Duration: 00:24:10.00, start: 0.000000, bitrate: 3200 kb/s
  Stream #0:0(jpn): Video: h264 (High), yuv420p(tv, bt709, progressive), 1920x1080
  Stream #0:1(jpn): Audio: aac (LC), 48000 Hz, stereo, fltp
    Metadata:
      title           : Japanese
  Stream #0:2(eng): Audio: aac (LC), 48000 Hz, stereo, fltp
    Metadata:
      title           : English Dub
"#;

    let probe = parse_ffmpeg_probe_output(sample_stderr);
    assert_eq!(probe.audio_tracks.len(), 2);
    assert!(probe.needs_audio_remux);
    assert!(probe.audio_tracks[0].label.contains("Japanese"));
    assert!(probe.audio_tracks[1].label.contains("English Dub"));
}

#[test]
fn test_ffmpeg_probe_preserves_sub_idx_past_pgs_bitmap_tracks() {
    let sample_stderr = r#"
  Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv), 1920x1080
  Stream #0:1(eng): Audio: eac3, 48000 Hz, 5.1(side), fltp
  Stream #0:2(eng): Subtitle: hdmv_pgs_subtitle
  Stream #0:3(ind): Subtitle: subrip
    Metadata:
      title           : Indonesian Full
"#;

    let probe = parse_ffmpeg_probe_output(sample_stderr);
    assert_eq!(probe.embedded_subs.len(), 1);
    assert_eq!(probe.embedded_subs[0].sub_idx, 1);
    assert_eq!(probe.embedded_subs[0].lang, "ind");
    assert!(probe.embedded_subs[0].label.contains("Indonesian Full"));
}

#[test]
fn test_filename_heuristics_and_dv_hevc_copy_remux() {
    assert!(filename_suggests_audio_remux(
        "The.Man.with.the.Bag.2026.MULTi.2160p.AMZN.WEB-DL.DV.HDR.H.265.DDP5.1.Atmos-K83.mp4"
    ));
    assert!(filename_suggests_hevc(
        "The.Man.with.the.Bag.2026.2160p.AMZN.WEB-DL.DDP5.1.Atmos.H.265-playWEB.mkv"
    ));

    let dv_stderr = r#"
  Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160, dvh1 (Dolby Vision Profile 8.1)
  Stream #0:1(eng): Audio: eac3 (Dolby Digital Plus + Dolby Atmos), 48000 Hz, 5.1(side), fltp
  Stream #0:2(fra): Audio: eac3 (Dolby Digital Plus + Dolby Atmos), 48000 Hz, 5.1(side), fltp
"#;

    let probe = parse_ffmpeg_probe_output(dv_stderr);
    assert_eq!(probe.video_codec, "hevc");
    assert!(!probe.needs_video_transcode);
    assert!(probe.needs_audio_remux);
    assert_eq!(probe.audio_tracks.len(), 2);
}

#[tokio::test]
async fn test_media_server_host_cors_ranges_m3u8_block_and_shutdown() {
    let dir = tempdir().unwrap();
    let m3u8_path = dir.path().join("evil.m3u8");
    std::fs::write(&m3u8_path, "#EXTM3U\n").unwrap();

    let video_path = dir.path().join("clip.mp4");
    std::fs::write(&video_path, b"0123456789ABCDEF").unwrap();

    let empty_path = dir.path().join("empty.mp4");
    std::fs::write(&empty_path, b"").unwrap();

    let server = LocalMediaServer::start().await.unwrap();
    assert!(server.register_media_file(&m3u8_path).is_err());

    let media = server.register_media_file(&video_path).unwrap();
    let empty_media = server.register_media_file(&empty_path).unwrap();
    let client = reqwest::Client::new();

    // Reject spoofed Host header (DNS rebinding guard)
    let addr = server.base_url().replace("http://", "");
    let mut raw = TcpStream::connect(&addr).await.unwrap();
    raw.write_all(
        format!(
            "GET /media/{} HTTP/1.1\r\nHost: evil.attacker\r\n\r\n",
            media.token
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    raw.read_to_end(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 403 Forbidden"));

    // Allow listed Tauri origin and expose range headers
    let cors_ok = client
        .get(&media.url)
        .header("Origin", "http://tauri.localhost")
        .header("Range", "Bytes=10-")
        .send()
        .await
        .unwrap();
    assert_eq!(cors_ok.status().as_u16(), 206);
    assert_eq!(
        cors_ok
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "http://tauri.localhost"
    );
    assert!(cors_ok
        .headers()
        .get("access-control-expose-headers")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("Content-Range"));
    assert_eq!(cors_ok.text().await.unwrap(), "ABCDEF");

    // Reject untrusted Origin
    let cors_bad = client
        .get(&media.url)
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(cors_bad.status().as_u16(), 403);

    // Multi-range returns multipart/byteranges
    let multi = client
        .get(&media.url)
        .header("Range", "bytes=0-2, 10-12")
        .send()
        .await
        .unwrap();
    assert_eq!(multi.status().as_u16(), 206);
    let ctype = multi
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(ctype.starts_with("multipart/byteranges; boundary="));
    let multi_body = multi.text().await.unwrap();
    assert!(multi_body.contains("012"));
    assert!(multi_body.contains("ABC"));

    // Zero-length file with Range header returns 416
    let empty_range = client
        .get(&empty_media.url)
        .header("Range", "bytes=0-0")
        .send()
        .await
        .unwrap();
    assert_eq!(empty_range.status().as_u16(), 416);

    server.shutdown().await;
}

#[tokio::test]
async fn test_ensure_ffmpeg_sha256_verification_and_cover_art_probe() {
    let probe = parse_ffmpeg_probe_output(
        r#"
  Stream #0:0(eng): Video: h264 (High), yuv420p, 1920x1080
  Stream #0:1: Video: mjpeg, yuvj444p, 600x900 (attached pic)
  Stream #0:2(eng): Audio: aac (LC), 48000 Hz, stereo, fltp
"#,
    );
    assert_eq!(probe.video_codec, "h264");
    assert!(!probe.needs_video_transcode);

    let server = MockServer::start().await;
    let mut payload = b"MZ".to_vec();
    payload.extend_from_slice(b"test-ffmpeg-binary-payload");
    let expected_sha = Sha256::digest(&payload)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    Mock::given(method("GET"))
        .and(path("/ffmpeg-good"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let http = reqwest::Client::new();

    // Bad hash fails and cleans temp files
    let bad = ensure_ffmpeg_from_url(
        &http,
        dir.path(),
        &format!("{}/ffmpeg-good", server.uri()),
        &"0".repeat(64),
    )
    .await;
    assert!(bad.is_err());
    let bin_dir = dir.path().join("bin");
    let leftover_tmps: Vec<_> = std::fs::read_dir(&bin_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftover_tmps.is_empty());

    // Valid SHA-256 succeeds
    let installed = ensure_ffmpeg_from_url(
        &http,
        dir.path(),
        &format!("{}/ffmpeg-good", server.uri()),
        &expected_sha,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&installed).unwrap(), payload);
}

#[tokio::test]
async fn test_media_server_remux_returns_500_when_ffmpeg_fails() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("sample.mkv");
    std::fs::write(&video_path, b"not-real-mkv").unwrap();

    // Point ffmpeg_bin to a non-executable or non-existent path so spawn fails cleanly
    let fake_ffmpeg = dir.path().join("missing-ffmpeg");
    let server = LocalMediaServer::start().await.unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg);
    let media = server.register_media_file(&video_path).unwrap();

    let resp = reqwest::Client::new()
        .get(media.remux_url.as_ref().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 500);
}

#[tokio::test]
async fn test_stremio_base32_headers_skip_nan_subtitles_and_progress_season_zero() {
    // Base32 infoHash accepted; arbitrary tracker schemes dropped
    let b32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let magnet = build_magnet_uri(
        b32,
        "Demo",
        &[
            "tracker:udp://tracker.example:80/announce".to_owned(),
            "tracker:file:///etc/passwd".to_owned(),
        ],
    )
    .unwrap();
    assert!(magnet.contains(b32));
    assert!(magnet.contains("tracker.example"));
    assert!(!magnet.contains("passwd"));

    // Fragment preserved when enriching magnet URI
    let enriched = enrich_magnet_uri(&format!("magnet:?xt=urn:btih:{b32}#frag")).unwrap();
    assert!(enriched.ends_with("#frag"));

    // Season 0 preserved in stream URL and watch progress key
    let stream_url = build_stream_url(
        "https://addon.example",
        MediaKind::Tv,
        "tt1234567",
        Some(0),
        Some(1),
    )
    .unwrap();
    assert!(stream_url.contains("tt1234567%3A0%3A1.json"));
    assert_eq!(
        progress_key(MediaKind::Tv, 99, Some(0), Some(1)),
        "tv:99:s0e1"
    );

    // Watch progress truncation keeps newest entries by updated_at
    let storage = Storage::open_in_memory().unwrap();
    for i in 1..=205_i64 {
        save_watch_progress(
            &storage,
            WatchProgress {
                key: format!("movie:{i}"),
                media_kind: MediaKind::Movie,
                tmdb_id: i as u64,
                season: None,
                episode: None,
                position_secs: 10.0,
                duration_secs: 100.0,
                updated_at: i,
                title: format!("Movie {i}"),
                poster_path: None,
                backdrop_path: None,
                episode_name: None,
            },
        )
        .unwrap();
    }
    // Saving an older timestamp must not evict entry 205
    save_watch_progress(
        &storage,
        WatchProgress {
            key: "movie:old".to_owned(),
            media_kind: MediaKind::Movie,
            tmdb_id: 9999,
            season: None,
            episode: None,
            position_secs: 5.0,
            duration_secs: 100.0,
            updated_at: 1,
            title: "Old".to_owned(),
            poster_path: None,
            backdrop_path: None,
            episode_name: None,
        },
    )
    .unwrap();
    let list = list_watch_progress(&storage).unwrap();
    assert_eq!(list.len(), 200);
    assert_eq!(list[0].key, "movie:205");
    assert!(list.iter().all(|e| e.key != "movie:old"));

    // Subtitle edge cases: whitespace separator, single-digit hour padding, math < >, ASS {\p1}, NaN shift
    let srt =
        "1\n0:00:01,500 --> 0:00:03,000\n<i>3 < 5</i>\n \n2\n00:00:04,000 --> 00:00:06,000\nNext\n";
    let vtt = srt_to_vtt(srt);
    assert!(vtt.contains("00:00:01.500 --> 00:00:03.000"));
    assert!(vtt.contains("3 < 5"));
    assert!(vtt.contains("Next"));
    assert_eq!(shift_vtt_timestamps(&vtt, f64::NAN), vtt);

    let ass_draw = "[Script Info]\n[Events]\nFormat: Layer, Start, End, Text\nDialogue: 0,0:00:01.00,0:00:02.00,{\\p1}m 0 0 l 100 100{\\p0}Clean\n";
    let ass_vtt = srt_to_vtt(ass_draw);
    assert!(ass_vtt.contains("Clean"));
    assert!(!ass_vtt.contains("m 0 0"));

    // Stremio CRLF header key & addon type filtering + Skip NaN/negative guard
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/stream/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "streams": [{
                "title": "Valid",
                "url": "https://cdn.example.invalid/video.mp4",
                "behaviorHints": {
                    "proxyHeaders": {
                        "request": {
                            "Bad\r\nKey": "val",
                            "Referer": "https://cdn.example.invalid/"
                        }
                    }
                }
            }]
        })))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/media"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "intro": [
                { "start_ms": -5000, "end_ms": 5000 },
                { "start_ms": 10000, "end_ms": 40000 }
            ]
        })))
        .mount(&mock)
        .await;

    let stremio =
        StremioClient::with_url_policy(reqwest::Client::new(), UrlPolicy::AllowLoopbackForTests);
    let addon = StremioAddon {
        id: "a1".to_owned(),
        name: "A1".to_owned(),
        version: "1.0.0".to_owned(),
        description: String::new(),
        logo: None,
        manifest_url: format!("{}/manifest.json", mock.uri()),
        base_url: mock.uri(),
        types: vec!["movie".to_owned()],
        enabled: true,
    };
    let streams = stremio
        .fetch_streams(&[addon], MediaKind::Movie, "tt15239678", None, None)
        .await
        .unwrap();
    assert_eq!(streams.len(), 1);
    assert!(!streams[0].headers.contains_key("Bad\r\nKey"));
    assert!(streams[0].headers.contains_key("Referer"));

    let skip = SkipClient::with_bases(
        reqwest::Client::new(),
        mock.uri(),
        format!("{}/v1", mock.uri()),
    );
    let segs = skip.fetch_introdb(1, 1, 1).await;
    assert_eq!(segs.len(), 1);
    assert!((segs[0].start_secs - 10.0).abs() < 0.01);

    // External player rejects userinfo in URL
    assert!(build_launch_args(
        ExternalPlayerKind::Mpv,
        "https://user:pass@cdn.example.invalid/stream.mp4",
        None,
        None,
        None
    )
    .is_err());
}

#[tokio::test]
async fn test_url_policy_public_only_ssrf_guards_across_media_clients() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/stream/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "streams": [
                { "title": "Meta", "url": "http://169.254.169.254/latest/meta-data/" },
                { "title": "Loop", "externalUrl": "http://127.0.0.1:8080/admin" },
                { "title": "Public", "url": "https://cdn.example.invalid/ok.mp4" }
            ]
        })))
        .mount(&server)
        .await;

    // PublicOnly StremioClient rejects loopback manifest & metadata IP
    let public_stremio = StremioClient::new(reqwest::Client::new());
    assert!(public_stremio
        .fetch_manifest(&format!("{}/manifest.json", server.uri()))
        .await
        .is_err());
    assert!(public_stremio
        .fetch_manifest("http://169.254.169.254/manifest.json")
        .await
        .is_err());

    // PublicOnly fetch_streams skips loopback addon without calling it
    let loopback_addon = StremioAddon {
        id: "loop".to_owned(),
        name: "Loop".to_owned(),
        version: "1.0.0".to_owned(),
        description: String::new(),
        logo: None,
        manifest_url: format!("{}/manifest.json", server.uri()),
        base_url: server.uri(),
        types: vec!["movie".to_owned()],
        enabled: true,
    };
    assert!(public_stremio
        .fetch_streams(
            std::slice::from_ref(&loopback_addon),
            MediaKind::Movie,
            "tt15239678",
            None,
            None
        )
        .await
        .unwrap()
        .is_empty());

    // Even under AllowLoopbackForTests, cloud metadata IP (169.254.169.254) is dropped while loopback/public pass
    let loopback_stremio =
        StremioClient::with_url_policy(reqwest::Client::new(), UrlPolicy::AllowLoopbackForTests);
    let filtered = loopback_stremio
        .fetch_streams(
            &[loopback_addon],
            MediaKind::Movie,
            "tt15239678",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(filtered.len(), 2);
    assert!(filtered.iter().all(|s| s.title != "Meta"));

    // Even when addon host is allowed (in test policy), PublicOnly parse_stremio_stream drops private/metadata URLs?
    // Verify with PublicOnly SubtitleSearchClient rejecting loopback and metadata IPs
    let public_subs = SubtitleSearchClient::new(reqwest::Client::new());
    assert!(public_subs
        .fetch_vtt("http://127.0.0.1:9000/sub.srt")
        .await
        .is_err());
    assert!(public_subs
        .fetch_vtt("http://169.254.169.254/latest/meta-data/")
        .await
        .is_err());

    // External player PublicOnly rejects loopback and metadata URLs, but allows matching local server origin
    assert!(build_launch_args(
        ExternalPlayerKind::Mpv,
        "http://127.0.0.1:4555/remux/tok",
        None,
        None,
        None
    )
    .is_err());
    assert!(build_launch_args(
        ExternalPlayerKind::Vlc,
        "http://169.254.169.254/latest/meta-data/",
        None,
        None,
        None
    )
    .is_err());
    let allowed_args = build_launch_args_with_allowed_origin(
        ExternalPlayerKind::Mpv,
        "http://127.0.0.1:4555/remux/tok?start=0",
        None,
        None,
        None,
        Some("http://127.0.0.1:4555"),
    )
    .unwrap();
    assert_eq!(
        allowed_args,
        vec!["--", "http://127.0.0.1:4555/remux/tok?start=0"]
    );
    assert!(build_launch_args_with_allowed_origin(
        ExternalPlayerKind::Mpv,
        "http://127.0.0.1:9999/remux/tok",
        None,
        None,
        None,
        Some("http://127.0.0.1:4555"),
    )
    .is_err());

    // LocalMediaServer rejects directories
    let dir = tempdir().unwrap();
    let media_srv = LocalMediaServer::start().await.unwrap();
    assert!(media_srv.register_media_file(dir.path()).is_err());
    media_srv.shutdown().await;
}

#[test]
fn test_p2p_trackers_privacy_defaults_and_doh_notice() {
    assert!(!DEFAULT_PUBLIC_TRACKERS.is_empty());
    assert!(DEFAULT_PUBLIC_TRACKERS[0].starts_with("https://"));
    assert!(DEFAULT_PUBLIC_TRACKERS[1].starts_with("https://"));
    assert!(DEFAULT_PUBLIC_TRACKERS
        .iter()
        .all(|t| !t.starts_with("http://")));

    let first_udp = DEFAULT_PUBLIC_TRACKERS
        .iter()
        .position(|t| t.starts_with("udp://"))
        .unwrap();
    let last_https = DEFAULT_PUBLIC_TRACKERS
        .iter()
        .rposition(|t| t.starts_with("https://"))
        .unwrap();
    assert!(last_https < first_udp);

    let opts = default_p2p_session_options();
    assert!(opts.listen.is_none());
    assert!(opts.disable_local_service_discovery);
    assert!(opts.persistence.is_none());
    assert!(!opts.fastresume);
    assert_eq!(opts.peer_limit, Some(64));
    assert!(opts.dht.is_some());

    let notice = p2p_privacy_notice();
    assert!(notice.contains("BitTorrent"));
    assert!(notice.contains("DoH"));
}

#[tokio::test]
async fn test_media_server_shutdown_terminates_active_remux_process_immediately() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("demo.mkv");
    std::fs::write(&video_path, b"dummy-mkv").unwrap();

    let fake_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("fake_ffmpeg.cmd");
        std::fs::write(
            &p,
            "@echo off\r\necho ftyp\r\nping -n 30 127.0.0.1 >nul\r\n",
        )
        .unwrap();
        p
    } else {
        let p = dir.path().join("fake_ffmpeg.sh");
        std::fs::write(&p, "#!/bin/sh\necho ftyp\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&p, perms).unwrap();
        }
        p
    };

    let server = LocalMediaServer::start().await.unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg);
    let media = server.register_media_file(&video_path).unwrap();

    let addr = server.base_url().replace("http://", "");
    let mut raw = TcpStream::connect(&addr).await.unwrap();
    let req = format!(
        "GET /remux/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        media.token
    );
    raw.write_all(req.as_bytes()).await.unwrap();

    // Wait until headers + first chunk arrive, proving the child process is running
    let mut initial = Vec::new();
    let mut tmp = [0u8; 512];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for active remux stream"
        );
        let n = tokio::time::timeout(Duration::from_secs(3), raw.read(&mut tmp))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0);
        initial.extend_from_slice(&tmp[..n]);
        let text = String::from_utf8_lossy(&initial);
        if text.contains("HTTP/1.1 200 OK") && text.contains("ftyp") {
            break;
        }
    }

    let started = Instant::now();
    server.shutdown().await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took too long: {:?}",
        started.elapsed()
    );
}

#[test]
fn test_watch_progress_atomic_concurrent_updates() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("progress.db");
    let s1 = Storage::open(&db_path).unwrap();
    let s2 = Storage::open(&db_path).unwrap();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            for i in 1..=25_i64 {
                save_watch_progress(
                    &s1,
                    WatchProgress {
                        key: format!("movie:a:{i}"),
                        media_kind: MediaKind::Movie,
                        tmdb_id: i as u64,
                        season: None,
                        episode: None,
                        position_secs: 10.0,
                        duration_secs: 100.0,
                        updated_at: i,
                        title: format!("A {i}"),
                        poster_path: None,
                        backdrop_path: None,
                        episode_name: None,
                    },
                )
                .unwrap();
            }
        });
        scope.spawn(|| {
            for i in 1..=25_i64 {
                save_watch_progress(
                    &s2,
                    WatchProgress {
                        key: format!("movie:b:{i}"),
                        media_kind: MediaKind::Movie,
                        tmdb_id: (1000 + i) as u64,
                        season: None,
                        episode: None,
                        position_secs: 20.0,
                        duration_secs: 100.0,
                        updated_at: 100 + i,
                        title: format!("B {i}"),
                        poster_path: None,
                        backdrop_path: None,
                        episode_name: None,
                    },
                )
                .unwrap();
            }
        });
    });

    let all = list_watch_progress(&s1).unwrap();
    assert_eq!(all.len(), 50);
}

#[test]
fn test_ffmpeg_protocol_format_whitelists_and_p2p_mkv_seek_args() {
    use std::path::Path;
    use streambert_media::ffmpeg::{
        build_probe_args, build_remux_args, build_subtitle_extract_args,
    };

    fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.windows(2)
            .find(|w| w[0] == flag)
            .map(|w| w[1].as_str())
    }

    // 1. Local file paths restrict protocols to "file,pipe" and restrict demuxers via -format_whitelist.
    let local_probe = build_probe_args(r"C:\Videos\sample.mkv", false).unwrap();
    assert_eq!(
        flag_val(&local_probe, "-protocol_whitelist"),
        Some("file,pipe")
    );
    let fmt = flag_val(&local_probe, "-format_whitelist").unwrap();
    assert!(fmt.contains("matroska"));
    assert!(!fmt.contains("hls"));

    let local_remux = build_remux_args("/tmp/sample.mkv", 0.0, 0, false, false, false).unwrap();
    assert_eq!(
        flag_val(&local_remux, "-protocol_whitelist"),
        Some("file,pipe")
    );
    assert_eq!(flag_val(&local_remux, "-format_whitelist"), Some(fmt));

    // 2. Loopback HTTP torrent URL restricts protocols to "http,tcp,pipe" (no file:) + -format_whitelist.
    let p2p_url = "http://127.0.0.1:45555/torrent/tok123";
    let remux_start_0 = build_remux_args(p2p_url, 0.0, 0, false, false, true).unwrap();
    assert_eq!(
        flag_val(&remux_start_0, "-protocol_whitelist"),
        Some("http,tcp,pipe")
    );
    assert_eq!(flag_val(&remux_start_0, "-format_whitelist"), Some(fmt));
    assert_eq!(flag_val(&remux_start_0, "-seekable"), Some("0"));

    // 3. Seeking / resuming P2P MKV (>0.5s) enables seekable Range requests instead of -seekable 0.
    for start in [0.6, 125.5] {
        let remux_seek = build_remux_args(p2p_url, start, 1, false, true, true).unwrap();
        assert_eq!(flag_val(&remux_seek, "-seekable"), Some("1"));
        assert_eq!(flag_val(&remux_seek, "-multiple_requests"), Some("1"));
        assert!(flag_val(&remux_seek, "-ss").is_some());

        let sub_seek = build_subtitle_extract_args(p2p_url, 2, start, true).unwrap();
        assert_eq!(
            flag_val(&sub_seek, "-protocol_whitelist"),
            Some("http,tcp,pipe")
        );
        assert_eq!(flag_val(&sub_seek, "-format_whitelist"), Some(fmt));
        assert_eq!(flag_val(&sub_seek, "-seekable"), Some("1"));
        assert_eq!(flag_val(&sub_seek, "-multiple_requests"), Some("1"));
        assert!(flag_val(&sub_seek, "-ss").is_some());
    }

    // 4. Reject non-loopback HTTP, HTTPS, file:, hls:, smb:, and option-injection inputs.
    for bad in [
        "https://evil.example/video.mkv",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.5:8080/video.mkv",
        "file:///etc/passwd",
        "hls+http://127.0.0.1:8080/playlist.m3u8",
        "smb://fileserver/share/movie.mkv",
        "concat:a.mkv|b.mkv",
        "-protocol_whitelist",
    ] {
        assert!(
            build_remux_args(bad, 0.0, 0, false, false, false).is_err(),
            "build_remux_args must reject {bad:?}"
        );
        assert!(
            build_subtitle_extract_args(bad, 0, 0.0, false).is_err(),
            "build_subtitle_extract_args must reject {bad:?}"
        );
        assert!(
            build_probe_args(bad, false).is_err(),
            "build_probe_args must reject {bad:?}"
        );
    }

    // Ensure spawn_remux_process rejects remote URLs before spawning any child.
    assert!(streambert_media::ffmpeg::spawn_remux_process(
        Path::new("ffmpeg"),
        "https://evil.example/stream.mkv",
        0.0,
        0,
        false,
        false
    )
    .is_err());
}

#[tokio::test]
async fn test_remux_and_subtitle_endpoints_pass_seekable_1_when_seeking() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("demo.mkv");
    std::fs::write(&video_path, b"dummy-mkv").unwrap();

    // Cross-platform fake ffmpeg that echoes received argv to stdout and exits 0.
    let fake_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("dump_args.cmd");
        std::fs::write(&p, "@echo off\r\necho %*\r\n").unwrap();
        p
    } else {
        let p = dir.path().join("dump_args.sh");
        std::fs::write(&p, "#!/bin/sh\nprintf '%s\\n' \"$*\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&p, perms).unwrap();
        }
        p
    };

    let server = LocalMediaServer::start().await.unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg);
    let media = server.register_media_file(&video_path).unwrap();
    let client = reqwest::Client::new();

    let remux_resp = client
        .get(format!(
            "{}/remux/{}?start=120",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(remux_resp.status().as_u16(), 200);
    let remux_args = remux_resp.text().await.unwrap();
    assert!(
        remux_args.contains("-protocol_whitelist") && remux_args.contains("file,pipe"),
        "unexpected remux_args: {remux_args:?}"
    );
    assert!(
        remux_args.contains("-format_whitelist"),
        "unexpected remux_args: {remux_args:?}"
    );
    assert!(
        remux_args.contains("-ss") && remux_args.contains("120.000"),
        "unexpected remux_args: {remux_args:?}"
    );

    let sub_resp = client
        .get(format!(
            "{}/extract-sub/{}/0.vtt?start=120",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status().as_u16(), 200);
    let sub_args = sub_resp.text().await.unwrap();
    assert!(
        sub_args.contains("-protocol_whitelist") && sub_args.contains("file,pipe"),
        "unexpected sub_args: {sub_args:?}"
    );
    assert!(
        sub_args.contains("-format_whitelist"),
        "unexpected sub_args: {sub_args:?}"
    );
    assert!(
        sub_args.contains("-ss") && sub_args.contains("120.000"),
        "unexpected sub_args: {sub_args:?}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_ffmpeg_semaphore_permits_release_promptly_on_stalled_client_disconnect() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("stalled.mkv");
    std::fs::write(&video_path, b"dummy-mkv").unwrap();

    // Fake ffmpeg that writes an initial chunk then stalls sleeping for 30s.
    let stalled_after_first = if cfg!(target_os = "windows") {
        let p = dir.path().join("stalled_ffmpeg.cmd");
        std::fs::write(
            &p,
            "@echo off\r\necho ftyp\r\nping -n 30 127.0.0.1 >nul\r\n",
        )
        .unwrap();
        p
    } else {
        let p = dir.path().join("stalled_ffmpeg.sh");
        std::fs::write(&p, "#!/bin/sh\necho ftyp\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&p, perms).unwrap();
        }
        p
    };

    // Fake ffmpeg that stalls before emitting its very first byte (startup phase).
    let stalled_startup = if cfg!(target_os = "windows") {
        let p = dir.path().join("stalled_startup.cmd");
        std::fs::write(&p, "@echo off\r\nping -n 30 127.0.0.1 >nul\r\n").unwrap();
        p
    } else {
        let p = dir.path().join("stalled_startup.sh");
        std::fs::write(&p, "#!/bin/sh\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&p, perms).unwrap();
        }
        p
    };

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&video_path).unwrap();
    let addr = server.base_url().replace("http://", "");
    assert_eq!(server.available_ffmpeg_permits(), 6);

    async fn wait_permits_restored(server: &LocalMediaServer) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if server.available_ffmpeg_permits() == 6 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "FFmpeg semaphore permit leaked; remaining permits: {}",
            server.available_ffmpeg_permits()
        );
    }

    // 1. 8 consecutive stalled remux client disconnects (>6 permit limit) never exhaust permits.
    server.set_ffmpeg_bin(stalled_after_first.clone());
    for idx in 0..8 {
        let mut raw = TcpStream::connect(&addr).await.unwrap();
        let req = format!(
            "GET /remux/{}?audio={idx} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
            media.token
        );
        raw.write_all(req.as_bytes()).await.unwrap();

        let mut initial = Vec::new();
        let mut tmp = [0u8; 512];
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_secs(3), raw.read(&mut tmp))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            initial.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&initial);
            if text.contains("HTTP/1.1 200 OK") && text.contains("ftyp") {
                break;
            }
        }
        drop(raw);
        wait_permits_restored(&server).await;
    }

    // 2. Stalled /extract-sub disconnect also releases permit promptly.
    for sub_idx in 0..3 {
        let mut raw = TcpStream::connect(&addr).await.unwrap();
        let req = format!(
            "GET /extract-sub/{}/{sub_idx}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n",
            media.token
        );
        raw.write_all(req.as_bytes()).await.unwrap();
        let mut initial = Vec::new();
        let mut tmp = [0u8; 512];
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_secs(3), raw.read(&mut tmp))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            initial.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&initial);
            if text.contains("HTTP/1.1 200 OK") && text.contains("ftyp") {
                break;
            }
        }
        drop(raw);
        wait_permits_restored(&server).await;
    }

    // 3. Startup-phase disconnect releases permit immediately without waiting 20s startup timeout.
    server.set_ffmpeg_bin(stalled_startup);
    {
        let mut raw = TcpStream::connect(&addr).await.unwrap();
        let req = format!(
            "GET /remux/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
            media.token
        );
        raw.write_all(req.as_bytes()).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.available_ffmpeg_permits() == 6 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            server.available_ffmpeg_permits() < 6,
            "stalled startup request must hold an ffmpeg permit before disconnect"
        );
        drop(raw);
    }
    wait_permits_restored(&server).await;

    server.shutdown().await;
}

#[test]
fn test_external_player_local_file_path_strips_windows_verbatim_prefix() {
    let dir = tempdir().unwrap();
    let media_path = dir.path().join("sample-episode.mkv");
    std::fs::write(&media_path, b"matroska").unwrap();

    for kind in [ExternalPlayerKind::Vlc, ExternalPlayerKind::Mpv] {
        let args = build_launch_args_with_allowed_origin(
            kind,
            media_path.to_str().unwrap(),
            Some(12.5),
            Some("Test Episode"),
            None,
            None,
        )
        .expect("local media path should build external player args");

        let sep_idx = args
            .iter()
            .position(|a| a == "--")
            .expect("args should include -- separator");
        let target_arg = &args[sep_idx + 1];
        assert!(
            !target_arg.starts_with(r"\\?\"),
            "external player target must not start with Windows verbatim prefix: {target_arg}"
        );
        assert!(
            target_arg.ends_with("sample-episode.mkv"),
            "unexpected target arg: {target_arg}"
        );
    }
}

#[tokio::test]
async fn test_magnet_streamer_shutdown_cancels_in_flight_start_promptly() {
    let server = Arc::new(LocalMediaServer::start().await.unwrap());
    let streamer = Arc::new(MagnetStreamer::new());
    let streamer_bg = Arc::clone(&streamer);
    let server_bg = Arc::clone(&server);

    let start_task = tokio::spawn(async move {
        streamer_bg
            .start_stream(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
                None,
                &server_bg,
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(200)).await;
    tokio::time::timeout(Duration::from_secs(5), streamer.shutdown())
        .await
        .expect("MagnetStreamer::shutdown must cancel in-flight start_stream promptly");

    let start_res = tokio::time::timeout(Duration::from_secs(5), start_task)
        .await
        .expect("in-flight start_stream task must exit promptly")
        .expect("join should succeed");
    assert!(
        start_res.is_err(),
        "cancelled start_stream should return error"
    );
    server.shutdown().await;
}

#[test]
fn test_container_requires_remux_flags_ts_m2ts_avi_and_mkv() {
    for remux_name in [
        "episode.ts",
        "episode.TS",
        "movie.m2ts",
        "classic.avi",
        "show.mkv",
    ] {
        assert!(
            container_requires_remux(remux_name),
            "{remux_name} should require container remux"
        );
        assert!(
            filename_suggests_audio_remux(remux_name),
            "{remux_name} should flag needs_audio_remux"
        );
    }

    for direct_name in ["video.mp4", "stream.webm", "clip.mov"] {
        assert!(
            !container_requires_remux(direct_name),
            "{direct_name} should not force container remux"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_unix_ffmpeg_discovery_and_download_enforce_executable_permissions() {
    use std::os::unix::fs::PermissionsExt;
    use streambert_media::ffmpeg::resolve_ffmpeg_path;

    let app_dir = tempdir().unwrap();
    let bin_dir = app_dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let managed = bin_dir.join("ffmpeg");
    std::fs::write(&managed, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&managed, std::fs::Permissions::from_mode(0o644)).unwrap();

    // Non-executable 0o644 binary must not be treated as a runnable managed binary.
    let resolved_non_exec = resolve_ffmpeg_path(app_dir.path());
    assert_ne!(resolved_non_exec.as_deref(), Some(managed.as_path()));

    // Setting 0o755 must immediately make managed binary resolve first.
    std::fs::set_permissions(&managed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        resolve_ffmpeg_path(app_dir.path()).as_deref(),
        Some(managed.as_path())
    );
    std::fs::remove_file(&managed).unwrap();

    // ensure_ffmpeg_from_url must create the downloaded binary with mode 0o755 on Unix.
    let server = MockServer::start().await;
    let payload = b"#!/bin/sh\necho ok\n".to_vec();
    let expected_sha = Sha256::digest(&payload)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Mock::given(method("GET"))
        .and(path("/ffmpeg-unix"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload))
        .mount(&server)
        .await;

    let client = reqwest::Client::new();
    let fresh_dir = tempdir().unwrap();
    let downloaded = ensure_ffmpeg_from_url(
        &client,
        fresh_dir.path(),
        &format!("{}/ffmpeg-unix", server.uri()),
        &expected_sha,
    )
    .await
    .expect("Unix ffmpeg download should succeed");

    let mode = std::fs::metadata(&downloaded).unwrap().permissions().mode();
    assert_eq!(mode & 0o755, 0o755);
}

#[tokio::test]
async fn test_spawn_remux_process_with_hint_rejects_disallowed_protocols() {
    let dir = tempdir().unwrap();
    let fake_ffmpeg = dir.path().join("ffmpeg");
    std::fs::write(&fake_ffmpeg, b"stub").unwrap();

    for unsafe_input in [
        "",
        "file:///C:/movie.mkv",
        "ftp://example.com/stream.mkv",
        "concat:part1.ts|part2.ts",
    ] {
        let err =
            spawn_remux_process_with_hint(&fake_ffmpeg, unsafe_input, 0.0, 0, false, false, false)
                .expect_err("disallowed remux input must fail before spawning");
        assert!(
            !err.to_string().is_empty(),
            "unexpected empty error for {unsafe_input}"
        );
    }
}

#[tokio::test]
async fn test_local_media_server_extract_sub_error_status_codes() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("sample.mkv");
    std::fs::write(&video_path, b"matroska").unwrap();

    let failing_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("fail_sub.cmd");
        std::fs::write(&p, "@echo off\r\nexit /b 1\r\n").unwrap();
        p
    } else {
        let p = dir.path().join("fail_sub.sh");
        std::fs::write(&p, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&video_path).unwrap();
    let client = reqwest::Client::new();

    let missing_ffmpeg = client
        .get(format!(
            "{}/extract-sub/{}/0.vtt",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_ffmpeg.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    );

    server.set_ffmpeg_bin(failing_ffmpeg);

    let not_found = client
        .get(format!(
            "{}/extract-sub/missing-token/0.vtt",
            server.base_url()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(not_found.status(), reqwest::StatusCode::NOT_FOUND);

    let bad_idx = client
        .get(format!(
            "{}/extract-sub/{}/notanumber.vtt",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_idx.status(), reqwest::StatusCode::NOT_FOUND);

    let failed_exec = client
        .get(format!(
            "{}/extract-sub/{}/0.vtt",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        failed_exec.status(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_skip_client_rejects_imdb_injection_and_oversized_bodies() {
    let server = MockServer::start().await;

    // 1. Query-parameter injection or malformed IMDb IDs must be rejected before issuing HTTP requests.
    Mock::given(method("GET"))
        .and(path("/api/segments"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    let skip = SkipClient::with_all_bases(
        reqwest::Client::new(),
        format!("{}/v2", server.uri()),
        format!("{}/v1", server.uri()),
        format!("{}/api", server.uri()),
    );
    assert!(skip
        .fetch_skipdb("tt0903747&season=99", 1, 2, None)
        .await
        .is_empty());
    assert!(skip.fetch_skipdb("tt", 1, 2, None).await.is_empty());

    // 2. Oversized responses (> 1 MiB) from any skip provider must be rejected cleanly.
    let huge_pad = "x".repeat(1024 * 1024 + 64);
    let oversized_skipdb = format!(
        r#"{{"pad":"{huge_pad}","segments":{{"intro":{{"start_ms":1000,"end_ms":5000}}}}}}"#
    );
    let oversized_introdb =
        format!(r#"{{"pad":"{huge_pad}","intro":[{{"start_ms":1000,"end_ms":5000}}]}}"#);
    let oversized_aniskip = format!(
        r#"{{"found":true,"pad":"{huge_pad}","results":[{{"skipType":"op","interval":{{"startTime":10.0,"endTime":90.0}}}}]}}"#
    );

    let oversize_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/segments"))
        .respond_with(ResponseTemplate::new(200).set_body_string(oversized_skipdb))
        .mount(&oversize_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/media"))
        .respond_with(ResponseTemplate::new(200).set_body_string(oversized_introdb))
        .mount(&oversize_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/skip-times/52991/1"))
        .respond_with(ResponseTemplate::new(200).set_body_string(oversized_aniskip))
        .mount(&oversize_server)
        .await;

    let bounded_skip = SkipClient::with_all_bases(
        reqwest::Client::new(),
        format!("{}/v2", oversize_server.uri()),
        format!("{}/v1", oversize_server.uri()),
        format!("{}/api", oversize_server.uri()),
    );
    assert!(bounded_skip
        .fetch_skipdb("tt0903747", 1, 2, None)
        .await
        .is_empty());
    assert!(bounded_skip.fetch_introdb(209867, 1, 2).await.is_empty());
    assert!(bounded_skip.fetch_aniskip(52991, 1, None).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_local_media_server_reaps_active_conns_after_rapid_requests() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempdir().unwrap();
    let video_path = dir.path().join("sample.mp4");
    std::fs::write(&video_path, b"hello-media-server").unwrap();

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&video_path).unwrap();
    let addr = server
        .base_url()
        .strip_prefix("http://")
        .unwrap()
        .to_owned();

    let mut clients = tokio::task::JoinSet::new();
    for i in 0..128usize {
        let target = addr.clone();
        clients.spawn(async move {
            let mut stream = tokio::net::TcpStream::connect(&target).await.unwrap();
            match i % 3 {
                0 => {
                    let req = format!("OPTIONS /media/missing HTTP/1.1\r\nHost: {target}\r\n\r\n");
                    let _ = stream.write_all(req.as_bytes()).await;
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf).await;
                }
                1 => {
                    let req = format!("GET /media/nonexistent HTTP/1.1\r\nHost: {target}\r\n\r\n");
                    let _ = stream.write_all(req.as_bytes()).await;
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf).await;
                }
                _ => {
                    // Immediate client drop before sending request headers.
                    drop(stream);
                }
            }
        });
    }
    while let Some(res) = clients.join_next().await {
        res.unwrap();
    }

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while server.active_connection_count() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("active_conns must drain to zero after rapid requests complete");
    assert_eq!(server.active_connection_count(), 0);

    // Server must remain responsive after the rapid connection burst.
    let mut ok_stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let path = media.url.strip_prefix(&server.base_url()).unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    ok_stream.write_all(req.as_bytes()).await.unwrap();
    let mut body = Vec::new();
    ok_stream.read_to_end(&mut body).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("200 OK"));
    assert!(text.ends_with("hello-media-server"));

    server.shutdown().await;
}

async fn read_http_response_on_persistent_conn(stream: &mut TcpStream, has_body: bool) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut tmp))
            .await
            .expect("timed out reading HTTP response headers")
            .unwrap();
        assert!(n > 0, "unexpected EOF while reading headers");
        buf.extend_from_slice(&tmp[..n]);
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len = if has_body {
        head.split("\r\n")
            .find_map(|line| {
                let (name, val) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("content-length") {
                    val.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0)
    } else {
        0
    };

    while buf.len() < header_end + content_len {
        let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut tmp))
            .await
            .expect("timed out reading HTTP response body")
            .unwrap();
        assert!(n > 0, "unexpected EOF while reading body");
        buf.extend_from_slice(&tmp[..n]);
    }

    String::from_utf8_lossy(&buf[..header_end + content_len]).into_owned()
}

#[tokio::test]
async fn test_local_media_server_http_keep_alive_and_close_semantics() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("keepalive.mp4");
    std::fs::write(&video_path, b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ").unwrap();

    let fake_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("remux_echo.cmd");
        std::fs::write(&p, "@echo off\r\necho ftyp-remux\r\n").unwrap();
        p
    } else {
        let p = dir.path().join("remux_echo.sh");
        std::fs::write(&p, "#!/bin/sh\necho ftyp-remux\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };

    let server = LocalMediaServer::start().await.unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg);
    let media = server.register_media_file(&video_path).unwrap();
    let sub = server
        .register_subtitle_content("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nKeep\n".to_owned());
    let addr = server.base_url().replace("http://", "");

    // 1. Reuse one HTTP/1.1 TCP connection across OPTIONS, HEAD, 206 single/multi, 416, subtitle, 200, then Connection: close.
    let mut conn = TcpStream::connect(&addr).await.unwrap();

    let r_opt = format!(
        "OPTIONS /media/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        media.token
    );
    conn.write_all(r_opt.as_bytes()).await.unwrap();
    let resp_opt = read_http_response_on_persistent_conn(&mut conn, false).await;
    assert!(resp_opt.starts_with("HTTP/1.1 204 No Content"));
    assert!(resp_opt.contains("Connection: keep-alive"));

    let r_head = format!(
        "HEAD /media/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        media.token
    );
    conn.write_all(r_head.as_bytes()).await.unwrap();
    let resp_head = read_http_response_on_persistent_conn(&mut conn, false).await;
    assert!(resp_head.starts_with("HTTP/1.1 200 OK"));
    assert!(resp_head.contains("Content-Length: 36"));
    assert!(resp_head.contains("Connection: keep-alive"));

    let r_range = format!(
        "GET /media/{} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=0-3\r\n\r\n",
        media.token
    );
    conn.write_all(r_range.as_bytes()).await.unwrap();
    let resp_range = read_http_response_on_persistent_conn(&mut conn, true).await;
    assert!(resp_range.starts_with("HTTP/1.1 206 Partial Content"));
    assert!(resp_range.contains("Connection: keep-alive"));
    assert!(resp_range.ends_with("0123"));

    let r_multi = format!(
        "GET /media/{} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=0-1, 10-11\r\n\r\n",
        media.token
    );
    conn.write_all(r_multi.as_bytes()).await.unwrap();
    let resp_multi = read_http_response_on_persistent_conn(&mut conn, true).await;
    assert!(resp_multi.starts_with("HTTP/1.1 206 Partial Content"));
    assert!(resp_multi.contains("Connection: keep-alive"));
    assert!(resp_multi.contains("01"));
    assert!(resp_multi.contains("AB"));

    let r_416 = format!(
        "GET /media/{} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=999-1000\r\n\r\n",
        media.token
    );
    conn.write_all(r_416.as_bytes()).await.unwrap();
    let resp_416 = read_http_response_on_persistent_conn(&mut conn, true).await;
    assert!(resp_416.starts_with("HTTP/1.1 416 Range Not Satisfiable"));
    assert!(resp_416.contains("Connection: keep-alive"));

    let r_sub = format!(
        "GET /subtitles/{}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        sub.token
    );
    conn.write_all(r_sub.as_bytes()).await.unwrap();
    let resp_sub = read_http_response_on_persistent_conn(&mut conn, true).await;
    assert!(resp_sub.starts_with("HTTP/1.1 200 OK"));
    assert!(resp_sub.contains("Connection: keep-alive"));
    assert!(resp_sub.ends_with("Keep\n"));

    let r_close = format!(
        "GET /media/{} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n",
        media.token
    );
    conn.write_all(r_close.as_bytes()).await.unwrap();
    let mut tail = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), conn.read_to_end(&mut tail))
        .await
        .expect("Connection: close must close socket promptly")
        .unwrap();
    let close_str = String::from_utf8_lossy(&tail);
    assert!(close_str.starts_with("HTTP/1.1 200 OK"));
    assert!(close_str.contains("Connection: close"));
    assert!(close_str.ends_with("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"));

    // 2. HTTP/1.0 without Connection: keep-alive closes immediately.
    let mut http10 = TcpStream::connect(&addr).await.unwrap();
    let r_10 = format!(
        "GET /subtitles/{}.vtt HTTP/1.0\r\nHost: {addr}\r\n\r\n",
        sub.token
    );
    http10.write_all(r_10.as_bytes()).await.unwrap();
    let mut buf10 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), http10.read_to_end(&mut buf10))
        .await
        .expect("HTTP/1.0 without keep-alive must close promptly")
        .unwrap();
    let str10 = String::from_utf8_lossy(&buf10);
    assert!(str10.contains("Connection: close"));
    assert!(str10.ends_with("Keep\n"));

    // 3. Chunked /remux/ stream sends Connection: close and exits loop.
    let mut remux_conn = TcpStream::connect(&addr).await.unwrap();
    let r_remux = format!(
        "GET /remux/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        media.token
    );
    remux_conn.write_all(r_remux.as_bytes()).await.unwrap();
    let mut remux_buf = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        remux_conn.read_to_end(&mut remux_buf),
    )
    .await
    .expect("chunked remux stream must close connection after completion")
    .unwrap();
    let remux_str = String::from_utf8_lossy(&remux_buf);
    assert!(remux_str.starts_with("HTTP/1.1 200 OK"));
    assert!(remux_str.contains("Transfer-Encoding: chunked"));
    assert!(remux_str.contains("Connection: close"));
    assert!(remux_str.contains("ftyp-remux"));

    server.shutdown().await;
}

#[test]
fn test_remux_args_audio_stream_copy_vs_aac_reencode_and_adtstoasc() {
    use streambert_media::ffmpeg::{
        build_remux_args, build_remux_args_with_options, can_copy_audio_track,
        container_needs_aac_adtstoasc, AudioTrackInfo, RemuxOptions,
    };

    let stereo_aac = AudioTrackInfo {
        audio_idx: 0,
        lang: "eng".to_owned(),
        codec: "aac".to_owned(),
        channels: "Stereo".to_owned(),
        label: "ENG (AAC)".to_owned(),
        needs_remux: false,
    };
    let surround_aac = AudioTrackInfo {
        channels: "5.1".to_owned(),
        needs_remux: true,
        ..stereo_aac.clone()
    };
    let stereo_opus = AudioTrackInfo {
        codec: "opus".to_owned(),
        needs_remux: false,
        ..stereo_aac.clone()
    };
    let eac3 = AudioTrackInfo {
        codec: "eac3".to_owned(),
        needs_remux: true,
        ..stereo_aac.clone()
    };

    assert!(can_copy_audio_track(&stereo_aac));
    assert!(!can_copy_audio_track(&surround_aac));
    assert!(!can_copy_audio_track(&stereo_opus));
    assert!(!can_copy_audio_track(&eac3));

    assert!(container_needs_aac_adtstoasc("episode.ts"));
    assert!(container_needs_aac_adtstoasc("movie.M2TS"));
    assert!(container_needs_aac_adtstoasc("audio.aac"));
    assert!(!container_needs_aac_adtstoasc("movie.mkv"));
    assert!(!container_needs_aac_adtstoasc("movie.mp4"));

    // MKV with browser-safe stereo AAC: copy audio without aac_adtstoasc.
    let mkv_copy = build_remux_args_with_options(
        "/tmp/sample.mkv",
        0.0,
        0,
        false,
        false,
        false,
        RemuxOptions {
            copy_audio: true,
            needs_aac_adtstoasc: false,
            hw_encoder: None,
        },
    )
    .unwrap();
    assert!(mkv_copy.windows(2).any(|w| w == ["-c:a", "copy"]));
    assert!(!mkv_copy.iter().any(|a| a == "aac_adtstoasc"));
    assert!(!mkv_copy.iter().any(|a| a == "192k"));

    // TS container with copied AAC: emit -bsf:a aac_adtstoasc.
    let ts_copy = build_remux_args_with_options(
        "/tmp/stream.ts",
        0.0,
        0,
        false,
        false,
        false,
        RemuxOptions {
            copy_audio: true,
            needs_aac_adtstoasc: false,
            hw_encoder: None,
        },
    )
    .unwrap();
    assert!(ts_copy.windows(2).any(|w| w == ["-c:a", "copy"]));
    assert!(ts_copy.windows(2).any(|w| w == ["-bsf:a", "aac_adtstoasc"]));

    // Loopback HTTP torrent URL with explicit ADTS/TS flag also emits -bsf:a aac_adtstoasc.
    let p2p_ts_copy = build_remux_args_with_options(
        "http://127.0.0.1:45555/torrent/tok1",
        0.0,
        0,
        false,
        false,
        false,
        RemuxOptions {
            copy_audio: true,
            needs_aac_adtstoasc: true,
            hw_encoder: None,
        },
    )
    .unwrap();
    assert!(p2p_ts_copy.windows(2).any(|w| w == ["-c:a", "copy"]));
    assert!(p2p_ts_copy
        .windows(2)
        .any(|w| w == ["-bsf:a", "aac_adtstoasc"]));

    // Non-copyable audio falls back to Stereo AAC 192k and never sets aac_adtstoasc even on .ts.
    let ts_reencode = build_remux_args("/tmp/stream.ts", 0.0, 0, false, false, false).unwrap();
    assert!(ts_reencode.windows(2).any(|w| w == ["-c:a", "aac"]));
    assert!(ts_reencode.windows(2).any(|w| w == ["-ac", "2"]));
    assert!(ts_reencode.windows(2).any(|w| w == ["-b:a", "192k"]));
    assert!(!ts_reencode.iter().any(|a| a == "aac_adtstoasc"));
}

#[test]
fn test_hw_h264_encoder_probe_parsing_and_arg_generation() {
    use streambert_media::ffmpeg::{
        build_remux_args_with_options, parse_hw_h264_encoder_output,
        parse_hw_h264_encoder_output_for, HwH264Encoder, RemuxOptions,
    };

    let full_encoders = r#"
Encoders:
 V..... = Video
 A..... = Audio
 ------
 V....D libx264              libx264 H.264 / AVC (codec h264)
 V..... h264_amf             AMD AMF H.264 encoder (codec h264)
 V..... h264_qsv             Intel QSV H.264 encoder (codec h264)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V..... h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V..... h264_videotoolbox    VideoToolbox H.264 Encoder (codec h264)
"#;

    // Platform priority order checks across all supported OS candidate lists.
    assert_eq!(
        parse_hw_h264_encoder_output_for(
            full_encoders,
            &[HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf],
        ),
        Some(HwH264Encoder::Nvenc)
    );
    assert_eq!(
        parse_hw_h264_encoder_output_for(
            " V..... h264_amf             AMD AMF\n",
            &[HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf],
        ),
        Some(HwH264Encoder::Amf)
    );
    assert_eq!(
        parse_hw_h264_encoder_output_for(full_encoders, &[HwH264Encoder::VideoToolbox]),
        Some(HwH264Encoder::VideoToolbox)
    );
    assert_eq!(
        parse_hw_h264_encoder_output_for(
            " V..... h264_vaapi           VAAPI\n V..... h264_qsv             QSV\n",
            &[
                HwH264Encoder::Nvenc,
                HwH264Encoder::Vaapi,
                HwH264Encoder::Qsv
            ],
        ),
        Some(HwH264Encoder::Vaapi)
    );

    // Non-video lines or descriptions mentioning encoder names must be ignored.
    let software_only = r#"
 V....D libx264              libx264 H.264 (not h264_nvenc)
 A..... aac                  AAC (Advanced Audio Coding)
"#;
    assert_eq!(parse_hw_h264_encoder_output(software_only), None);

    // Fallback libx264 args when no hardware encoder is available.
    let sw_args = build_remux_args_with_options(
        "/tmp/sample.mkv",
        0.0,
        0,
        true,
        false,
        false,
        RemuxOptions {
            hw_encoder: None,
            ..RemuxOptions::default()
        },
    )
    .unwrap();
    assert!(sw_args.windows(2).any(|w| w == ["-c:v", "libx264"]));
    assert!(sw_args.windows(2).any(|w| w == ["-preset", "ultrafast"]));
    assert!(sw_args.windows(2).any(|w| w == ["-crf", "23"]));
    assert!(sw_args.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));

    // Hardware encoder arg generation for each backend.
    for (enc, expected_codec) in [
        (HwH264Encoder::Nvenc, "h264_nvenc"),
        (HwH264Encoder::Qsv, "h264_qsv"),
        (HwH264Encoder::Amf, "h264_amf"),
        (HwH264Encoder::VideoToolbox, "h264_videotoolbox"),
        (HwH264Encoder::Vaapi, "h264_vaapi"),
    ] {
        let hw_args = build_remux_args_with_options(
            "/tmp/sample.mkv",
            0.0,
            0,
            true,
            false,
            false,
            RemuxOptions {
                hw_encoder: Some(enc),
                ..RemuxOptions::default()
            },
        )
        .unwrap();
        assert!(
            hw_args.windows(2).any(|w| w == ["-c:v", expected_codec]),
            "missing {expected_codec} in {hw_args:?}"
        );
        assert!(!hw_args.iter().any(|a| a == "libx264"));
        if enc == HwH264Encoder::Vaapi {
            let dev_pos = hw_args
                .iter()
                .position(|a| a == "-vaapi_device")
                .expect("vaapi must include -vaapi_device");
            let input_pos = hw_args
                .iter()
                .position(|a| a == "-i")
                .expect("args must include -i");
            assert!(dev_pos < input_pos, "-vaapi_device must precede -i");
            assert!(hw_args
                .windows(2)
                .any(|w| w == ["-vf", "format=nv12,hwupload"]));
        }
    }

    // When vtranscode is false, video stays copy even if hw_encoder is set.
    let copy_args = build_remux_args_with_options(
        "/tmp/sample.mkv",
        0.0,
        0,
        false,
        false,
        false,
        RemuxOptions {
            hw_encoder: Some(HwH264Encoder::Vaapi),
            ..RemuxOptions::default()
        },
    )
    .unwrap();
    assert!(copy_args.windows(2).any(|w| w == ["-c:v", "copy"]));
    assert!(!copy_args.iter().any(|a| a == "-vaapi_device"));
}

#[tokio::test]
async fn test_probe_hw_h264_encoder_caches_by_path_and_serve_remux_applies_copy_and_hwaccel() {
    use streambert_media::ffmpeg::{
        os_hw_h264_encoder_candidates, probe_hw_h264_encoder, AudioTrackInfo,
    };

    let dir = tempdir().unwrap();
    let marker = dir.path().join("probe_count.txt");
    let ts_path = dir.path().join("sample.ts");
    let mut ts_bytes = vec![0u8; 188 * 2];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    std::fs::write(&ts_path, ts_bytes).unwrap();

    let expected_hw = os_hw_h264_encoder_candidates()[0];
    let hw_name = expected_hw.as_str();

    let (hw_ffmpeg, sw_ffmpeg) = if cfg!(target_os = "windows") {
        let hw = dir.path().join("ffmpeg_hw.cmd");
        std::fs::write(
            &hw,
            format!(
                "@echo off\r\nif \"%2\"==\"-encoders\" (\r\n  echo x>>\"{}\"\r\n  echo  V..... {hw_name}           HW encoder\r\n  exit /b 0\r\n)\r\necho %*\r\n",
                marker.display()
            ),
        )
        .unwrap();
        let sw = dir.path().join("ffmpeg_sw.cmd");
        std::fs::write(
            &sw,
            "@echo off\r\nif \"%2\"==\"-encoders\" (\r\n  echo  V..... libx264           SW encoder\r\n  exit /b 0\r\n)\r\necho %*\r\n",
        )
        .unwrap();
        (hw, sw)
    } else {
        let hw = dir.path().join("ffmpeg_hw.sh");
        std::fs::write(
            &hw,
            format!(
                "#!/bin/sh\nif [ \"$2\" = \"-encoders\" ]; then\n  printf 'x' >> \"{}\"\n  printf ' V..... {hw_name}           HW encoder\\n'\n  exit 0\nfi\nprintf '%s\\n' \"$*\"\n",
                marker.display()
            ),
        )
        .unwrap();

        let sw = dir.path().join("ffmpeg_sw.sh");
        std::fs::write(
            &sw,
            "#!/bin/sh\nif [ \"$2\" = \"-encoders\" ]; then\n  printf ' V..... libx264           SW encoder\\n'\n  exit 0\nfi\nprintf '%s\\n' \"$*\"\n",
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&hw, &sw] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        (hw, sw)
    };

    // Probe caches result per ffmpeg path (script runs once despite two probes + remux request).
    assert_eq!(probe_hw_h264_encoder(&hw_ffmpeg).await, Some(expected_hw));
    assert_eq!(probe_hw_h264_encoder(&hw_ffmpeg).await, Some(expected_hw));
    assert_eq!(probe_hw_h264_encoder(&sw_ffmpeg).await, None);
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim().len(), 1);

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&ts_path).unwrap();
    server.set_token_audio_tracks(
        &media.token,
        &[
            AudioTrackInfo {
                audio_idx: 0,
                lang: "eng".to_owned(),
                codec: "aac".to_owned(),
                channels: "Stereo".to_owned(),
                label: "ENG (AAC)".to_owned(),
                needs_remux: false,
            },
            AudioTrackInfo {
                audio_idx: 1,
                lang: "eng".to_owned(),
                codec: "eac3".to_owned(),
                channels: "5.1".to_owned(),
                label: "ENG (EAC3 5.1)".to_owned(),
                needs_remux: true,
            },
        ],
    );
    server.set_ffmpeg_bin(hw_ffmpeg.clone());

    let client = reqwest::Client::new();

    // Audio 0 (browser-safe AAC in .ts) -> -c:a copy + -bsf:a aac_adtstoasc, plus HW encoder when vtranscode=1.
    let copy_resp = client
        .get(format!(
            "{}/remux/{}?audio=0&vtranscode=1",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(copy_resp.contains("-c:a copy"), "got: {copy_resp}");
    assert!(
        copy_resp.contains("-bsf:a aac_adtstoasc"),
        "got: {copy_resp}"
    );
    assert!(
        copy_resp.contains(&format!("-c:v {hw_name}")),
        "got: {copy_resp}"
    );
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim().len(), 1);

    // Audio 1 (EAC3 5.1) -> -c:a aac -ac 2 -b:a 192k, no aac_adtstoasc; SW fallback binary -> libx264.
    server.set_ffmpeg_bin(sw_ffmpeg);
    let fallback_resp = client
        .get(format!(
            "{}/remux/{}?audio=1&vtranscode=1",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        fallback_resp.contains("-c:a aac -ac 2 -b:a 192k"),
        "got: {fallback_resp}"
    );
    assert!(
        !fallback_resp.contains("aac_adtstoasc"),
        "got: {fallback_resp}"
    );
    assert!(
        fallback_resp.contains("-c:v libx264"),
        "got: {fallback_resp}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_serve_remux_falls_back_to_libx264_and_demotes_cache_when_hw_encoder_exits_empty() {
    use streambert_media::ffmpeg::{os_hw_h264_encoder_candidates, probe_hw_h264_encoder};

    let dir = tempdir().unwrap();
    let hw_fail_count = dir.path().join("hw_fail_count.txt");
    let ts_path = dir.path().join("sample.ts");
    let mut ts_bytes = vec![0u8; 188 * 2];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    std::fs::write(&ts_path, ts_bytes).unwrap();

    let expected_hw = os_hw_h264_encoder_candidates()[0];
    let hw_name = expected_hw.as_str();

    // Fake FFmpeg: passes `-encoders` and `-f null` runtime self-test, but fails with empty stdout
    // when invoked for real remuxing with the hardware encoder, and succeeds with `libx264`.
    let fake_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("ffmpeg_hw_startup_fail.cmd");
        std::fs::write(
            &p,
            format!(
                "@echo off\r\necho %* | findstr /C:\"-encoders\" >nul\r\nif not errorlevel 1 (\r\n  echo  V..... {hw_name}           HW encoder\r\n  exit /b 0\r\n)\r\necho %* | findstr /C:\"-f null\" >nul\r\nif not errorlevel 1 (\r\n  exit /b 0\r\n)\r\necho %* | findstr /C:\"{hw_name}\" >nul\r\nif not errorlevel 1 (\r\n  echo x>>\"{}\"\r\n  echo hw encoder init failed 1>&2\r\n  exit /b 1\r\n)\r\necho %*\r\n",
                hw_fail_count.display()
            ),
        )
        .unwrap();
        p
    } else {
        let p = dir.path().join("ffmpeg_hw_startup_fail.sh");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\ncase \" $* \" in\n  *\" -encoders \"*)\n    printf ' V..... {hw_name}           HW encoder\\n'\n    exit 0\n    ;;\n  *\" -f null \"*)\n    exit 0\n    ;;\n  *\" {hw_name} \"*)\n    printf 'x' >> \"{}\"\n    echo 'hw encoder init failed' >&2\n    exit 1\n    ;;\nesac\nprintf '%s\\n' \"$*\"\n",
                hw_fail_count.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };

    assert_eq!(probe_hw_h264_encoder(&fake_ffmpeg).await, Some(expected_hw));

    let server = LocalMediaServer::start().await.unwrap();
    let media = server.register_media_file(&ts_path).unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg.clone());

    let client = reqwest::Client::new();

    // First remux request: HW encoder exits without stdout; serve_remux demotes cache and retries with libx264.
    let first_resp = client
        .get(format!(
            "{}/remux/{}?vtranscode=1",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(first_resp.status(), reqwest::StatusCode::OK);
    let first_body = first_resp.text().await.unwrap();
    assert!(
        first_body.contains("-c:v libx264"),
        "expected libx264 fallback, got: {first_body}"
    );
    assert!(
        !first_body.contains(&format!("-c:v {hw_name}")),
        "unexpected hw encoder in fallback response: {first_body}"
    );
    assert_eq!(probe_hw_h264_encoder(&fake_ffmpeg).await, None);
    assert_eq!(
        std::fs::read_to_string(&hw_fail_count)
            .unwrap()
            .trim()
            .len(),
        1
    );

    // Second remux request goes straight to libx264 without re-attempting the failed HW encoder.
    let second_resp = client
        .get(format!(
            "{}/remux/{}?vtranscode=1",
            server.base_url(),
            media.token
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(second_resp.status(), reqwest::StatusCode::OK);
    let second_body = second_resp.text().await.unwrap();
    assert!(
        second_body.contains("-c:v libx264"),
        "expected libx264 on subsequent request, got: {second_body}"
    );
    assert_eq!(
        std::fs::read_to_string(&hw_fail_count)
            .unwrap()
            .trim()
            .len(),
        1
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_local_media_server_unregister_and_bounded_eviction_caps() {
    let dir = tempdir().unwrap();
    let video_path = dir.path().join("cap.mp4");
    std::fs::write(&video_path, b"payload").unwrap();

    let server = LocalMediaServer::start().await.unwrap();
    let client = reqwest::Client::new();

    // 1. Explicit unregister_media_file and unregister_subtitle invalidate tokens immediately.
    let media = server.register_media_file(&video_path).unwrap();
    server.set_token_video_codec(&media.token, "hevc");
    assert!(server.resolve_token_loopback_url(&media.token).is_some());
    assert_eq!(
        client
            .get(&media.url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    server.unregister_media_file(&media.token);
    assert!(server.resolve_token_loopback_url(&media.token).is_none());
    assert_eq!(
        client
            .get(&media.url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );

    let sub = server
        .register_subtitle_content("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nSub\n".to_owned());
    assert_eq!(
        client.get(&sub.url).send().await.unwrap().status().as_u16(),
        200
    );
    server.unregister_subtitle(&sub.token);
    assert_eq!(
        client.get(&sub.url).send().await.unwrap().status().as_u16(),
        404
    );

    // 2. Media registry enforces MAX_REGISTERED_MEDIA_FILES LRU cap (touching first keeps it alive).
    let mut media_tokens = Vec::with_capacity(MAX_REGISTERED_MEDIA_FILES + 1);
    for _ in 0..MAX_REGISTERED_MEDIA_FILES {
        media_tokens.push(server.register_media_file(&video_path).unwrap());
    }
    // Touch index 0 so index 1 becomes the least recently used entry.
    assert_eq!(
        client
            .head(&media_tokens[0].url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let newest_media = server.register_media_file(&video_path).unwrap();
    assert!(server
        .resolve_token_loopback_url(&media_tokens[0].token)
        .is_some());
    assert!(server
        .resolve_token_loopback_url(&media_tokens[1].token)
        .is_none());
    assert!(server
        .resolve_token_loopback_url(&newest_media.token)
        .is_some());

    // 3. Subtitle registry enforces MAX_REGISTERED_SUBTITLES LRU cap.
    let mut sub_tokens = Vec::with_capacity(MAX_REGISTERED_SUBTITLES + 1);
    for i in 0..MAX_REGISTERED_SUBTITLES {
        sub_tokens.push(
            server.register_subtitle_content(format!(
                "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nS{i}\n"
            )),
        );
    }
    assert_eq!(
        client
            .get(&sub_tokens[0].url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let newest_sub = server
        .register_subtitle_content("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nLast\n".to_owned());
    assert_eq!(
        client
            .get(&sub_tokens[0].url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        client
            .get(&sub_tokens[1].url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );
    assert_eq!(
        client
            .get(&newest_sub.url)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_oversized_500_error_bodies_are_capped_across_media_clients() {
    use streambert_media::MediaError;

    let server = MockServer::start().await;
    let oversized_body = "E".repeat(20 * 1024);

    Mock::given(method("GET"))
        .and(path("/addon/manifest.json"))
        .respond_with(ResponseTemplate::new(500).set_body_string(oversized_body.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sub.srt"))
        .respond_with(ResponseTemplate::new(500).set_body_string(oversized_body.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/ffmpeg-err"))
        .respond_with(ResponseTemplate::new(500).set_body_string(oversized_body))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/small-err.srt"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream error"))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let stremio = StremioClient::with_url_policy(http.clone(), UrlPolicy::AllowLoopbackForTests);
    let stremio_err = stremio
        .fetch_manifest(&format!("{}/addon", server.uri()))
        .await
        .expect_err("500 manifest should fail");
    match stremio_err {
        MediaError::HttpStatus { status, body } => {
            assert_eq!(status, 500);
            assert!(
                body.len() <= 16 * 1024,
                "expected bounded error body, got {} bytes",
                body.len()
            );
        }
        other => panic!("expected HttpStatus, got {other:?}"),
    }

    let subs =
        SubtitleSearchClient::with_url_policy(http.clone(), UrlPolicy::AllowLoopbackForTests);
    let sub_err = subs
        .fetch_vtt(&format!("{}/sub.srt", server.uri()))
        .await
        .expect_err("500 subtitle should fail");
    match sub_err {
        MediaError::HttpStatus { status, body } => {
            assert_eq!(status, 500);
            assert!(body.len() <= 16 * 1024);
        }
        other => panic!("expected HttpStatus, got {other:?}"),
    }

    let small_err = subs
        .fetch_vtt(&format!("{}/small-err.srt", server.uri()))
        .await
        .expect_err("500 small subtitle should fail");
    match small_err {
        MediaError::HttpStatus { status, body } => {
            assert_eq!(status, 500);
            assert_eq!(body, "upstream error");
        }
        other => panic!("expected HttpStatus, got {other:?}"),
    }

    let dir = tempdir().unwrap();
    let ffmpeg_err = ensure_ffmpeg_from_url(
        &http,
        dir.path(),
        &format!("{}/ffmpeg-err", server.uri()),
        &"0".repeat(64),
    )
    .await
    .expect_err("500 ffmpeg download should fail");
    match ffmpeg_err {
        MediaError::HttpStatus { status, body } => {
            assert_eq!(status, 500);
            assert!(body.len() <= 16 * 1024);
        }
        other => panic!("expected HttpStatus, got {other:?}"),
    }
}

#[tokio::test]
async fn test_ensure_ffmpeg_rejects_oversized_content_length_before_eof_and_cleans_tmp() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf).await;
        // Advertise 300 MiB (> 256 MiB limit) and keep connection open without sending body.
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 314572800\r\n\r\n")
            .await;
        let _ = stream.flush().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    let dir = tempdir().unwrap();
    let http = reqwest::Client::new();
    let url = format!("http://{addr}/ffmpeg.exe");
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        ensure_ffmpeg_from_url(&http, dir.path(), &url, &"b".repeat(64)),
    )
    .await
    .expect("oversized Content-Length download must reject immediately before EOF");

    let err = res.expect_err("oversized Content-Length must fail");
    assert!(
        err.to_string().contains("exceeds limit"),
        "unexpected error: {err}"
    );

    let bin_dir = dir.path().join("bin");
    let leftover_tmps: Vec<_> = std::fs::read_dir(&bin_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftover_tmps.is_empty());

    server_task.abort();
}

#[tokio::test]
async fn test_acquire_ffmpeg_permit_enforces_concurrency_cap() {
    let server = LocalMediaServer::start().await.unwrap();
    let total = server.available_ffmpeg_permits();
    assert_eq!(total, 6);

    let mut permits = Vec::new();
    for _ in 0..total {
        permits.push(server.acquire_ffmpeg_permit().await.unwrap());
    }
    assert_eq!(server.available_ffmpeg_permits(), 0);

    let blocked = tokio::select! {
        biased;
        permit = server.acquire_ffmpeg_permit() => Some(permit),
        _ = tokio::task::yield_now() => None,
    };
    assert!(
        blocked.is_none(),
        "acquiring a 7th permit must stay pending while 6 permits are held"
    );

    drop(permits.pop());
    assert_eq!(server.available_ffmpeg_permits(), 1);
    let reacquired = server.acquire_ffmpeg_permit().await;
    assert!(
        reacquired.is_ok(),
        "releasing a permit must allow acquiring the freed slot"
    );

    drop(reacquired);
    drop(permits);
    assert_eq!(server.available_ffmpeg_permits(), total);
    server.shutdown().await;
}

#[test]
fn test_magnet_and_stremio_strip_ssrf_trackers_ws_xs_and_peers() {
    let hash = "0123456789abcdef0123456789abcdef01234567";
    let built = build_magnet_uri(
        hash,
        "Public Movie",
        &[
            "tracker:http://127.0.0.1:8080/announce".to_owned(),
            "tracker:udp://127.0.0.1:1337/announce".to_owned(),
            "tracker:udp://2130706433:1337/announce".to_owned(),
            "tracker:udp://127.1:1337/announce".to_owned(),
            "tracker:http://localhost:6969/announce".to_owned(),
            "tracker:http://192.168.1.1/announce".to_owned(),
            "tracker:http://10.0.0.1/announce".to_owned(),
            "tracker:http://169.254.169.254/latest/meta-data/".to_owned(),
            "tracker:udp://[::1]:1337/announce".to_owned(),
            "tracker:udp://[fd00::1]:1337/announce".to_owned(),
            "tracker:https://user:pass@tracker.example.org/announce".to_owned(),
            "tracker:ws://tracker.example.org:80".to_owned(),
            "tracker:udp://tracker.public.example:1337/announce".to_owned(),
            "tracker:udp://tracker.public.example:1337/announce".to_owned(),
        ],
    )
    .expect("valid infoHash");

    assert!(built.contains("tracker.public.example"));
    assert_eq!(built.matches("tracker.public.example").count(), 1);
    for forbidden in [
        "127.0.0.1",
        "2130706433",
        "127.1",
        "localhost",
        "192.168.1.1",
        "10.0.0.1",
        "169.254.169.254",
        "%5B%3A%3A1%5D",
        "fd00",
        "user%3Apass",
        "ws%3A%2F%2F",
    ] {
        assert!(
            !built.contains(forbidden),
            "built magnet unexpectedly kept {forbidden}: {built}"
        );
    }

    let raw_malicious = concat!(
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "&dn=Demo%20Video",
        "&tr=http%3A%2F%2F127.0.0.1%3A8080%2Fannounce",
        "&tr.0=udp%3A%2F%2F2130706433%3A1337%2Fannounce",
        "&TR=udp%3A%2F%2F127.1%3A1337%2Fannounce",
        "&tr=http%3A%2F%2F169.254.169.254%2Flatest%2Fmeta-data%2F",
        "&tr=http%3A%2F%2F192.168.1.1%2Fannounce",
        "&tr=udp%3A%2F%2F%5Bfc00%3A%3A1%5D%3A1337%2Fannounce",
        "&tr=udp%3A%2F%2Ftracker.safe.example%3A1337%2Fannounce",
        "&ws=http%3A%2F%2F127.0.0.1%3A9000%2Fseed.mp4",
        "&ws.0=https%3A%2F%2Fcdn.safe.example%2Fseed.mp4",
        "&xs=http%3A%2F%2F169.254.169.254%2Ftorrent",
        "&xs.1=https%3A%2F%2Fmeta.safe.example%2Ffile.torrent",
        "&as=http%3A%2F%2F10.0.0.5%2Ffallback",
        "&x.pe=127.0.0.1%3A6881",
        "&x.pe.0=192.168.1.10%3A51413",
        "#frag"
    );

    let extracted = extract_magnet_network_urls(raw_malicious);
    assert_eq!(
        extracted,
        vec![
            "udp://tracker.safe.example:1337/announce".to_owned(),
            "https://cdn.safe.example/seed.mp4".to_owned(),
            "https://meta.safe.example/file.torrent".to_owned(),
        ]
    );

    for invalid in [
        "magnet:?xt=urn:btih:abc",
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef0123456",
        "magnet:?xt=urn:btih:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ] {
        assert!(
            sanitize_magnet_uri(invalid).is_err(),
            "invalid btih hash must be rejected: {invalid}"
        );
        assert!(enrich_magnet_uri(invalid).is_err());
    }

    let sanitized = sanitize_magnet_uri(raw_malicious).expect("sanitize magnet");
    assert!(sanitized.starts_with("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
    assert!(sanitized.contains("dn=Demo+Video"));
    assert!(sanitized.contains("tracker.safe.example"));
    assert!(sanitized.contains("cdn.safe.example"));
    assert!(sanitized.contains("meta.safe.example"));
    assert!(sanitized.ends_with("#frag"));
    for forbidden in [
        "127.0.0.1",
        "2130706433",
        "127.1",
        "169.254.169.254",
        "192.168.1",
        "fc00",
        "10.0.0.5",
        "x.pe",
    ] {
        assert!(
            !sanitized.contains(forbidden),
            "sanitized magnet unexpectedly kept {forbidden}: {sanitized}"
        );
    }

    let enriched = enrich_magnet_uri(raw_malicious).expect("enrich magnet");
    assert!(enriched.contains("tracker.safe.example"));
    assert!(enriched.contains("tracker.opentrackr.org"));
    assert!(!enriched.contains("169.254.169.254"));
    assert!(!enriched.contains("x.pe"));

    // Filtering also strips blocked caller trackers and skips blocked DEFAULT_PUBLIC_TRACKERS entries.
    let filtered = enrich_magnet_uri_with_filter(raw_malicious, |u| {
        !u.contains("tracker.safe.example") && !u.contains("open.stealth.si")
    })
    .expect("filtered enrich");
    assert!(!filtered.contains("tracker.safe.example"));
    assert!(!filtered.contains("open.stealth.si"));
    assert!(filtered.contains("tracker.opentrackr.org"));
}
