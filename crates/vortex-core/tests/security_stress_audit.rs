use axum::{
    Router,
    body::Body,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, Method, Response, StatusCode},
    response::IntoResponse,
    routing::get,
};
use bytes::Bytes;
use futures::stream;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use vortex_core::extractor::{build_extractor_args, extract_archive, validate_zip_entries_safe};
use vortex_core::http_engine::build_http_client;
use vortex_core::ipc_server::build_ipc_router;
use vortex_core::manager::DownloadManager;
use vortex_core::model::{
    AppSettings, DownloadItem, DownloadKind, DownloadStatus, ExtractorKind, ExtractorProfile,
    FileCategory, NewDownloadRequest,
};
use vortex_core::package_grabber::{sanitize_filename, validate_http_url};
use vortex_core::state::{
    PersistedState, load_state_from_path, redact_completed_secrets, save_state_to_path,
};
use vortex_core::updater::validate_update_asset_url;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_test_settings(download_dir: PathBuf) -> AppSettings {
    AppSettings {
        default_download_dir: download_dir,
        auto_start_downloads: true,
        auto_extract_archives: false,
        max_concurrent_downloads: 4,
        default_connections: 4,
        ..AppSettings::default()
    }
}

fn build_zip_with_entries(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();

    for &(name, data, ext_attr) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let size = data.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: store
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unused by header check)
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&0x031eu16.to_le_bytes()); // version made by (Unix)
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0u16.to_le_bytes()); // flags
        cd.extend_from_slice(&0u16.to_le_bytes()); // method: store
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
        cd.extend_from_slice(&0u32.to_le_bytes()); // crc32
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&name_len.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk number
        cd.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        cd.extend_from_slice(&ext_attr.to_le_bytes());
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);

    // End of central directory
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

async fn spawn_ipc_test_server(mgr: Arc<DownloadManager>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = build_ipc_router(mgr, addr.port());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ipc_blocks_csrf_cors_and_dns_rebinding() {
    let temp = TempDirGuard::new("vortex_ipc_sec");
    let mgr = DownloadManager::new_ephemeral(
        tokio::runtime::Handle::current(),
        make_test_settings(temp.path().to_path_buf()),
    );
    let addr = spawn_ipc_test_server(mgr).await;
    let client = build_http_client().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());

    // 1. Blocked malicious Origins (CSRF / web origins)
    for bad_origin in [
        "https://evil.com",
        "http://127.0.0.1.evil.com",
        "http://localhost:3000",
        "null",
    ] {
        let resp = client
            .post(format!("{base}/api/pause-all"))
            .header("Origin", bad_origin)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "Origin {bad_origin} must be rejected"
        );
    }

    // 2. Blocked DNS rebinding via Host header
    let rebind_resp = client
        .get(format!("{base}/api/ping"))
        .header("Host", "evil.com:17654")
        .send()
        .await
        .unwrap();
    assert_eq!(rebind_resp.status(), StatusCode::FORBIDDEN);

    // 3. Blocked Sec-Fetch-Site: cross-site without Origin
    let sfs_resp = client
        .post(format!("{base}/api/pause-all"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(sfs_resp.status(), StatusCode::FORBIDDEN);

    // 4. Allowed extension Origins (Edge/Chrome & Firefox) + Preflight OPTIONS
    for ext_origin in [
        "chrome-extension://kgkaideidlhnmjneefpgilmifehcncni",
        "moz-extension://803ebb74-f340-46da-b72b-1234567890ab",
    ] {
        let opt = client
            .request(Method::OPTIONS, format!("{base}/api/downloads"))
            .header("Origin", ext_origin)
            .send()
            .await
            .unwrap();
        assert_eq!(opt.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            opt.headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(ext_origin)
        );

        let ping = client
            .get(format!("{base}/api/ping"))
            .header("Origin", ext_origin)
            .send()
            .await
            .unwrap();
        assert_eq!(ping.status(), StatusCode::OK);
        assert_eq!(
            ping.headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(ext_origin)
        );
    }

    // 5. Local native-host style request (no Origin, localhost Host)
    let local = client.get(format!("{base}/api/ping")).send().await.unwrap();
    assert_eq!(local.status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ipc_strips_privileged_fields_and_rejects_bad_schemes() {
    let temp = TempDirGuard::new("vortex_ipc_priv");
    let mgr = DownloadManager::new_ephemeral(
        tokio::runtime::Handle::current(),
        make_test_settings(temp.path().to_path_buf()),
    );
    let addr = spawn_ipc_test_server(mgr.clone()).await;
    let client = build_http_client().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());

    // 1. Privileged fields save_dir and extractor_override must be stripped
    let resp = client
        .post(format!("{base}/api/downloads"))
        .json(&serde_json::json!({
            "url": "https://127.0.0.1:1/never_used.bin",
            "filename": "payload.bin",
            "save_dir": "C:\\Windows\\System32",
            "extractor_override": "malicious-extractor",
            "start_immediately": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let snap = mgr.snapshot();
    assert_eq!(snap.downloads.len(), 1);
    let item = &snap.downloads[0];
    assert!(
        item.save_dir.starts_with(temp.path()),
        "save_dir escaped sandbox: {:?}",
        item.save_dir
    );
    assert!(item.extractor_override.is_none());

    // 2. Bad URL schemes & flag-like URLs must return 400
    for bad_url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "--exec=calc.exe",
        "ftp://example.com/file.zip",
    ] {
        let r = client
            .post(format!("{base}/api/downloads"))
            .json(&serde_json::json!({
                "url": bad_url,
                "start_immediately": false
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            StatusCode::BAD_REQUEST,
            "Bad URL {bad_url} should be rejected"
        );
    }

    // 3. /api/torrent must reject local filesystem paths
    let bad_tor = client
        .post(format!("{base}/api/torrent"))
        .json(&serde_json::json!({ "source": "C:\\Windows\\win.ini" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tor.status(), StatusCode::BAD_REQUEST);

    // 4. Oversized body (> 2 MiB) must be rejected with 413 PAYLOAD_TOO_LARGE
    let huge = vec![b'A'; 2 * 1024 * 1024 + 4096];
    let huge_resp = client
        .post(format!("{base}/api/ext-log"))
        .header("Content-Type", "application/json")
        .body(huge)
        .send()
        .await
        .unwrap();
    assert_eq!(huge_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn extractor_blocks_zip_slip_and_argument_injection() {
    let temp = TempDirGuard::new("vortex_zip_sec");
    let dest = temp.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();

    let dummy_profile = ExtractorProfile {
        id: "7z-test".into(),
        name: "7-Zip Test".into(),
        kind: ExtractorKind::SevenZip,
        executable: "7z.exe".into(),
        args_template: "x -y {archive} -o{dest}".into(),
        password_arg_template: Some("-p{password}".into()),
        silent: true,
        detected: true,
        detected_path: Some("7z.exe".into()),
        supported_extensions: vec!["zip".into()],
        enabled: true,
    };

    // 1. Test Zip Slip entries: traversal, drive-letter, rooted path, symlink
    let evil_cases: &[(&str, &[u8], u32)] = &[
        ("../../vortex_zip_slip_escape.txt", b"pwned", 0),
        ("C:\\evil.txt", b"pwned", 0),
        ("/etc/evil.txt", b"pwned", 0),
        ("innocent_symlink", b"/etc/passwd", (0o120777u32) << 16),
    ];

    for (idx, case) in evil_cases.iter().enumerate() {
        let zip_path = temp.path().join(format!("evil_{idx}.zip"));
        let bytes = build_zip_with_entries(&[*case]);
        std::fs::write(&zip_path, bytes).unwrap();

        let val_res = validate_zip_entries_safe(&zip_path);
        assert!(val_res.is_err(), "Case {idx} ({}) must be blocked", case.0);

        let ext_res = extract_archive(&zip_path, &dest, &dummy_profile, None, &[], false).await;
        assert!(ext_res.is_err());
    }

    assert!(!temp.path().join("vortex_zip_slip_escape.txt").exists());

    // 2. Test safe ZIP passes validation
    let safe_zip = temp.path().join("safe.zip");
    std::fs::write(
        &safe_zip,
        build_zip_with_entries(&[("folder/readme.txt", b"hello", 0)]),
    )
    .unwrap();
    validate_zip_entries_safe(&safe_zip).unwrap();

    // 3. Test build_extractor_args keeps malicious password & spaced paths as single tokens
    let evil_pw = "\" -oC:\\evil \"";
    let args = build_extractor_args(
        &dummy_profile,
        "D:\\My Downloads\\-weird archive \"name\".zip",
        "D:\\My Downloads\\out dir",
        Some(evil_pw),
    );
    assert!(args.contains(&format!("-p{evil_pw}")));
    assert!(args.contains(&"--".to_string()));
    assert!(args.contains(&"D:\\My Downloads\\-weird archive \"name\".zip".to_string()));
    assert!(args.contains(&"-oD:\\My Downloads\\out dir".to_string()));
    assert!(!args.iter().any(|a| a == "-oC:\\evil"));
}

#[test]
fn filename_sanitizer_and_url_validators_handle_adversarial_inputs() {
    // Windows reserved names
    assert_eq!(sanitize_filename("CON"), "_CON");
    assert_eq!(sanitize_filename("nul.zip"), "_nul.zip");
    assert_eq!(sanitize_filename("LPT9.tar.gz"), "_LPT9.tar.gz");
    assert_eq!(sanitize_filename("com1"), "_com1");

    // Traversal & null bytes
    let trav = sanitize_filename("../../etc/passwd\0.txt");
    assert!(!trav.contains(".."));
    assert!(!trav.contains('/'));
    assert!(!trav.contains('\\'));
    assert!(!trav.contains('\0'));

    // Long UTF-8 filename truncation preserving extension
    let long_name = format!("{}.tar.gz", "á".repeat(200));
    let clean_long = sanitize_filename(&long_name);
    assert!(clean_long.len() <= 180);
    assert!(clean_long.ends_with(".gz"));

    // HTTP URL validator
    assert!(validate_http_url("https://example.com/file.bin").is_ok());
    assert!(validate_http_url("http://127.0.0.1:8080/a").is_ok());
    assert!(validate_http_url("--upload-file=/etc/passwd").is_err());
    assert!(validate_http_url("file:///C:/Windows/win.ini").is_err());
    assert!(validate_http_url("https://example.com/\r\nInjected: 1").is_err());

    // Update asset URL validator
    assert!(validate_update_asset_url(
        "https://github.com/Igniz608/DownloadManager/releases/download/v0.1.25/Setup.exe"
    )
    .is_ok());
    assert!(validate_update_asset_url(
        "https://objects.githubusercontent.com/github-production-release-asset/123"
    )
    .is_ok());
    assert!(validate_update_asset_url("http://github.com/Igniz608/Setup.exe").is_err());
    assert!(validate_update_asset_url("https://evil.com/Setup.exe").is_err());
}

#[test]
fn state_redacts_secrets_and_survives_concurrent_saves() {
    let temp = TempDirGuard::new("vortex_state_sec");
    let state_file = temp.path().join("state.json");

    let mut headers = HashMap::new();
    headers.insert("Cookie".to_string(), "SID=secret_session_cookie".to_string());
    headers.insert("Authorization".to_string(), "Bearer top_secret".to_string());
    headers.insert("User-Agent".to_string(), "VortexDL-Test".to_string());

    let mut item_done = DownloadItem {
        id: uuid::Uuid::new_v4(),
        package_id: None,
        part_index: None,
        part_total: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Completed,
        url: "https://example.com/file.zip".into(),
        filename: "file.zip".into(),
        save_dir: temp.path().to_path_buf(),
        file_path: temp.path().join("file.zip"),
        category: FileCategory::Archive,
        total_bytes: Some(10),
        downloaded_bytes: 10,
        uploaded_bytes: 0,
        speed_bps: 0,
        upload_speed_bps: 0,
        eta_seconds: Some(0),
        connections: 1,
        supports_ranges: true,
        segments: Vec::new(),
        etag: None,
        last_modified: None,
        headers: headers.clone(),
        checksum_expected: None,
        checksum_verified: None,
        media_info: None,
        torrent_info: None,
        auto_extract: false,
        extractor_override: None,
        extract_password: Some("super_secret_pw".to_string()),
        extracted_to: None,
        extraction_status: None,
        extraction_progress: None,
        created_at: chrono::Utc::now(),
        completed_at: Some(chrono::Utc::now()),
        error: None,
        priority: 0,
    };

    let mut item_paused = item_done.clone();
    item_paused.id = uuid::Uuid::new_v4();
    item_paused.status = DownloadStatus::Paused;

    let mut state = PersistedState {
        downloads: vec![item_done.clone(), item_paused],
        packages: Vec::new(),
    };
    redact_completed_secrets(&mut state);
    assert!(!state.downloads[0].headers.contains_key("Cookie"));
    assert!(!state.downloads[0].headers.contains_key("Authorization"));
    assert!(state.downloads[0].headers.contains_key("User-Agent"));
    assert!(state.downloads[0].extract_password.is_none());
    // Active/paused download still retains its headers for resume
    assert!(state.downloads[1].headers.contains_key("Cookie"));

    // 16 concurrent threads writing & reading the same state file
    item_done.headers = headers;
    let shared_state = Arc::new(PersistedState {
        downloads: vec![item_done],
        packages: Vec::new(),
    });
    let mut handles = Vec::new();
    for _ in 0..16 {
        let path = state_file.clone();
        let st = Arc::clone(&shared_state);
        handles.push(std::thread::spawn(move || {
            for _ in 0..10 {
                save_state_to_path(&path, &st).unwrap();
                let loaded = load_state_from_path(&path);
                assert_eq!(loaded.downloads.len(), 1);
                assert!(!loaded.downloads[0].headers.contains_key("Cookie"));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

#[derive(Clone)]
struct ChaosState {
    blobs: Arc<Vec<Vec<u8>>>,
    no_range_blob: Arc<Vec<u8>>,
    drop_hits: Arc<AtomicUsize>,
    rate_hits: Arc<AtomicUsize>,
}

fn deterministic_blob(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add(((i * 31) ^ (i >> 5)) as u8))
        .collect()
}

fn sha256_bytes(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

async fn handle_chaos_range(
    State(st): State<ChaosState>,
    AxumPath(idx): AxumPath<usize>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let blob = &st.blobs[idx % st.blobs.len()];
    if let Some(range_val) = headers.get("range").and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_val.strip_prefix("bytes=") {
            if let Some((s, e)) = spec.split_once('-') {
                if let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) {
                    let end = end.min(blob.len().saturating_sub(1));
                    if start <= end && end < blob.len() {
                        let slice = Bytes::copy_from_slice(&blob[start..=end]);
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("Accept-Ranges", "bytes")
                            .header("Content-Length", slice.len().to_string())
                            .header(
                                "Content-Range",
                                format!("bytes {start}-{end}/{}", blob.len()),
                            )
                            .body(Body::from(slice))
                            .unwrap();
                    }
                }
            }
        }
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", blob.len().to_string())
        .body(Body::from(Bytes::copy_from_slice(blob)))
        .unwrap()
}

async fn handle_chaos_flaky_drop(State(st): State<ChaosState>) -> impl IntoResponse {
    let hit = st.drop_hits.fetch_add(1, Ordering::SeqCst);
    let blob = st.no_range_blob.clone();
    if hit == 0 {
        let half = blob.len() / 2;
        let first = Bytes::copy_from_slice(&blob[..half]);
        let body_stream = stream::iter(vec![
            Ok::<Bytes, std::io::Error>(first),
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "simulated mid-stream drop",
            )),
        ]);
        return Response::builder()
            .status(StatusCode::OK)
            .header("Content-Length", blob.len().to_string())
            .body(Body::from_stream(body_stream))
            .unwrap();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Length", blob.len().to_string())
        .body(Body::from(Bytes::copy_from_slice(&blob)))
        .unwrap()
}

async fn handle_chaos_flaky_429(State(st): State<ChaosState>) -> impl IntoResponse {
    let hit = st.rate_hits.fetch_add(1, Ordering::SeqCst);
    if hit < 2 {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("Retry-After", "0")
            .body(Body::from("rate limited"))
            .unwrap();
    }
    let blob = &st.no_range_blob;
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Length", blob.len().to_string())
        .body(Body::from(Bytes::copy_from_slice(blob)))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn chaos_concurrent_manager_stress_with_faulty_http_server() {
    let temp = TempDirGuard::new("vortex_chaos_stress");
    let blobs = Arc::new(vec![
        deterministic_blob(0x11, 1024 * 1024),
        deterministic_blob(0x37, 1024 * 1024),
        deterministic_blob(0x7A, 512 * 1024),
    ]);
    let no_range_blob = Arc::new(deterministic_blob(0x55, 256 * 1024));

    let state = ChaosState {
        blobs: blobs.clone(),
        no_range_blob: no_range_blob.clone(),
        drop_hits: Arc::new(AtomicUsize::new(0)),
        rate_hits: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route("/range/{idx}", get(handle_chaos_range))
        .route(
            "/no-range",
            get(|State(st): State<ChaosState>| async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", st.no_range_blob.len().to_string())
                    .body(Body::from(Bytes::copy_from_slice(&st.no_range_blob)))
                    .unwrap()
            }),
        )
        .route("/flaky-drop", get(handle_chaos_flaky_drop))
        .route("/flaky-429", get(handle_chaos_flaky_429))
        .route("/not-found", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/empty",
            get(|| async {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", "0")
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/redirect",
            get(|| async {
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header("Location", "/range/0")
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://127.0.0.1:{}", addr.port());

    let mgr = DownloadManager::new_ephemeral(
        tokio::runtime::Handle::current(),
        make_test_settings(temp.path().to_path_buf()),
    );

    let mut expected_hashes: HashMap<uuid::Uuid, String> = HashMap::new();
    let mut all_ids = Vec::new();

    // 1. Enqueue 12 concurrent duplicate-named downloads
    for i in 0..12 {
        let idx = i % blobs.len();
        let id = mgr
            .add_http_download(NewDownloadRequest {
                url: format!("{base}/range/{idx}"),
                filename: Some("dup.bin".into()),
                save_dir: Some(temp.path().to_path_buf()),
                connections: Some(4),
                headers: HashMap::new(),
                checksum: None,
                auto_extract: Some(false),
                extractor_override: None,
                extract_password: None,
                start_immediately: Some(true),
            })
            .unwrap();
        expected_hashes.insert(id, sha256_bytes(&blobs[idx]));
        all_ids.push(id);
    }

    // 2. Enqueue no-range, flaky-drop, flaky-429, redirect, empty, and 404
    let extra_cases: Vec<(&str, &str, Option<String>)> = vec![
        ("/no-range", "no_range.bin", Some(sha256_bytes(&no_range_blob))),
        ("/flaky-drop", "flaky_drop.bin", Some(sha256_bytes(&no_range_blob))),
        ("/flaky-429", "flaky_429.bin", Some(sha256_bytes(&no_range_blob))),
        ("/redirect", "redirect.bin", Some(sha256_bytes(&blobs[0]))),
        ("/empty", "empty.bin", Some(sha256_bytes(&[]))),
    ];
    for (path, name, hash) in extra_cases {
        let id = mgr
            .add_http_download(NewDownloadRequest {
                url: format!("{base}{path}"),
                filename: Some(name.into()),
                save_dir: Some(temp.path().to_path_buf()),
                connections: Some(4),
                headers: HashMap::new(),
                checksum: None,
                auto_extract: Some(false),
                extractor_override: None,
                extract_password: None,
                start_immediately: Some(true),
            })
            .unwrap();
        if let Some(h) = hash {
            expected_hashes.insert(id, h);
        }
        all_ids.push(id);
    }

    let fail_id = mgr
        .add_http_download(NewDownloadRequest {
            url: format!("{base}/not-found"),
            filename: Some("not_found.bin".into()),
            save_dir: Some(temp.path().to_path_buf()),
            connections: Some(2),
            headers: HashMap::new(),
            checksum: None,
            auto_extract: Some(false),
            extractor_override: None,
            extract_password: None,
            start_immediately: Some(true),
        })
        .unwrap();

    // 3. Concurrent chaos controller: pause/resume/priority/limiter/snapshot
    let mgr_ctrl = mgr.clone();
    let ids_ctrl = all_ids.clone();
    let chaos_task = tokio::spawn(async move {
        for round in 0..8 {
            let target = ids_ctrl[round % ids_ctrl.len()];
            mgr_ctrl.pause_download(target);
            mgr_ctrl.adjust_download_priority(target, if round % 2 == 0 { 1 } else { -1 });
            mgr_ctrl.settings.write().speed_limit_kbps = if round % 2 == 0 { 8192 } else { 0 };
            let _ = mgr_ctrl.snapshot();
            tokio::time::sleep(Duration::from_millis(45)).await;
            mgr_ctrl.resume_download(target);
        }
        mgr_ctrl.pause_all();
        tokio::time::sleep(Duration::from_millis(80)).await;
        mgr_ctrl.settings.write().speed_limit_kbps = 0;
        mgr_ctrl.resume_all();
    });
    chaos_task.await.unwrap();

    // 4. Wait up to 45s for all valid downloads to complete & 404 to fail
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let snap = mgr.snapshot();
        let all_valid_done = all_ids.iter().all(|id| {
            snap.downloads
                .iter()
                .find(|d| &d.id == id)
                .is_some_and(|d| matches!(d.status, DownloadStatus::Completed | DownloadStatus::Failed(_)))
        });
        let fail_done = snap
            .downloads
            .iter()
            .find(|d| d.id == fail_id)
            .is_some_and(|d| matches!(d.status, DownloadStatus::Failed(_)));

        if all_valid_done && fail_done {
            break;
        }
        assert!(Instant::now() < deadline, "Chaos stress test timed out");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let snap = mgr.snapshot();
    let mut unique_paths = std::collections::HashSet::new();
    for id in &all_ids {
        let item = snap.downloads.iter().find(|d| &d.id == id).unwrap();
        assert_eq!(
            item.status,
            DownloadStatus::Completed,
            "Download {} failed: {:?}",
            item.filename,
            item.error
        );
        assert!(
            unique_paths.insert(item.file_path.clone()),
            "Duplicate path collision: {:?}",
            item.file_path
        );
        let bytes = std::fs::read(&item.file_path).unwrap();
        let actual_hash = sha256_bytes(&bytes);
        assert_eq!(
            actual_hash, expected_hashes[id],
            "SHA-256 mismatch for {}",
            item.filename
        );
    }

    let fail_item = snap.downloads.iter().find(|d| d.id == fail_id).unwrap();
    assert!(matches!(fail_item.status, DownloadStatus::Failed(_)));
}
