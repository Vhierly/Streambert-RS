use std::path::PathBuf;

use serde_json::json;
use streambert_core::discover::MediaKind;
use streambert_core::storage::Storage;
use streambert_media::external::{build_launch_args, ExternalPlayerKind};
use streambert_media::ffmpeg::{
    filename_suggests_audio_remux, filename_suggests_hevc, parse_ffmpeg_probe_output,
};
use streambert_media::progress::{
    clear_watch_progress, get_watch_progress, list_watch_progress, progress_key,
    remove_watch_progress, save_watch_progress, WatchProgress,
};
use streambert_media::server::LocalMediaServer;
use streambert_media::skip::{SkipClient, SkipKind};
use streambert_media::stremio::{
    build_magnet_uri, build_stream_url, detect_stream_quality, load_addons, normalize_addon_url,
    remove_addon, toggle_addon, upsert_addon, StremioClient,
};
use streambert_media::subtitles::{
    parse_vtt_cues, shift_vtt_timestamps, srt_to_vtt, SubtitleSearchClient,
};
use streambert_media::torrent::{enrich_magnet_uri, select_video_file};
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
    assert_eq!(detect_stream_quality("Movie 2160p WEB-DL"), "4K");
    assert!(build_stream_url(&base_url, MediaKind::Movie, "bad-id", None, None).is_err());

    let client = StremioClient::new(reqwest::Client::new());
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
    let mut raw = TcpStream::connect(addr).await.unwrap();
    let head_req = format!(
        "HEAD /media/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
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
