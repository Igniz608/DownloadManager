use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Response, StatusCode},
    response::IntoResponse,
    routing::{get, head},
};
use bytes::Bytes;
use futures::stream;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use vortex_core::http_engine::{
    BandwidthLimiter, DownloadCancelHandle, ProgressSnapshot, build_http_client,
    run_http_download_with_options,
};
use vortex_core::media_engine::run_media_download_with_resolver;
use vortex_core::model::{
    DownloadItem, DownloadKind, DownloadStatus, FileCategory, MediaDownloadMeta,
};

fn make_http_item(url: String, dir: PathBuf, filename: &str, connections: usize) -> DownloadItem {
    DownloadItem {
        id: uuid::Uuid::new_v4(),
        package_id: None,
        part_index: None,
        part_total: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Queued,
        url,
        filename: filename.to_string(),
        save_dir: dir.clone(),
        file_path: dir.join(filename),
        category: FileCategory::Other,
        total_bytes: None,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
        speed_bps: 0,
        upload_speed_bps: 0,
        eta_seconds: None,
        connections,
        supports_ranges: false,
        segments: Vec::new(),
        etag: None,
        last_modified: None,
        headers: HashMap::new(),
        checksum_expected: None,
        checksum_verified: None,
        media_info: None,
        torrent_info: None,
        auto_extract: false,
        extractor_override: None,
        extract_password: None,
        extracted_to: None,
        extraction_status: None,
        extraction_progress: None,
        created_at: chrono::Utc::now(),
        completed_at: None,
        error: None,
        priority: 0,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_time_url_single_stream_reuses_probe_response() {
    #[derive(Clone)]
    struct OneTimeState {
        payload: Arc<Vec<u8>>,
        hits: Arc<AtomicUsize>,
    }

    async fn get_once(State(st): State<OneTimeState>) -> impl IntoResponse {
        let n = st.hits.fetch_add(1, Ordering::SeqCst);
        if n > 0 {
            return Response::builder()
                .status(StatusCode::GONE)
                .body(Body::from("token expired"))
                .unwrap();
        }
        Response::builder()
            .status(StatusCode::OK)
            .header("Content-Length", st.payload.len().to_string())
            .header("Content-Disposition", r#"attachment; filename="once.bin""#)
            .body(Body::from(Bytes::copy_from_slice(&st.payload)))
            .unwrap()
    }

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/once",
            head(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(get_once),
        )
        .with_state(OneTimeState {
            payload: Arc::new(payload.clone()),
            hits: hits.clone(),
        });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_once_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let client = build_http_client().unwrap();
    let limiter = BandwidthLimiter::new(0);
    let cancel = Arc::new(DownloadCancelHandle::new());

    let saw_nonzero_speed = Arc::new(AtomicBool::new(false));
    let speed_flag = saw_nonzero_speed.clone();
    let on_prog: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(move |snap| {
        if snap.speed_bps > 0 {
            speed_flag.store(true, Ordering::Relaxed);
        }
    });

    let item = make_http_item(format!("http://{addr}/once"), dir.clone(), "once.bin", 8);
    let res = run_http_download_with_options(
        client,
        item,
        false,
        false,
        limiter,
        cancel,
        on_prog,
    )
    .await
    .expect("one-time URL should finish in a single GET by reusing probe response");

    assert_eq!(res.status, DownloadStatus::Completed);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(saw_nonzero_speed.load(Ordering::Relaxed));
    assert_eq!(std::fs::read(&res.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn head_without_accept_ranges_probes_and_unlocks_segmented_mode() {
    let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| (i % 197) as u8).collect();
    let p_h = Arc::new(payload.clone());
    let p_g = p_h.clone();

    let app = Router::new().route(
        "/omits_accept_ranges.bin",
        head(move || {
            let len = p_h.len();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", len.to_string())
                    .body(Body::empty())
                    .unwrap()
            }
        })
        .get(move |headers: HeaderMap| {
            let data = p_g.clone();
            async move {
                if let Some(spec) = headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("bytes="))
                {
                    if let Some((s, e)) = spec.split_once('-') {
                        let start: usize = s.parse().unwrap_or(0);
                        let end: usize = e
                            .parse::<usize>()
                            .unwrap_or(data.len() - 1)
                            .min(data.len() - 1);
                        let slice = Bytes::copy_from_slice(&data[start..=end]);
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("Content-Length", slice.len().to_string())
                            .header(
                                "Content-Range",
                                format!("bytes {start}-{end}/{}", data.len()),
                            )
                            .body(Body::from(slice))
                            .unwrap();
                    }
                }
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", data.len().to_string())
                    .body(Body::from(Bytes::copy_from_slice(&data)))
                    .unwrap()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_unlock_seg_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let item = make_http_item(
        format!("http://{addr}/omits_accept_ranges.bin"),
        dir.clone(),
        "omits_accept_ranges.bin",
        8,
    );
    let res = run_http_download_with_options(
        build_http_client().unwrap(),
        item,
        false,
        false,
        BandwidthLimiter::new(0),
        Arc::new(DownloadCancelHandle::new()),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();

    assert_eq!(res.status, DownloadStatus::Completed);
    assert!(res.supports_ranges);
    assert!(res.segments.len() >= 8);
    assert_eq!(std::fs::read(&res.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_stream_resumes_mid_drop_via_range() {
    #[derive(Clone)]
    struct DropState {
        payload: Arc<Vec<u8>>,
        hits: Arc<AtomicUsize>,
    }

    async fn get_drop(State(st): State<DropState>, headers: HeaderMap) -> impl IntoResponse {
        let hit = st.hits.fetch_add(1, Ordering::SeqCst);
        if hit == 0 {
            // Probe GET Range=0-0 -> return 200 OK (no Range initially advertised) and drop at 512 KiB
            let first = Bytes::copy_from_slice(&st.payload[..512 * 1024]);
            let s = stream::iter(vec![
                Ok::<Bytes, std::io::Error>(first),
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "simulated mid-stream reset",
                )),
            ]);
            return Response::builder()
                .status(StatusCode::OK)
                .header("Content-Length", st.payload.len().to_string())
                .body(Body::from_stream(s))
                .unwrap();
        }
        let start = headers
            .get("range")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("bytes="))
            .and_then(|s| s.split_once('-'))
            .and_then(|(a, _)| a.parse::<usize>().ok())
            .unwrap_or(0);
        let slice = Bytes::copy_from_slice(&st.payload[start..]);
        Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(
                "Content-Range",
                format!("bytes {start}-{}/{}", st.payload.len() - 1, st.payload.len()),
            )
            .header("Content-Length", slice.len().to_string())
            .body(Body::from(slice))
            .unwrap()
    }

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 229) as u8).collect();
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/drop.bin",
            head(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(get_drop),
        )
        .with_state(DropState {
            payload: Arc::new(payload.clone()),
            hits: hits.clone(),
        });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_drop_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let item = make_http_item(format!("http://{addr}/drop.bin"), dir.clone(), "drop.bin", 4);
    let res = run_http_download_with_options(
        build_http_client().unwrap(),
        item,
        false,
        false,
        BandwidthLimiter::new(0),
        Arc::new(DownloadCancelHandle::new()),
        Arc::new(|_| {}),
    )
    .await
    .expect("single stream should resume seamlessly via Range after mid-stream reset");

    assert_eq!(res.status, DownloadStatus::Completed);
    assert!(hits.load(Ordering::SeqCst) >= 2);
    assert_eq!(std::fs::read(&res.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segmented_download_recovers_from_transient_zero_byte_206_and_mid_reset() {
    #[derive(Clone)]
    struct FlakySegState {
        payload: Arc<Vec<u8>>,
        calls: Arc<AtomicUsize>,
    }

    async fn get_flaky(State(st): State<FlakySegState>, headers: HeaderMap) -> impl IntoResponse {
        let n = st.calls.fetch_add(1, Ordering::SeqCst);
        let range = headers
            .get("range")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("bytes="))
            .and_then(|s| s.split_once('-'));
        let (start, end) = match range {
            Some((s, e)) => (
                s.parse::<usize>().unwrap_or(0),
                e.parse::<usize>()
                    .unwrap_or(st.payload.len() - 1)
                    .min(st.payload.len() - 1),
            ),
            None => (0, st.payload.len() - 1),
        };
        if n == 1 {
            // 0-byte premature EOF on 206
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    "Content-Range",
                    format!("bytes {start}-{end}/{}", st.payload.len()),
                )
                .body(Body::empty())
                .unwrap();
        }
        if n == 2 && end > start + 65_536 {
            // Partial data followed by TCP reset
            let first = Bytes::copy_from_slice(&st.payload[start..start + 65_536]);
            let s = stream::iter(vec![
                Ok::<Bytes, std::io::Error>(first),
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "reset",
                )),
            ]);
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    "Content-Range",
                    format!("bytes {start}-{end}/{}", st.payload.len()),
                )
                .body(Body::from_stream(s))
                .unwrap();
        }
        let slice = Bytes::copy_from_slice(&st.payload[start..=end]);
        Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header("Content-Length", slice.len().to_string())
            .header(
                "Content-Range",
                format!("bytes {start}-{end}/{}", st.payload.len()),
            )
            .body(Body::from(slice))
            .unwrap()
    }

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 211) as u8).collect();
    let p_h = Arc::new(payload.clone());
    let app = Router::new()
        .route(
            "/flaky_seg.bin",
            head(move || {
                let len = p_h.len();
                async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", len.to_string())
                        .header("Accept-Ranges", "bytes")
                        .body(Body::empty())
                        .unwrap()
                }
            })
            .get(get_flaky),
        )
        .with_state(FlakySegState {
            payload: Arc::new(payload.clone()),
            calls: Arc::new(AtomicUsize::new(0)),
        });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_flaky_seg_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let item = make_http_item(
        format!("http://{addr}/flaky_seg.bin"),
        dir.clone(),
        "flaky_seg.bin",
        4,
    );
    let res = run_http_download_with_options(
        build_http_client().unwrap(),
        item,
        false,
        false,
        BandwidthLimiter::new(0),
        Arc::new(DownloadCancelHandle::new()),
        Arc::new(|_| {}),
    )
    .await
    .expect("segmented download should recover from 0-byte 206 and mid-stream reset");

    assert_eq!(res.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&res.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segmented_work_stealing_splits_slow_worker_tail() {
    let size = 4 * 1024 * 1024usize;
    let payload: Vec<u8> = (0..size).map(|i| (i % 193) as u8).collect();
    let p_h = Arc::new(payload.clone());
    let p_g = p_h.clone();

    let app = Router::new().route(
        "/tail.bin",
        head(move || {
            let len = p_h.len();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", len.to_string())
                    .header("Accept-Ranges", "bytes")
                    .body(Body::empty())
                    .unwrap()
            }
        })
        .get(move |headers: HeaderMap| {
            let data = p_g.clone();
            async move {
                let spec = headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("bytes="))
                    .unwrap();
                let (s, e) = spec.split_once('-').unwrap();
                let start: usize = s.parse().unwrap();
                let end: usize = e.parse::<usize>().unwrap().min(data.len() - 1);
                let is_slow_seg0 = start == 0 && end >= 256 * 1024;
                if is_slow_seg0 {
                    let mut chunks = Vec::new();
                    let mut pos = start;
                    while pos <= end {
                        let next = (pos + 32 * 1024).min(end + 1);
                        chunks.push(Bytes::copy_from_slice(&data[pos..next]));
                        pos = next;
                    }
                    let s = stream::unfold(chunks.into_iter(), |mut it| async move {
                        let c = it.next()?;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Some((Ok::<Bytes, std::io::Error>(c), it))
                    });
                    return Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header("Content-Length", (end - start + 1).to_string())
                        .header(
                            "Content-Range",
                            format!("bytes {start}-{end}/{}", data.len()),
                        )
                        .body(Body::from_stream(s))
                        .unwrap();
                }
                let slice = Bytes::copy_from_slice(&data[start..=end]);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("Content-Length", slice.len().to_string())
                    .header(
                        "Content-Range",
                        format!("bytes {start}-{end}/{}", data.len()),
                    )
                    .body(Body::from(slice))
                    .unwrap()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_steal_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let item = make_http_item(format!("http://{addr}/tail.bin"), dir.clone(), "tail.bin", 8);
    let res = run_http_download_with_options(
        build_http_client().unwrap(),
        item,
        false,
        false,
        BandwidthLimiter::new(0),
        Arc::new(DownloadCancelHandle::new()),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();

    assert_eq!(res.status, DownloadStatus::Completed);
    assert!(res.segments.len() > 8, "work-stealing should split slow worker 0 tail");
    assert_eq!(std::fs::read(&res.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segmented_buffered_pause_and_resume_preserves_exact_bytes() {
    let size = 6 * 1024 * 1024usize;
    let payload: Vec<u8> = (0..size).map(|i| ((i * 7) % 251) as u8).collect();
    let p_h = Arc::new(payload.clone());
    let p_g = p_h.clone();

    let app = Router::new().route(
        "/pause_resume.bin",
        head(move || {
            let len = p_h.len();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Length", len.to_string())
                    .header("Accept-Ranges", "bytes")
                    .body(Body::empty())
                    .unwrap()
            }
        })
        .get(move |headers: HeaderMap| {
            let data = p_g.clone();
            async move {
                let spec = headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("bytes="))
                    .unwrap();
                let (s, e) = spec.split_once('-').unwrap();
                let start: usize = s.parse().unwrap();
                let end: usize = e.parse::<usize>().unwrap().min(data.len() - 1);
                let mut chunks = Vec::new();
                let mut pos = start;
                while pos <= end {
                    let next = (pos + 64 * 1024).min(end + 1);
                    chunks.push(Bytes::copy_from_slice(&data[pos..next]));
                    pos = next;
                }
                let s = stream::unfold(chunks.into_iter(), |mut it| async move {
                    let c = it.next()?;
                    tokio::time::sleep(Duration::from_millis(8)).await;
                    Some((Ok::<Bytes, std::io::Error>(c), it))
                });
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("Content-Length", (end - start + 1).to_string())
                    .header(
                        "Content-Range",
                        format!("bytes {start}-{end}/{}", data.len()),
                    )
                    .body(Body::from_stream(s))
                    .unwrap()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_pause_res_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let client = build_http_client().unwrap();
    let item = make_http_item(
        format!("http://{addr}/pause_resume.bin"),
        dir.clone(),
        "pause_resume.bin",
        4,
    );

    let cancel1 = Arc::new(DownloadCancelHandle::new());
    let cancel_trigger = cancel1.clone();
    let latest_item = Arc::new(Mutex::new(item.clone()));
    let latest_ref = latest_item.clone();
    let on_prog1: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(move |snap| {
        if let Ok(mut g) = latest_ref.try_lock() {
            if let Some(segs) = snap.segments {
                g.segments = segs;
            }
            g.downloaded_bytes = snap.downloaded_bytes;
        }
        if snap.downloaded_bytes >= 1024 * 1024 {
            cancel_trigger.pause();
        }
    });

    let paused_item = run_http_download_with_options(
        client.clone(),
        item,
        false,
        false,
        BandwidthLimiter::new(0),
        cancel1,
        on_prog1,
    )
    .await
    .expect("pause should return Ok(Paused)");

    assert_eq!(paused_item.status, DownloadStatus::Paused);
    assert!(paused_item.downloaded_bytes > 0);
    assert!(paused_item.downloaded_bytes < size as u64);

    // Resume from paused_item (preserving buffered-flushed segments)
    let mut resume_item = paused_item;
    resume_item.status = DownloadStatus::Queued;
    let finished = run_http_download_with_options(
        client,
        resume_item,
        false,
        false,
        BandwidthLimiter::new(0),
        Arc::new(DownloadCancelHandle::new()),
        Arc::new(|_| {}),
    )
    .await
    .expect("resume should complete cleanly");

    assert_eq!(finished.status, DownloadStatus::Completed);
    assert_eq!(finished.downloaded_bytes, size as u64);
    assert_eq!(std::fs::read(&finished.file_path).unwrap(), payload);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_hls_streams_in_order_with_retry_and_backoff() {
    let seg_count = 32usize;
    let seg_size = 64 * 1024usize;
    let mut expected_bytes = Vec::with_capacity(seg_count * seg_size);
    let mut segments = Vec::with_capacity(seg_count);
    for idx in 0..seg_count {
        let mut s = vec![0u8; seg_size];
        for (j, b) in s.iter_mut().enumerate() {
            *b = ((idx * 31 + j) % 251) as u8;
        }
        expected_bytes.extend_from_slice(&s);
        segments.push(Bytes::from(s));
    }

    let segs_arc = Arc::new(segments);
    let seg_hits = Arc::new(AtomicUsize::new(0));
    let mut media_m3u8 = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
    for i in 0..seg_count {
        media_m3u8.push_str(&format!("#EXTINF:2.0,\n/hls/seg_{i}.ts\n"));
    }
    media_m3u8.push_str("#EXT-X-ENDLIST\n");
    let master_m3u8 = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3000000\n/hls/media.m3u8\n";

    let master_body = master_m3u8.to_string();
    let media_body = media_m3u8;

    let app = Router::new()
        .route(
            "/hls/master.m3u8",
            get(move || {
                let body = master_body.clone();
                async move { body }
            }),
        )
        .route(
            "/hls/media.m3u8",
            get(move || {
                let body = media_body.clone();
                async move { body }
            }),
        )
        .route(
            "/hls/{seg}",
            get(move |axum::extract::Path(seg): axum::extract::Path<String>| {
                let segs = segs_arc.clone();
                let hits = seg_hits.clone();
                async move {
                    let hit = hits.fetch_add(1, Ordering::SeqCst);
                    if hit % 7 == 3 {
                        return Response::builder()
                            .status(StatusCode::SERVICE_UNAVAILABLE)
                            .body(Body::from("retry"))
                            .unwrap();
                    }
                    let idx: usize = seg
                        .trim_start_matches("seg_")
                        .trim_end_matches(".ts")
                        .parse()
                        .unwrap();
                    Response::builder()
                        .status(StatusCode::OK)
                        .body(Body::from(segs[idx].clone()))
                        .unwrap()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = std::env::temp_dir().join(format!("vortex_hls_res_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut item = make_http_item(
        format!("http://{addr}/hls/master.m3u8"),
        dir.clone(),
        "hls_test.mp4",
        8,
    );
    item.kind = DownloadKind::Media;
    item.media_info = Some(MediaDownloadMeta {
        format_id: None,
        quality_label: Some("1080p".to_string()),
        title: Some("hls_resilience".to_string()),
        duration_secs: None,
        is_hls: true,
        is_dash: false,
        audio_only: false,
        embed_subtitles: false,
        extractor_used: "native-hls".to_string(),
    });

    let saw_speed = Arc::new(AtomicBool::new(false));
    let sp_flag = saw_speed.clone();
    let res = run_media_download_with_resolver(
        build_http_client().unwrap(),
        item,
        None,
        None, // Force native HLS path without ffmpeg muxing
        Arc::new(DownloadCancelHandle::new()),
        None,
        move |_st, _fn, _fp, _dl, _tot, speed, _eta| {
            if speed > 0 {
                sp_flag.store(true, Ordering::Relaxed);
            }
        },
    )
    .await
    .expect("native HLS should stream in-order and recover from transient 503s");

    assert_eq!(res.status, DownloadStatus::Completed);
    assert!(saw_speed.load(Ordering::Relaxed));
    assert_eq!(res.downloaded_bytes, expected_bytes.len() as u64);
    assert_eq!(std::fs::read(&res.file_path).unwrap(), expected_bytes);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
