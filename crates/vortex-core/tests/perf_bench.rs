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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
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

#[tokio::test]
#[ignore = "benchmark battery"]
async fn benchmark_non_torrent_pipeline() {
    println!("\n================ VORTEXDL NON-TORRENT BENCHMARK SUITE ================");

    // 1. Segmented throughput benchmark (64 MiB, 8 connections, local HTTP)
    {
        let size = 64 * 1024 * 1024usize;
        let payload = Arc::new(vec![0xA5u8; size]);
        let payload_h = payload.clone();
        let payload_g = payload.clone();

        let app = Router::new().route(
            "/big.bin",
            head(move || {
                let len = payload_h.len();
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
                let data = payload_g.clone();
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

        let dir = std::env::temp_dir().join(format!("vortex_bench_seg_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());

        let started_at = Instant::now();
        let first_nonzero_ms = Arc::new(AtomicU64::new(0));
        let first_speed_ms = Arc::new(AtomicU64::new(0));
        let fnz = first_nonzero_ms.clone();
        let fsp = first_speed_ms.clone();
        let on_prog: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(move |snap| {
            if snap.downloaded_bytes > 0 {
                let _ = fnz.compare_exchange(
                    0,
                    started_at.elapsed().as_millis().max(1) as u64,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
            if snap.speed_bps > 0 {
                let _ = fsp.compare_exchange(
                    0,
                    started_at.elapsed().as_millis().max(1) as u64,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        });

        let item = make_http_item(format!("http://{addr}/big.bin"), dir.clone(), "big.bin", 8);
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
        .unwrap();
        let total_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        let mbps = (size as f64 / (1024.0 * 1024.0)) / (total_ms / 1000.0);
        println!(
            "[BENCH 1 - 64MiB Segmented (8 conn)] total={total_ms:.1}ms throughput={mbps:.1} MB/s first_bytes={}ms first_speed={}ms",
            first_nonzero_ms.load(Ordering::Relaxed),
            first_speed_ms.load(Ordering::Relaxed),
        );
        assert_eq!(res.downloaded_bytes, size as u64);
        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 2. Single-stream TTFB & double-request benchmark (HEAD 405, 80ms TTFB, no Range)
    {
        let payload = Arc::new(vec![0x5Au8; 2 * 1024 * 1024]);
        let hits = Arc::new(AtomicUsize::new(0));

        #[derive(Clone)]
        struct SingleBenchState {
            payload: Arc<Vec<u8>>,
            hits: Arc<AtomicUsize>,
        }

        async fn get_single(State(st): State<SingleBenchState>) -> impl IntoResponse {
            st.hits.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(80)).await;
            Response::builder()
                .status(StatusCode::OK)
                .header("Content-Length", st.payload.len().to_string())
                .body(Body::from(Bytes::copy_from_slice(&st.payload)))
                .unwrap()
        }

        let state = SingleBenchState {
            payload: payload.clone(),
            hits: hits.clone(),
        };
        let app = Router::new()
            .route(
                "/single.bin",
                head(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(get_single),
            )
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_bench_sgl_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());

        let started_at = Instant::now();
        let first_speed_ms = Arc::new(AtomicU64::new(0));
        let fsp = first_speed_ms.clone();
        let on_prog: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(move |snap| {
            if snap.speed_bps > 0 {
                let _ = fsp.compare_exchange(
                    0,
                    started_at.elapsed().as_millis().max(1) as u64,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        });

        let item = make_http_item(
            format!("http://{addr}/single.bin"),
            dir.clone(),
            "single.bin",
            8,
        );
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
        .unwrap();
        let total_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[BENCH 2 - 2MiB Single-stream (80ms TTFB, HEAD=405)] total={total_ms:.1}ms get_requests={} first_speed={}ms",
            hits.load(Ordering::SeqCst),
            first_speed_ms.load(Ordering::Relaxed),
        );
        assert_eq!(res.downloaded_bytes, payload.len() as u64);
        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 3. HEAD omits Accept-Ranges, server actually supports Range + caps per-conn speed (300 KB/s per conn, 4 MiB)
    {
        let size = 4 * 1024 * 1024usize;
        let payload = Arc::new(vec![0x33u8; size]);
        let p_h = payload.clone();
        let p_g = payload.clone();

        let app = Router::new().route(
            "/no_accept_ranges.bin",
            head(move || {
                let len = p_h.len();
                async move {
                    // Notice: Content-Length present, Accept-Ranges OMITTED!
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
                    let (start, end, is_range) = if let Some(spec) = headers
                        .get("range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("bytes="))
                    {
                        let (s, e) = spec.split_once('-').unwrap();
                        let start: usize = s.parse().unwrap_or(0);
                        let end: usize = e
                            .parse::<usize>()
                            .unwrap_or(data.len() - 1)
                            .min(data.len() - 1);
                        (start, end, true)
                    } else {
                        (0, data.len() - 1, false)
                    };

                    // Stream in 64 KiB chunks paced at ~400 KB/s per connection (160ms per 64KiB)
                    let slice = data[start..=end].to_vec();
                    let total_len = data.len();
                    let slice_len = slice.len();
                    let s = stream::unfold((slice, 0usize), |(buf, pos)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        let next_end = (pos + 64 * 1024).min(buf.len());
                        if next_end - pos > 1 {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        let chunk = Bytes::copy_from_slice(&buf[pos..next_end]);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next_end)))
                    });

                    let mut b = Response::builder();
                    if is_range {
                        b = b
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("Content-Range", format!("bytes {start}-{end}/{total_len}"));
                    } else {
                        b = b.status(StatusCode::OK);
                    }
                    b.header("Content-Length", slice_len.to_string())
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

        let dir = std::env::temp_dir().join(format!("vortex_bench_omit_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());

        let started_at = Instant::now();
        let item = make_http_item(
            format!("http://{addr}/no_accept_ranges.bin"),
            dir.clone(),
            "no_accept_ranges.bin",
            8,
        );
        let res = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        let total_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[BENCH 3 - 4MiB Throttled-per-conn + HEAD omits Accept-Ranges] total={total_ms:.1}ms supports_ranges={} segments={}",
            res.supports_ranges,
            res.segments.len()
        );
        assert_eq!(res.downloaded_bytes, size as u64);
        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 4. Slow tail worker (700 KiB tail at 25ms/16KiB while 7 workers finish fast)
    {
        let size = 4 * 1024 * 1024usize;
        let payload = Arc::new(vec![0x77u8; size]);
        let req_count = Arc::new(AtomicUsize::new(0));
        let p_h = payload.clone();
        let p_g = payload.clone();
        let rc = req_count.clone();

        let app = Router::new().route(
            "/slowtail.bin",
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
                let rc = rc.clone();
                async move {
                    let hit = rc.fetch_add(1, Ordering::SeqCst);
                    let spec = headers
                        .get("range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("bytes="))
                        .unwrap();
                    let (s, e) = spec.split_once('-').unwrap();
                    let start: usize = s.parse().unwrap();
                    let end: usize = e.parse::<usize>().unwrap().min(data.len() - 1);
                    let slice = data[start..=end].to_vec();
                    let slice_len = slice.len();
                    let total_len = data.len();
                    let is_slow_first = hit == 0;
                    let body_stream = stream::unfold((slice, 0usize), move |(buf, pos)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        let step = if is_slow_first { 16 * 1024 } else { 256 * 1024 };
                        let next_end = (pos + step).min(buf.len());
                        if is_slow_first {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                        Some((
                            Ok::<Bytes, std::io::Error>(Bytes::copy_from_slice(&buf[pos..next_end])),
                            (buf, next_end),
                        ))
                    });
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header("Content-Length", slice_len.to_string())
                        .header("Content-Range", format!("bytes {start}-{end}/{total_len}"))
                        .body(Body::from_stream(body_stream))
                        .unwrap()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_bench_tail_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());

        let started_at = Instant::now();
        let item = make_http_item(
            format!("http://{addr}/slowtail.bin"),
            dir.clone(),
            "slowtail.bin",
            8,
        );
        let res = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        let total_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[BENCH 4 - 4MiB Slow Worker 0 + Work-Stealing] total={total_ms:.1}ms segments_created={}",
            res.segments.len()
        );
        assert_eq!(res.downloaded_bytes, size as u64);
        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 5. Native HLS 40-segment download benchmark (30ms per segment)
    {
        let seg_count = 40usize;
        let seg_bytes = Arc::new(vec![0x47u8; 64 * 1024]);
        let seg_b = seg_bytes.clone();
        let mut m3u8 = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n");
        for i in 0..seg_count {
            m3u8.push_str(&format!("#EXTINF:2.0,\n/seg_{i}.ts\n"));
        }
        m3u8.push_str("#EXT-X-ENDLIST\n");
        let m3u8 = Arc::new(m3u8);
        let m3u8_clone = m3u8.clone();

        let app = Router::new()
            .route(
                "/master.m3u8",
                get(move || {
                    let text = m3u8_clone.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "application/vnd.apple.mpegurl")
                            .body(Body::from((*text).clone()))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/{seg_name}",
                get(move || {
                    let b = seg_b.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(Body::from(Bytes::copy_from_slice(&b)))
                            .unwrap()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_bench_hls_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = build_http_client().unwrap();
        let cancel = Arc::new(DownloadCancelHandle::new());

        let mut item = make_http_item(
            format!("http://{addr}/master.m3u8"),
            dir.clone(),
            "video.mp4",
            12,
        );
        item.kind = DownloadKind::Media;
        item.media_info = Some(MediaDownloadMeta {
            format_id: None,
            quality_label: Some("HLS".into()),
            title: Some("bench_hls".into()),
            duration_secs: None,
            is_hls: true,
            is_dash: false,
            audio_only: false,
            embed_subtitles: false,
            extractor_used: "native-hls".into(),
        });

        let started_at = Instant::now();
        let first_speed_ms = Arc::new(AtomicU64::new(0));
        let fsp = first_speed_ms.clone();
        let res = run_media_download_with_resolver(
            client,
            item,
            None,
            None,
            cancel,
            None,
            move |_st, _fnm, _fp, _dl, _tot, spd, _eta| {
                if spd > 0 {
                    let _ = fsp.compare_exchange(
                        0,
                        started_at.elapsed().as_millis().max(1) as u64,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                }
            },
        )
        .await
        .unwrap();
        let total_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[BENCH 5 - Native HLS 40x64KiB (30ms/seg)] total={total_ms:.1}ms first_speed={}ms downloaded={}",
            first_speed_ms.load(Ordering::Relaxed),
            res.downloaded_bytes
        );
        assert_eq!(res.downloaded_bytes, (seg_count * 64 * 1024) as u64);
        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    println!("======================================================================\n");
    let _ = Mutex::new(());
}
