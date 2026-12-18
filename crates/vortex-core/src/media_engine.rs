use crate::extractor::find_in_path;
use crate::http_engine::{
    BandwidthLimiter, DestinationResolver, DownloadCancelHandle, apply_custom_headers,
    build_initial_segments, part_file_path, run_http_download_with_options_and_resolver,
    unique_destination_path,
};
use crate::model::{
    AppSettings, CompressionJobStatus, DownloadItem, DownloadStatus, FileCategory,
    MediaFormatOption, MediaPlaylistEntry, MediaProbeResult, SegmentState, VideoCompressionCodec,
    VideoCompressionPlan, VideoProbeInfo,
};
use crate::package_grabber::sanitize_filename;
use crate::state::bin_dir;
use anyhow::{Context, Result, anyhow};
use reqwest::Client;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const YTDLP_CONCURRENT_FRAGMENTS: &str = "12";
const YTDLP_BUFFER_SIZE: &str = "512K";

#[cfg(windows)]
mod win_job {
    use core::ffi::c_void;

    type Handle = *mut c_void;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    unsafe extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> i32;
        fn TerminateJobObject(h_job: Handle, u_exit_code: u32) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    pub struct JobGuard {
        handle: Handle,
    }

    // SAFETY: Windows Job Object handles are kernel handles safe to send/share across threads
    // when access is synchronized through &mut self / Drop.
    unsafe impl Send for JobGuard {}
    unsafe impl Sync for JobGuard {}

    impl JobGuard {
        pub fn attach(child: &tokio::process::Child) -> Option<Self> {
            let proc_handle = child.raw_handle()?;
            let job = unsafe { CreateJobObjectW(core::ptr::null_mut(), core::ptr::null()) };
            if job.is_null() {
                return None;
            }
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set_ok = unsafe {
                SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&raw const info).cast(),
                    core::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
            if set_ok == 0 {
                unsafe {
                    CloseHandle(job);
                }
                return None;
            }
            let assigned = unsafe { AssignProcessToJobObject(job, proc_handle) };
            if assigned == 0 {
                unsafe {
                    CloseHandle(job);
                }
                return None;
            }
            Some(Self { handle: job })
        }

        pub fn terminate(&self) {
            if !self.handle.is_null() {
                unsafe {
                    TerminateJobObject(self.handle, 1);
                }
            }
        }
    }

    impl Drop for JobGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

struct ManagedChild {
    child: tokio::process::Child,
    pid: Option<u32>,
    exited: bool,
    #[cfg(windows)]
    job: Option<win_job::JobGuard>,
}

impl ManagedChild {
    fn spawn(mut cmd: Command) -> std::io::Result<Self> {
        cmd.kill_on_drop(true);
        let child = cmd.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        let job = win_job::JobGuard::attach(&child);
        Ok(Self {
            child,
            pid,
            exited: false,
            #[cfg(windows)]
            job,
        })
    }

    fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child.stdout.take()
    }

    fn take_stderr(&mut self) -> Option<tokio::process::ChildStderr> {
        self.child.stderr.take()
    }

    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let res = self.child.wait().await;
        self.exited = true;
        res
    }

    async fn kill_tree(&mut self) {
        if self.exited {
            return;
        }
        #[cfg(windows)]
        {
            if let Some(ref job) = self.job {
                job.terminate();
            } else if let Some(pid) = self.pid {
                let _ = tokio::task::spawn_blocking(move || {
                    use std::os::windows::process::CommandExt;
                    let mut tk = std::process::Command::new("taskkill.exe");
                    tk.args(["/F", "/T", "/PID", &pid.to_string()])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(0x0800_0000);
                    let _ = tk.status();
                })
                .await;
            }
        }
        #[cfg(not(windows))]
        let _ = self.pid;

        let _ = self.child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        self.exited = true;
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !self.exited {
            #[cfg(windows)]
            if let Some(ref job) = self.job {
                job.terminate();
            }
        }
    }
}

async fn run_cancellable_output(
    mut cmd: Command,
    cancel: Option<&Arc<DownloadCancelHandle>>,
) -> Result<Option<std::process::Output>> {
    if cancel.is_some_and(|c| c.is_stopped()) {
        return Ok(None);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut managed = ManagedChild::spawn(cmd)?;
    let stdout = managed.take_stdout();
    let stderr = managed.take_stderr();

    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout {
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf).await;
        }
        buf
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr {
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf).await;
        }
        buf
    });

    let status = loop {
        if cancel.is_some_and(|c| c.is_stopped()) {
            managed.kill_tree().await;
            stdout_task.abort();
            stderr_task.abort();
            return Ok(None);
        }
        match cancel {
            Some(c) => {
                tokio::select! {
                    res = managed.wait() => break res,
                    _ = c.notify.notified() => {}
                }
            }
            None => break managed.wait().await,
        }
    };

    if cancel.is_some_and(|c| c.is_stopped()) {
        stdout_task.abort();
        stderr_task.abort();
        return Ok(None);
    }

    let status = status?;
    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();
    Ok(Some(std::process::Output {
        status,
        stdout,
        stderr,
    }))
}

#[derive(Debug, Default)]
struct YtdlpSpeedTracker {
    ema_bps: f64,
    last_sample_at: Option<Instant>,
    last_progress_at: Option<Instant>,
    last_bytes: u64,
}

impl YtdlpSpeedTracker {
    fn new() -> Self {
        Self::default()
    }

    fn current_bps(&self) -> u64 {
        self.ema_bps.round().max(0.0) as u64
    }

    fn record_sample_at(&mut self, now: Instant, downloaded_bytes: u64, raw_speed_bps: u64) -> u64 {
        let progressed = downloaded_bytes > self.last_bytes;
        if progressed {
            self.last_progress_at = Some(now);
        }

        let byte_delta_bps = if progressed {
            self.last_sample_at.and_then(|prev| {
                let dt = now.saturating_duration_since(prev).as_secs_f64();
                if dt >= 0.15 {
                    Some((downloaded_bytes - self.last_bytes) as f64 / dt)
                } else {
                    None
                }
            })
        } else {
            None
        };

        if downloaded_bytes < self.last_bytes {
            self.last_bytes = downloaded_bytes;
            self.last_sample_at = Some(now);
        } else if self.last_sample_at.is_none()
            || (progressed
                && self
                    .last_sample_at
                    .is_some_and(|prev| now.saturating_duration_since(prev) >= Duration::from_millis(150)))
        {
            self.last_bytes = downloaded_bytes;
            self.last_sample_at = Some(now);
        }

        if raw_speed_bps > 0 {
            let sample = match byte_delta_bps {
                Some(bd) if bd > 0.0 => bd * 0.65 + (raw_speed_bps as f64) * 0.35,
                _ => raw_speed_bps as f64,
            };
            if self.ema_bps <= 0.0 {
                self.ema_bps = sample;
            } else {
                let clamped = sample.clamp(self.ema_bps * 0.45, self.ema_bps * 1.65);
                self.ema_bps = self.ema_bps * 0.72 + clamped * 0.28;
            }
        } else if let Some(bd) = byte_delta_bps {
            if bd > 0.0 {
                if self.ema_bps <= 0.0 {
                    self.ema_bps = bd;
                } else {
                    let clamped = bd.clamp(self.ema_bps * 0.45, self.ema_bps * 1.65);
                    self.ema_bps = self.ema_bps * 0.72 + clamped * 0.28;
                }
            }
        } else if self.ema_bps > 0.0
            && self
                .last_progress_at
                .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(2))
        {
            self.ema_bps *= 0.85;
            if self.ema_bps < 1024.0 {
                self.ema_bps = 0.0;
            }
        }

        self.current_bps()
    }

    fn tick_at(&mut self, now: Instant) -> Option<u64> {
        if self.ema_bps <= 0.0 {
            return None;
        }
        let stalled = self
            .last_progress_at
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(1500));
        if !stalled {
            return None;
        }
        self.ema_bps *= 0.82;
        if self.ema_bps < 1024.0 {
            self.ema_bps = 0.0;
        }
        Some(self.current_bps())
    }
}

#[inline]
fn run_blocking_io<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

#[derive(Debug, Clone)]
pub struct MediaToolsStatus {
    pub yt_dlp_path: Option<String>,
    pub ffmpeg_path: Option<String>,
}

pub fn detect_media_tools(settings: &AppSettings) -> MediaToolsStatus {
    let yt_dlp_path = settings
        .yt_dlp_path
        .clone()
        .filter(|p| Path::new(p).exists() || find_in_path(p).is_some())
        .or_else(|| find_binary_everywhere(&["yt-dlp.exe", "yt-dlp"]));

    let ffmpeg_path = settings
        .ffmpeg_path
        .clone()
        .filter(|p| Path::new(p).exists() || find_in_path(p).is_some())
        .or_else(|| find_binary_everywhere(&["ffmpeg.exe", "ffmpeg"]));

    MediaToolsStatus {
        yt_dlp_path,
        ffmpeg_path,
    }
}

fn find_binary_everywhere(names: &[&str]) -> Option<String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    find_binary_with_dirs(names, &bin_dir(), exe_dir.as_deref())
}

fn find_binary_with_dirs(
    names: &[&str],
    user_bin_dir: &Path,
    exe_dir: Option<&Path>,
) -> Option<String> {
    for name in names {
        let p = user_bin_dir.join(name);
        if p.exists() {
            return Some(p.to_string_lossy().to_string());
        }
    }
    if let Some(dir) = exe_dir {
        for sub in [dir.join("bin"), dir.to_path_buf()] {
            for name in names {
                let p = sub.join(name);
                if p.exists() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }
    }
    for name in names {
        if let Some(found) = find_in_path(name) {
            return Some(found);
        }
    }
    if let Some(home) = dirs::home_dir() {
        for sub in ["scoop\\shims", ".local\\bin"] {
            for name in names {
                let p = home.join(sub).join(name);
                if p.exists() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

fn build_tool_download_client(fallback: &Client) -> Client {
    Client::builder()
        .user_agent(concat!("VortexDL/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .unwrap_or_else(|_| fallback.clone())
}

async fn download_bytes_with_retries(
    client: &Client,
    urls: &[&str],
    min_bytes: usize,
) -> Result<bytes::Bytes> {
    let mut last_err = anyhow!("Nenhuma URL de download informada");
    for url in urls {
        for attempt in 1..=2 {
            match client.get(*url).send().await {
                Ok(resp) => match resp.error_for_status() {
                    Ok(ok_resp) => match ok_resp.bytes().await {
                        Ok(bytes) if bytes.len() >= min_bytes => return Ok(bytes),
                        Ok(bytes) => {
                            last_err = anyhow!(
                                "Resposta incompleta de {url} ({} bytes)",
                                bytes.len()
                            );
                        }
                        Err(e) => last_err = anyhow!("Erro ao baixar {url} (tentativa {attempt}): {e}"),
                    },
                    Err(e) => last_err = anyhow!("HTTP erro em {url} (tentativa {attempt}): {e}"),
                },
                Err(e) => last_err = anyhow!("Falha de rede em {url} (tentativa {attempt}): {e}"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
    }
    Err(last_err)
}

pub async fn install_yt_dlp(client: &Client) -> Result<PathBuf> {
    let dir = bin_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let (bin_name, dl_url) = if cfg!(windows) {
        (
            "yt-dlp.exe",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
        )
    } else {
        (
            "yt-dlp",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux",
        )
    };
    let dest = dir.join(bin_name);
    let dl_client = build_tool_download_client(client);
    let bytes = download_bytes_with_retries(&dl_client, &[dl_url], 512 * 1024).await?;
    let tmp = dir.join(format!("{bin_name}.tmp"));
    tokio::fs::write(&tmp, &bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await;
    }
    let _ = tokio::fs::remove_file(&dest).await;
    tokio::fs::rename(&tmp, &dest).await?;
    Ok(dest)
}

pub async fn install_ffmpeg_essentials(client: &Client) -> Result<PathBuf> {
    let dir = bin_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let dl_client = build_tool_download_client(client);
    let (urls, archive_tmp_name, ffmpeg_name, ffprobe_name): (&[&str], &str, &str, &str) =
        if cfg!(windows) {
            (
                &[
                    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
                    "https://github.com/GyanD/codexffmpeg/releases/latest/download/ffmpeg-release-essentials.zip",
                    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
                ],
                "ffmpeg-essentials.zip.tmp",
                "ffmpeg.exe",
                "ffprobe.exe",
            )
        } else {
            (
                &[
                    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz",
                ],
                "ffmpeg-essentials.tar.xz.tmp",
                "ffmpeg",
                "ffprobe",
            )
        };
    let bytes = download_bytes_with_retries(&dl_client, urls, 5 * 1024 * 1024).await?;

    let zip_path = dir.join(archive_tmp_name);
    tokio::fs::write(&zip_path, &bytes).await?;

    let extract_dir = dir.join("ffmpeg_tmp");
    let _ = tokio::fs::remove_dir_all(&extract_dir).await;
    tokio::fs::create_dir_all(&extract_dir).await?;

    let tar_bin = if cfg!(windows) {
        crate::extractor::find_windows_tar().unwrap_or_else(|| "tar.exe".to_string())
    } else {
        "tar".to_string()
    };
    let mut tar_cmd = Command::new(tar_bin);
    crate::extractor::configure_silent_command(&mut tar_cmd);
    if cfg!(windows) {
        tar_cmd.arg("-xf");
    } else {
        tar_cmd.arg("-xJf");
    }
    let out = tar_cmd
        .args([
            &zip_path.to_string_lossy(),
            "-C",
            &extract_dir.to_string_lossy(),
        ])
        .output()
        .await?;

    if !out.status.success() {
        let _ = tokio::fs::remove_file(&zip_path).await;
        let _ = tokio::fs::remove_dir_all(&extract_dir).await;
        return Err(anyhow!(
            "Falha ao extrair ffmpeg: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let mut found_ffmpeg = None;
    let mut found_ffprobe = None;
    for entry in walkdir_shallow(&extract_dir) {
        if let Some(name) = entry.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case(ffmpeg_name) {
                found_ffmpeg = Some(entry);
            } else if name.eq_ignore_ascii_case(ffprobe_name) {
                found_ffprobe = Some(entry);
            }
        }
    }

    let ffmpeg_dest = dir.join(ffmpeg_name);
    let ffmpeg_tmp = dir.join(format!("{ffmpeg_name}.tmp"));
    if let Some(src) = found_ffmpeg {
        tokio::fs::copy(&src, &ffmpeg_tmp).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&ffmpeg_tmp, std::fs::Permissions::from_mode(0o755)).await;
        }
        let _ = tokio::fs::remove_file(&ffmpeg_dest).await;
        tokio::fs::rename(&ffmpeg_tmp, &ffmpeg_dest).await?;
    } else {
        let _ = tokio::fs::remove_file(&zip_path).await;
        let _ = tokio::fs::remove_dir_all(&extract_dir).await;
        return Err(anyhow!("{ffmpeg_name} não encontrado dentro do pacote baixado"));
    }
    if let Some(src) = found_ffprobe {
        let ffprobe_dest = dir.join(ffprobe_name);
        let ffprobe_tmp = dir.join(format!("{ffprobe_name}.tmp"));
        if tokio::fs::copy(&src, &ffprobe_tmp).await.is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = tokio::fs::set_permissions(&ffprobe_tmp, std::fs::Permissions::from_mode(0o755)).await;
            }
            let _ = tokio::fs::remove_file(&ffprobe_dest).await;
            let _ = tokio::fs::rename(&ffprobe_tmp, &ffprobe_dest).await;
        }
    }

    let _ = tokio::fs::remove_file(&zip_path).await;
    let _ = tokio::fs::remove_dir_all(&extract_dir).await;
    Ok(ffmpeg_dest)
}

fn walkdir_shallow(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push(p);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaUrlMatch {
    pub is_hls: bool,
    pub is_dash: bool,
}

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn has_direct_non_stream_extension(path_lower: &str) -> bool {
    let last_seg = path_lower.rsplit('/').next().unwrap_or("");
    let Some((_, ext)) = last_seg.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "zip"
            | "rar"
            | "7z"
            | "tar"
            | "gz"
            | "tgz"
            | "xz"
            | "bz2"
            | "zst"
            | "iso"
            | "img"
            | "dmg"
            | "bin"
            | "exe"
            | "msi"
            | "msix"
            | "apk"
            | "deb"
            | "rpm"
            | "pdf"
            | "epub"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "mp4"
            | "mkv"
            | "webm"
            | "avi"
            | "mov"
            | "flv"
            | "mp3"
            | "flac"
            | "wav"
            | "aac"
            | "ogg"
            | "m4a"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "svg"
            | "json"
            | "xml"
            | "txt"
            | "csv"
            | "torrent"
    )
}

pub fn detect_media_url(raw_url: &str) -> Option<MediaUrlMatch> {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return None;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let path_lower = parsed.path().to_ascii_lowercase();

    if path_lower.ends_with(".m3u8") {
        return Some(MediaUrlMatch {
            is_hls: true,
            is_dash: false,
        });
    }
    if path_lower.ends_with(".mpd") {
        return Some(MediaUrlMatch {
            is_hls: false,
            is_dash: true,
        });
    }

    if has_direct_non_stream_extension(&path_lower) {
        return None;
    }

    let is_media_platform = is_youtube_url(raw_url)
        || ((host_matches(&host, "x.com") || host_matches(&host, "twitter.com"))
            && (path_lower.contains("/status/")
                || path_lower.contains("/i/broadcasts/")
                || path_lower.contains("/i/spaces/")))
        || host_matches(&host, "vxtwitter.com")
        || host_matches(&host, "fxtwitter.com")
        || host_matches(&host, "fixupx.com")
        || host_matches(&host, "tiktok.com")
        || (host_matches(&host, "instagram.com")
            && (path_lower.starts_with("/reel")
                || path_lower.starts_with("/p/")
                || path_lower.starts_with("/tv/")
                || path_lower.starts_with("/stories/")))
        || host_matches(&host, "twitch.tv")
        || host_matches(&host, "vimeo.com")
        || (host_matches(&host, "reddit.com")
            && (path_lower.contains("/comments/") || path_lower.starts_with("/s/")))
        || host_matches(&host, "v.redd.it")
        || host_matches(&host, "fb.watch")
        || (host_matches(&host, "facebook.com")
            && (path_lower.starts_with("/watch")
                || path_lower.contains("/videos/")
                || path_lower.starts_with("/reel")
                || path_lower.starts_with("/share/v/")
                || path_lower.starts_with("/share/r/")))
        || host_matches(&host, "kick.com")
        || host_matches(&host, "rumble.com")
        || host_matches(&host, "dailymotion.com")
        || host_matches(&host, "dai.ly")
        || host_matches(&host, "streamable.com")
        || host_matches(&host, "bilibili.com")
        || host_matches(&host, "b23.tv")
        || host_matches(&host, "odysee.com")
        || host_matches(&host, "soundcloud.com")
        || host_matches(&host, "bandcamp.com")
        || (host_matches(&host, "loom.com") && path_lower.starts_with("/share/"))
        || (host_matches(&host, "bsky.app") && path_lower.contains("/post/"))
        || ((host_matches(&host, "threads.net") || host_matches(&host, "threads.com"))
            && path_lower.contains("/post/"))
        || host_matches(&host, "redgifs.com");

    if is_media_platform {
        Some(MediaUrlMatch {
            is_hls: false,
            is_dash: false,
        })
    } else {
        None
    }
}

fn is_youtube_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "youtube.com"
        || h.ends_with(".youtube.com")
        || h == "youtu.be"
        || h.ends_with(".youtu.be")
        || h == "youtube-nocookie.com"
        || h.ends_with(".youtube-nocookie.com")
}

fn has_cookie_header(headers: &HashMap<String, String>) -> bool {
    headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("cookie") && !v.trim().is_empty())
}

fn append_yt_dlp_headers(
    cmd: &mut Command,
    headers: &HashMap<String, String>,
    include_cookies: bool,
) {
    for (k, v) in headers {
        if v.trim().is_empty() {
            continue;
        }
        if !include_cookies && k.eq_ignore_ascii_case("cookie") {
            continue;
        }
        cmd.arg("--add-header").arg(format!("{k}:{v}"));
    }
}

fn detect_js_runtime() -> Option<&'static str> {
    let path_var = std::env::var_os("PATH")?;
    let candidates: &[(&str, &[&str])] = if cfg!(windows) {
        &[
            ("deno", &["deno.exe", "deno.cmd"]),
            ("node", &["node.exe"]),
            ("bun", &["bun.exe"]),
            ("qjs", &["qjs.exe"]),
        ]
    } else {
        &[
            ("deno", &["deno"]),
            ("node", &["node"]),
            ("bun", &["bun"]),
            ("qjs", &["qjs"]),
        ]
    };
    for (runtime, names) in candidates {
        for dir in std::env::split_paths(&path_var) {
            for bin in *names {
                if dir.join(bin).is_file() {
                    return Some(*runtime);
                }
            }
        }
    }
    None
}

async fn run_yt_dlp_probe(
    yt_dlp_path: &str,
    url: &str,
    headers: &HashMap<String, String>,
    include_cookies: bool,
    single_video: bool,
    cancel: Option<&Arc<DownloadCancelHandle>>,
) -> Result<Option<std::process::Output>> {
    let mut cmd = Command::new(yt_dlp_path);
    crate::extractor::configure_silent_command(&mut cmd);
    cmd.env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .args(["-J", "--no-warnings"]);
    if single_video {
        cmd.arg("--no-playlist");
    } else {
        cmd.args(["--flat-playlist", "--playlist-end", "100"]);
    }
    if let Some(rt) = detect_js_runtime() {
        cmd.args(["--js-runtimes", rt]);
    }
    append_yt_dlp_headers(&mut cmd, headers, include_cookies);
    cmd.arg("--").arg(url);
    run_cancellable_output(cmd, cancel)
        .await
        .context("Falha ao executar yt-dlp")
}

pub async fn probe_media_url(
    yt_dlp_path: &str,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<MediaProbeResult> {
    probe_media_url_impl(yt_dlp_path, url, headers, false, None).await
}

pub async fn probe_single_media_url(
    yt_dlp_path: &str,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<MediaProbeResult> {
    probe_media_url_impl(yt_dlp_path, url, headers, true, None).await
}

pub async fn probe_single_media_url_cancellable(
    yt_dlp_path: &str,
    url: &str,
    headers: &HashMap<String, String>,
    cancel: &Arc<DownloadCancelHandle>,
) -> Result<MediaProbeResult> {
    probe_media_url_impl(yt_dlp_path, url, headers, true, Some(cancel)).await
}

async fn probe_media_url_impl(
    yt_dlp_path: &str,
    url: &str,
    headers: &HashMap<String, String>,
    single_video: bool,
    cancel: Option<&Arc<DownloadCancelHandle>>,
) -> Result<MediaProbeResult> {
    let url_clean = crate::package_grabber::validate_http_url(url)?;
    let url = url_clean.as_str();
    let include_cookies = !is_youtube_url(url);
    let mut output = match run_yt_dlp_probe(
        yt_dlp_path,
        url,
        headers,
        include_cookies,
        single_video,
        cancel,
    )
    .await?
    {
        Some(out) => out,
        None => return Err(anyhow!("Análise de mídia cancelada")),
    };
    if !output.status.success() && include_cookies && has_cookie_header(headers) {
        output = match run_yt_dlp_probe(yt_dlp_path, url, headers, false, single_video, cancel)
            .await?
        {
            Some(out) => out,
            None => return Err(anyhow!("Análise de mídia cancelada")),
        };
    }
    if !output.status.success() {
        return Err(anyhow!(
            "yt-dlp erro: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let json: Value = serde_json::from_slice(&output.stdout)?;
    let title = json["title"]
        .as_str()
        .unwrap_or("Mídia sem título")
        .to_string();
    let uploader = json["uploader"].as_str().map(str::to_string);
    let duration_secs = json["duration"].as_f64();
    let thumbnail = json["thumbnail"].as_str().map(str::to_string);
    let extractor = json["extractor_key"]
        .as_str()
        .or_else(|| json["extractor"].as_str())
        .unwrap_or("yt-dlp")
        .to_string();

    let mut playlist_entries = Vec::new();
    if let Some(entries) = json["entries"].as_array() {
        for e in entries {
            let entry_url = e["url"]
                .as_str()
                .or_else(|| e["webpage_url"].as_str())
                .unwrap_or("")
                .to_string();
            if !entry_url.is_empty() {
                playlist_entries.push(MediaPlaylistEntry {
                    title: e["title"].as_str().unwrap_or("Item").to_string(),
                    url: entry_url,
                    duration_secs: e["duration"].as_f64(),
                });
            }
        }
    }

    let mut formats = Vec::new();
    if let Some(arr) = json["formats"].as_array() {
        for f in arr {
            let format_id = match f["format_id"].as_str() {
                Some(id) => id.to_string(),
                None => continue,
            };
            let ext = f["ext"].as_str().unwrap_or("mp4").to_string();
            let vcodec = f["vcodec"].as_str().map(str::to_string);
            let acodec = f["acodec"].as_str().map(str::to_string);
            let is_audio_only = vcodec.as_deref() == Some("none");
            let width = f["width"].as_u64();
            let height = f["height"].as_u64();
            let resolution = match (width, height) {
                (Some(w), Some(h)) => format!("{w}x{h}"),
                (_, Some(h)) => format!("{h}p"),
                _ => {
                    if is_audio_only {
                        "Áudio".to_string()
                    } else {
                        f["resolution"]
                            .as_str()
                            .unwrap_or("Desconhecido")
                            .to_string()
                    }
                }
            };
            let fps = f["fps"].as_f64();
            let filesize = f["filesize"].as_u64().or_else(|| f["filesize_approx"].as_u64());
            let note = f["format_note"]
                .as_str()
                .unwrap_or("")
                .to_string();
            formats.push(MediaFormatOption {
                format_id,
                ext,
                resolution,
                fps,
                vcodec,
                acodec,
                filesize,
                note,
                is_audio_only,
            });
        }
    }

    formats.reverse();

    Ok(MediaProbeResult {
        url: url.to_string(),
        title,
        uploader,
        duration_secs,
        thumbnail,
        is_playlist: !playlist_entries.is_empty(),
        playlist_count: playlist_entries.len(),
        playlist_entries,
        formats,
        extractor,
    })
}

pub async fn run_media_download<F>(
    client: Client,
    item: DownloadItem,
    yt_dlp_path: Option<String>,
    ffmpeg_path: Option<String>,
    cancel: Arc<DownloadCancelHandle>,
    on_progress: F,
) -> Result<DownloadItem>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync
        + 'static,
{
    run_media_download_with_resolver(
        client,
        item,
        yt_dlp_path,
        ffmpeg_path,
        cancel,
        None,
        on_progress,
    )
    .await
}

pub async fn run_media_download_with_resolver<F>(
    client: Client,
    mut item: DownloadItem,
    yt_dlp_path: Option<String>,
    ffmpeg_path: Option<String>,
    cancel: Arc<DownloadCancelHandle>,
    resolve_destination: Option<DestinationResolver>,
    on_progress: F,
) -> Result<DownloadItem>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync
        + 'static,
{
    tokio::fs::create_dir_all(&item.save_dir).await?;
    let on_progress = Arc::new(on_progress);
    let is_hls = item
        .media_info
        .as_ref()
        .map(|m| m.is_hls)
        .unwrap_or_else(|| item.url.to_lowercase().contains(".m3u8"));

    if is_hls && yt_dlp_path.is_none() {
        return run_native_hls_download(
            client,
            item,
            ffmpeg_path,
            cancel,
            resolve_destination,
            move |st, name, path, dl, total, spd, eta| on_progress(st, name, path, dl, total, spd, eta),
        )
        .await;
    }

    if let Some(yt_dlp) = yt_dlp_path {
        if !is_hls {
            match try_run_direct_ytdlp_http_download(
                &client,
                &yt_dlp,
                ffmpeg_path.as_deref(),
                &mut item,
                &cancel,
                resolve_destination.clone(),
                on_progress.clone(),
            )
            .await
            {
                Ok(DirectMediaOutcome::Completed) => return Ok(item),
                Ok(DirectMediaOutcome::Paused) => {
                    item.status = DownloadStatus::Paused;
                    item.speed_bps = 0;
                    return Ok(item);
                }
                Ok(DirectMediaOutcome::Fallback) => {}
                Err(err) => {
                    if cancel.paused.load(Ordering::SeqCst) {
                        item.status = DownloadStatus::Paused;
                        item.speed_bps = 0;
                        return Ok(item);
                    }
                    if cancel.cancelled.load(Ordering::SeqCst) {
                        return Err(err);
                    }
                    // Fall back to yt-dlp process if direct HTTP pipeline encounters a site-specific issue
                }
            }
        }

        let res = run_yt_dlp_download(
            &yt_dlp,
            ffmpeg_path.as_deref(),
            &mut item,
            &cancel,
            on_progress.as_ref(),
        )
        .await;
        // Check pause/cancel before treating early exit as completion
        if cancel.paused.load(Ordering::SeqCst) {
            item.status = DownloadStatus::Paused;
            item.speed_bps = 0;
            return Ok(item);
        }
        if cancel.cancelled.load(Ordering::SeqCst) {
            return Err(anyhow!("Download cancelado"));
        }
        if res.is_ok() {
            return Ok(item);
        }
        if is_hls {
            return run_native_hls_download(
                client,
                item,
                ffmpeg_path,
                cancel,
                resolve_destination,
                move |st, name, path, dl, total, spd, eta| on_progress(st, name, path, dl, total, spd, eta),
            )
            .await;
        }
        return Err(res.unwrap_err());
    }

    if is_hls {
        return run_native_hls_download(
            client,
            item,
            ffmpeg_path,
            cancel,
            resolve_destination,
            move |st, name, path, dl, total, spd, eta| on_progress(st, name, path, dl, total, spd, eta),
        )
        .await;
    }

    Err(anyhow!(
        "yt-dlp não está instalado. Clique em 'Instalar yt-dlp / FFmpeg' nas configurações ou na aba Mídia."
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DirectMediaOutcome {
    Completed,
    Paused,
    Fallback,
}

#[derive(Debug, Clone)]
struct DirectMediaStream {
    url: String,
    ext: String,
    filesize: Option<u64>,
    headers: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct DirectMediaPlan {
    title: Option<String>,
    media_id: Option<String>,
    streams: Vec<DirectMediaStream>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct DirectStreamResumeState {
    total_bytes: Option<u64>,
    downloaded_bytes: u64,
    segments: Vec<SegmentState>,
}

struct StreamProgState {
    downloaded: u64,
    total: Option<u64>,
    speed_bps: u64,
    finished: bool,
}

struct DirectMediaProgress {
    streams: Vec<StreamProgState>,
    last_emit: Option<Instant>,
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end().to_string()
}

fn build_direct_media_filename(
    title: Option<&str>,
    media_id: Option<&str>,
    ext: &str,
) -> String {
    let base_title = sanitize_filename(title.unwrap_or("video"));
    let base_title = if base_title.trim().is_empty() {
        "video".to_string()
    } else {
        base_title
    };
    let truncated_title = truncate_utf8_bytes(&base_title, 120);
    let stem = match media_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) if !truncated_title.contains(&format!("[{id}]")) => {
            format!("{truncated_title} [{id}]")
        }
        _ => truncated_title,
    };
    let clean_ext = ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    let clean_ext = if clean_ext.is_empty() {
        "mp4".to_string()
    } else {
        clean_ext
    };
    format!("{stem}.{clean_ext}")
}

fn extract_stream_headers(
    stream_val: &Value,
    root_val: &Value,
    custom_headers: &HashMap<String, String>,
    include_cookies: bool,
) -> HashMap<String, String> {
    let mut headers: HashMap<String, String> = HashMap::new();
    let header_obj = stream_val
        .get("http_headers")
        .and_then(|v| v.as_object())
        .or_else(|| root_val.get("http_headers").and_then(|v| v.as_object()));
    if let Some(obj) = header_obj {
        for (k, v) in obj {
            if let Some(val) = v.as_str() {
                if !k.trim().is_empty() && !val.is_empty() {
                    headers.insert(k.clone(), val.to_string());
                }
            }
        }
    }
    for (k, v) in custom_headers {
        if !include_cookies && k.eq_ignore_ascii_case("cookie") {
            continue;
        }
        if !k.trim().is_empty() && !v.is_empty() {
            if let Some(old_key) = headers
                .keys()
                .find(|ek| ek.eq_ignore_ascii_case(k))
                .cloned()
            {
                headers.remove(&old_key);
            }
            headers.insert(k.clone(), v.clone());
        }
    }
    headers
}

fn parse_direct_stream_entry(
    val: &Value,
    root: &Value,
    custom_headers: &HashMap<String, String>,
    include_cookies: bool,
) -> Option<DirectMediaStream> {
    let url = val.get("url").and_then(|v| v.as_str())?.trim();
    if url.is_empty() {
        return None;
    }
    let protocol = val
        .get("protocol")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if protocol != "https" && protocol != "http" {
        return None;
    }
    let ext = val
        .get("ext")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mp4")
        .to_string();
    let filesize = val.get("filesize").and_then(|v| v.as_u64()).filter(|&n| n > 0);
    let headers = extract_stream_headers(val, root, custom_headers, include_cookies);
    Some(DirectMediaStream {
        url: url.to_string(),
        ext,
        filesize,
        headers,
    })
}

fn parse_ytdlp_direct_plan(
    raw_json: &str,
    custom_headers: &HashMap<String, String>,
    include_cookies: bool,
) -> Option<DirectMediaPlan> {
    let json: Value = serde_json::from_str(raw_json.trim()).ok()?;
    let title = json
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let media_id = json
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut streams = Vec::new();
    if let Some(req_fmts) = json.get("requested_formats").and_then(|v| v.as_array()) {
        if req_fmts.is_empty() || req_fmts.len() > 2 {
            return None;
        }
        for fmt in req_fmts {
            streams.push(parse_direct_stream_entry(
                fmt,
                &json,
                custom_headers,
                include_cookies,
            )?);
        }
    } else {
        streams.push(parse_direct_stream_entry(
            &json,
            &json,
            custom_headers,
            include_cookies,
        )?);
    }

    if streams.is_empty() {
        return None;
    }

    Some(DirectMediaPlan {
        title,
        media_id,
        streams,
    })
}

fn direct_media_temp_path(save_dir: &Path, id: uuid::Uuid, idx: usize, ext: &str) -> PathBuf {
    save_dir.join(format!(".vortex_media_{id}_{idx}.{ext}"))
}

fn direct_media_state_path(save_dir: &Path, id: uuid::Uuid, idx: usize) -> PathBuf {
    save_dir.join(format!(".vortex_media_{id}_{idx}.state.json"))
}

fn direct_media_merged_temp_path(save_dir: &Path, id: uuid::Uuid, ext: &str) -> PathBuf {
    save_dir.join(format!(".vortex_media_{id}_merged.{ext}"))
}

pub(crate) fn cleanup_direct_media_temp_files(save_dir: &Path, id: uuid::Uuid) {
    let prefix = format!(".vortex_media_{id}_");
    if let Ok(entries) = std::fs::read_dir(save_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(&prefix) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

pub(crate) fn cleanup_ytdlp_part_files_for_media(
    save_dir: &Path,
    media_id: Option<&str>,
    stem_hint: Option<&str>,
) {
    let bracket_id = media_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| format!("[{id}]"));
    let clean_stem = stem_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{s}."));
    if bracket_id.is_none() && clean_stem.is_none() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(save_dir) else {
        return;
    };
    let mut pending = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_ytdlp_temp = lower.ends_with(".part")
            || lower.ends_with(".ytdl")
            || lower.contains(".part-frag");
        if !is_ytdlp_temp {
            continue;
        }
        let matches_id = bracket_id
            .as_deref()
            .is_some_and(|tok| name.contains(tok));
        let matches_stem = clean_stem
            .as_deref()
            .is_some_and(|prefix| name.starts_with(prefix));
        if matches_id || matches_stem {
            if std::fs::remove_file(&path).is_err() && path.exists() {
                pending.push(path);
            }
        }
    }
    for attempt in 0..8 {
        if pending.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
        pending.retain(|path| std::fs::remove_file(path).is_err() && path.exists());
        let _ = attempt;
    }
}

async fn resolve_ytdlp_direct_plan(
    yt_dlp_path: &str,
    item: &DownloadItem,
    cancel: &Arc<DownloadCancelHandle>,
) -> Result<Option<DirectMediaPlan>> {
    let clean_url = crate::package_grabber::validate_http_url(&item.url)?;
    let fmt_spec = item
        .media_info
        .as_ref()
        .and_then(|m| m.format_id.clone())
        .unwrap_or_else(|| "bestvideo+bestaudio/best".to_string());

    let include_cookies = !is_youtube_url(&item.url);
    let mut cmd = Command::new(yt_dlp_path);
    crate::extractor::configure_silent_command(&mut cmd);
    cmd.args([
        "-J",
        "--no-playlist",
        "--no-warnings",
        "--no-progress",
        "-f",
        &fmt_spec,
    ]);
    if let Some(js_rt) = detect_js_runtime() {
        cmd.args(["--js-runtimes", &js_rt]);
    }
    if is_youtube_url(&item.url) {
        cmd.args(["--extractor-args", "youtube:skip=hls,translated_subs"]);
    }
    for (k, v) in &item.headers {
        if !include_cookies && k.eq_ignore_ascii_case("cookie") {
            continue;
        }
        cmd.args(["--add-header", &format!("{k}: {v}")]);
    }
    cmd.arg("--").arg(&clean_url);

    let Some(output) = run_cancellable_output(cmd, Some(cancel))
        .await
        .context("Falha ao iniciar yt-dlp -J")?
    else {
        return Ok(None);
    };
    if !output.status.success() {
        return Ok(None);
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    Ok(parse_ytdlp_direct_plan(&raw, &item.headers, include_cookies))
}

async fn try_run_direct_ytdlp_http_download<F>(
    client: &Client,
    yt_dlp_path: &str,
    ffmpeg_path: Option<&str>,
    item: &mut DownloadItem,
    cancel: &Arc<DownloadCancelHandle>,
    resolve_destination: Option<DestinationResolver>,
    on_progress: Arc<F>,
) -> Result<DirectMediaOutcome>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync
        + 'static,
{
    if item
        .media_info
        .as_ref()
        .is_some_and(|m| m.audio_only || m.embed_subtitles)
    {
        return Ok(DirectMediaOutcome::Fallback);
    }

    on_progress(
        Some(DownloadStatus::Probing),
        None,
        None,
        item.downloaded_bytes,
        item.total_bytes,
        0,
        None,
    );

    let Some(plan) = resolve_ytdlp_direct_plan(yt_dlp_path, item, cancel).await? else {
        if cancel.paused.load(Ordering::SeqCst) {
            return Ok(DirectMediaOutcome::Paused);
        }
        if cancel.cancelled.load(Ordering::SeqCst) {
            return Err(anyhow!("Download cancelado"));
        }
        return Ok(DirectMediaOutcome::Fallback);
    };

    if plan.streams.len() > 1 && ffmpeg_path.is_none() {
        return Ok(DirectMediaOutcome::Fallback);
    }

    let final_ext = if plan.streams.len() > 1 {
        "mp4"
    } else {
        plan.streams[0].ext.as_str()
    };
    let desired_name = build_direct_media_filename(
        plan.title.as_deref(),
        plan.media_id.as_deref(),
        final_ext,
    );
    let mut final_path = match resolve_destination.as_ref() {
        Some(resolver) => resolver(item.id, &item.save_dir, &desired_name, false),
        None => unique_destination_path(&item.save_dir, &desired_name),
    };
    let resolved_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&desired_name)
        .to_string();

    item.filename = resolved_name.clone();
    item.file_path = final_path.clone();
    item.category = FileCategory::from_filename(&item.filename);

    let known_total: Option<u64> = if plan.streams.iter().all(|s| s.filesize.is_some()) {
        Some(plan.streams.iter().filter_map(|s| s.filesize).sum())
    } else {
        None
    };

    let mut initial_dl = 0u64;
    let mut initial_stream_states = Vec::with_capacity(plan.streams.len());
    let mut stream_already_done = vec![false; plan.streams.len()];
    let mut restored_segments: Vec<Vec<SegmentState>> = vec![Vec::new(); plan.streams.len()];
    let mut restored_bytes: Vec<u64> = vec![0; plan.streams.len()];

    for (idx, stream) in plan.streams.iter().enumerate() {
        let temp_path = direct_media_temp_path(&item.save_dir, item.id, idx, &stream.ext);
        let state_path = direct_media_state_path(&item.save_dir, item.id, idx);
        let part_path = part_file_path(&temp_path);

        if let (Some(expected_sz), Ok(meta)) = (stream.filesize, tokio::fs::metadata(&temp_path).await) {
            if meta.is_file() && meta.len() == expected_sz {
                stream_already_done[idx] = true;
                restored_bytes[idx] = expected_sz;
                initial_dl += expected_sz;
                initial_stream_states.push(StreamProgState {
                    downloaded: expected_sz,
                    total: Some(expected_sz),
                    speed_bps: 0,
                    finished: true,
                });
                continue;
            }
        }

        let mut loaded = false;
        if let Ok(raw_state) = tokio::fs::read_to_string(&state_path).await {
            if let Ok(saved) = serde_json::from_str::<DirectStreamResumeState>(&raw_state) {
                let size_matches = match (stream.filesize, saved.total_bytes) {
                    (Some(a), Some(b)) => a == b,
                    (None, Some(_)) | (None, None) => true,
                    (Some(_), None) => false,
                };
                if size_matches && part_path.is_file() && !saved.segments.is_empty() {
                    let seg_sum: u64 = saved.segments.iter().map(|s| s.downloaded).sum();
                    restored_segments[idx] = saved.segments;
                    restored_bytes[idx] = seg_sum;
                    initial_dl += seg_sum;
                    loaded = true;
                }
            }
        }
        if !loaded {
            let _ = tokio::fs::remove_file(&temp_path).await;
            let _ = tokio::fs::remove_file(&part_path).await;
            let _ = tokio::fs::remove_file(&state_path).await;
        }
        initial_stream_states.push(StreamProgState {
            downloaded: restored_bytes[idx],
            total: stream.filesize,
            speed_bps: 0,
            finished: false,
        });
    }

    on_progress(
        Some(DownloadStatus::Downloading),
        Some(resolved_name.clone()),
        Some(final_path.clone()),
        initial_dl,
        known_total,
        0,
        None,
    );

    let progress_state = Arc::new(parking_lot::Mutex::new(DirectMediaProgress {
        streams: initial_stream_states,
        last_emit: None,
    }));

    let sub_cancel = Arc::new(DownloadCancelHandle::new());
    let forward_done = Arc::new(AtomicBool::new(false));
    let parent_cancel_fwd = cancel.clone();
    let sub_cancel_fwd = sub_cancel.clone();
    let forward_done_flag = forward_done.clone();
    let cancel_forwarder = tokio::spawn(async move {
        while !forward_done_flag.load(Ordering::Relaxed) {
            if parent_cancel_fwd.paused.load(Ordering::SeqCst) {
                sub_cancel_fwd.pause();
                break;
            }
            if parent_cancel_fwd.cancelled.load(Ordering::SeqCst) {
                if parent_cancel_fwd.delete_on_cancel.load(Ordering::SeqCst) {
                    sub_cancel_fwd.delete_on_cancel.store(true, Ordering::SeqCst);
                }
                sub_cancel_fwd.cancel();
                break;
            }
            tokio::select! {
                _ = parent_cancel_fwd.notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    });

    let mut handles = Vec::with_capacity(plan.streams.len());
    for (idx, stream) in plan.streams.iter().enumerate() {
        let temp_path = direct_media_temp_path(&item.save_dir, item.id, idx, &stream.ext);
        if stream_already_done[idx] {
            let dummy_item = DownloadItem {
                id: item.id,
                package_id: None,
                part_index: None,
                part_total: None,
                kind: crate::model::DownloadKind::Http,
                status: DownloadStatus::Completed,
                url: stream.url.clone(),
                filename: temp_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("stream")
                    .to_string(),
                save_dir: item.save_dir.clone(),
                file_path: temp_path,
                category: item.category,
                total_bytes: stream.filesize,
                downloaded_bytes: restored_bytes[idx],
                uploaded_bytes: 0,
                speed_bps: 0,
                upload_speed_bps: 0,
                eta_seconds: Some(0),
                connections: 1,
                supports_ranges: true,
                segments: Vec::new(),
                etag: None,
                last_modified: None,
                headers: stream.headers.clone(),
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
                created_at: item.created_at,
                completed_at: item.completed_at,
                error: None,
                priority: item.priority,
            };
            handles.push(tokio::spawn(async move { Ok::<DownloadItem, anyhow::Error>(dummy_item) }));
            continue;
        }

        let conns = if idx == 0 {
            item.connections.max(8).clamp(1, 16)
        } else {
            item.connections.clamp(1, 4)
        };
        let initial_segments = if !restored_segments[idx].is_empty() {
            restored_segments[idx].clone()
        } else if let Some(sz) = stream.filesize {
            build_initial_segments(sz, conns)
        } else {
            Vec::new()
        };

        let sub_item = DownloadItem {
            id: uuid::Uuid::new_v4(),
            package_id: None,
            part_index: None,
            part_total: None,
            kind: crate::model::DownloadKind::Http,
            status: DownloadStatus::Downloading,
            url: stream.url.clone(),
            filename: temp_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("stream")
                .to_string(),
            save_dir: item.save_dir.clone(),
            file_path: temp_path.clone(),
            category: item.category,
            total_bytes: stream.filesize,
            downloaded_bytes: restored_bytes[idx],
            uploaded_bytes: 0,
            speed_bps: 0,
            upload_speed_bps: 0,
            eta_seconds: None,
            connections: conns,
            supports_ranges: stream.filesize.is_some(),
            segments: initial_segments,
            etag: None,
            last_modified: None,
            headers: stream.headers.clone(),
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
            created_at: item.created_at,
            completed_at: None,
            error: None,
            priority: item.priority,
        };

        let client_clone = client.clone();
        let sub_cancel_clone = sub_cancel.clone();
        let progress_state_clone = progress_state.clone();
        let on_progress_clone = on_progress.clone();
        let final_path_clone = final_path.clone();
        let resolved_name_clone = resolved_name.clone();
        let fixed_dest: DestinationResolver = Arc::new(move |_, _, _, _| temp_path.clone());

        handles.push(tokio::spawn(async move {
            let progress_state_cb = progress_state_clone.clone();
            let res = run_http_download_with_options_and_resolver(
                client_clone,
                sub_item,
                false,
                false,
                BandwidthLimiter::new(0),
                sub_cancel_clone.clone(),
                fixed_dest,
                Arc::new(move |snap| {
                    let mut st = progress_state_cb.lock();
                    if let Some(entry) = st.streams.get_mut(idx) {
                        entry.downloaded = snap.downloaded_bytes;
                        if snap.total_bytes.is_some() {
                            entry.total = snap.total_bytes;
                        }
                        if !entry.finished {
                            entry.speed_bps = snap.speed_bps;
                        }
                    }
                    let now = Instant::now();
                    let total_dl: u64 = st.streams.iter().map(|s| s.downloaded).sum();
                    let should_emit = match st.last_emit {
                        None => total_dl > 0,
                        Some(prev) => now.duration_since(prev) >= Duration::from_millis(80),
                    };
                    if !should_emit {
                        return;
                    }
                    st.last_emit = Some(now);
                    let total_expected: Option<u64> =
                        if st.streams.iter().all(|s| s.total.is_some()) {
                            Some(st.streams.iter().filter_map(|s| s.total).sum())
                        } else {
                            None
                        };
                    let combined_speed: u64 = st
                        .streams
                        .iter()
                        .filter(|s| !s.finished)
                        .map(|s| s.speed_bps)
                        .sum();
                    let eta = total_expected.and_then(|tot| {
                        if tot > total_dl && combined_speed > 0 {
                            Some((tot - total_dl) / combined_speed)
                        } else {
                            None
                        }
                    });
                    drop(st);
                    on_progress_clone(
                        Some(DownloadStatus::Downloading),
                        Some(resolved_name_clone.clone()),
                        Some(final_path_clone.clone()),
                        total_dl,
                        total_expected,
                        combined_speed,
                        eta,
                    );
                }),
            )
            .await;

            match &res {
                Ok(done_item) if done_item.status == DownloadStatus::Completed => {
                    let mut st = progress_state_clone.lock();
                    if let Some(entry) = st.streams.get_mut(idx) {
                        entry.finished = true;
                        entry.speed_bps = 0;
                        entry.downloaded = done_item.downloaded_bytes;
                        if done_item.total_bytes.is_some() {
                            entry.total = done_item.total_bytes;
                        }
                    }
                }
                Err(_) => {
                    // Abort sibling stream immediately on failure
                    sub_cancel_clone.cancel();
                }
                _ => {}
            }
            res
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => results.push(r),
            Err(join_err) => results.push(Err(anyhow!("Falha interna na tarefa de stream: {join_err}"))),
        }
    }

    forward_done.store(true, Ordering::Relaxed);
    cancel_forwarder.abort();

    if cancel.paused.load(Ordering::SeqCst) {
        let mut total_dl = 0u64;
        let mut all_totals = true;
        let mut total_sz = 0u64;
        for (idx, res) in results.into_iter().enumerate() {
            if let Ok(sub) = res {
                total_dl += sub.downloaded_bytes;
                if let Some(t) = sub.total_bytes {
                    total_sz += t;
                } else {
                    all_totals = false;
                }
                if sub.status != DownloadStatus::Completed && !sub.segments.is_empty() {
                    let state_path = direct_media_state_path(&item.save_dir, item.id, idx);
                    let resume_state = DirectStreamResumeState {
                        total_bytes: sub.total_bytes,
                        downloaded_bytes: sub.downloaded_bytes,
                        segments: sub.segments,
                    };
                    if let Ok(json_str) = serde_json::to_string(&resume_state) {
                        let _ = tokio::fs::write(&state_path, json_str).await;
                    }
                }
            }
        }
        item.downloaded_bytes = total_dl;
        if all_totals && total_sz > 0 {
            item.total_bytes = Some(total_sz);
        }
        return Ok(DirectMediaOutcome::Paused);
    }

    if cancel.cancelled.load(Ordering::SeqCst) {
        cleanup_direct_media_temp_files(&item.save_dir, item.id);
        return Err(anyhow!("Download cancelado"));
    }

    let mut completed_streams = Vec::with_capacity(results.len());
    for res in results {
        match res {
            Ok(sub) if sub.status == DownloadStatus::Completed => completed_streams.push(sub),
            Ok(_) => {
                cleanup_direct_media_temp_files(&item.save_dir, item.id);
                return Ok(DirectMediaOutcome::Fallback);
            }
            Err(_) => {
                cleanup_direct_media_temp_files(&item.save_dir, item.id);
                return Ok(DirectMediaOutcome::Fallback);
            }
        }
    }

    let total_downloaded: u64 = completed_streams.iter().map(|s| s.downloaded_bytes).sum();

    if final_path.exists() {
        final_path = match resolve_destination.as_ref() {
            Some(resolver) => resolver(item.id, &item.save_dir, &desired_name, false),
            None => unique_destination_path(&item.save_dir, &desired_name),
        };
    }

    let output_path = if completed_streams.len() == 1 {
        let src = &completed_streams[0].file_path;
        tokio::fs::rename(src, &final_path).await?;
        final_path
    } else {
        let Some(ffmpeg) = ffmpeg_path else {
            cleanup_direct_media_temp_files(&item.save_dir, item.id);
            return Ok(DirectMediaOutcome::Fallback);
        };
        let final_stem_name = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&desired_name)
            .to_string();
        on_progress(
            Some(DownloadStatus::Merging),
            Some(final_stem_name),
            Some(final_path.clone()),
            total_downloaded,
            Some(total_downloaded),
            0,
            None,
        );

        let v_path = &completed_streams[0].file_path;
        let a_path = &completed_streams[1].file_path;
        let tmp_mp4 = direct_media_merged_temp_path(&item.save_dir, item.id, "mp4");

        let mut ff_mp4 = Command::new(ffmpeg);
        crate::extractor::configure_silent_command(&mut ff_mp4);
        ff_mp4.args([
            "-y",
            "-i",
            &v_path.to_string_lossy(),
            "-i",
            &a_path.to_string_lossy(),
            "-c",
            "copy",
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-movflags",
            "+faststart",
            &tmp_mp4.to_string_lossy(),
        ]);
        let mp4_res = run_cancellable_output(ff_mp4, Some(cancel)).await;

        let (merged_tmp, chosen_final) = match mp4_res {
            Ok(None) => {
                let _ = tokio::fs::remove_file(&tmp_mp4).await;
                cleanup_direct_media_temp_files(&item.save_dir, item.id);
                return Ok(DirectMediaOutcome::Completed);
            }
            Ok(Some(out)) if out.status.success() && tmp_mp4.is_file() => (tmp_mp4, final_path),
            _ => {
                let _ = tokio::fs::remove_file(&tmp_mp4).await;
                let tmp_mkv = direct_media_merged_temp_path(&item.save_dir, item.id, "mkv");
                let mut ff_mkv = Command::new(ffmpeg);
                crate::extractor::configure_silent_command(&mut ff_mkv);
                ff_mkv.args([
                    "-y",
                    "-i",
                    &v_path.to_string_lossy(),
                    "-i",
                    &a_path.to_string_lossy(),
                    "-c",
                    "copy",
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    &tmp_mkv.to_string_lossy(),
                ]);
                let mkv_res = run_cancellable_output(ff_mkv, Some(cancel)).await;
                match mkv_res {
                    Ok(None) => {
                        let _ = tokio::fs::remove_file(&tmp_mkv).await;
                        cleanup_direct_media_temp_files(&item.save_dir, item.id);
                        return Ok(DirectMediaOutcome::Completed);
                    }
                    Ok(Some(out)) if out.status.success() && tmp_mkv.is_file() => {
                        let mkv_desired = build_direct_media_filename(
                            plan.title.as_deref(),
                            plan.media_id.as_deref(),
                            "mkv",
                        );
                        let mkv_final = match resolve_destination.as_ref() {
                            Some(resolver) => {
                                resolver(item.id, &item.save_dir, &mkv_desired, false)
                            }
                            None => unique_destination_path(&item.save_dir, &mkv_desired),
                        };
                        (tmp_mkv, mkv_final)
                    }
                    _ => {
                        cleanup_direct_media_temp_files(&item.save_dir, item.id);
                        return Ok(DirectMediaOutcome::Fallback);
                    }
                }
            }
        };

        tokio::fs::rename(&merged_tmp, &chosen_final).await?;
        chosen_final
    };

    cleanup_direct_media_temp_files(&item.save_dir, item.id);
    cleanup_ytdlp_part_files_for_media(&item.save_dir, plan.media_id.as_deref(), None);

    let final_size = tokio::fs::metadata(&output_path).await?.len();
    item.file_path = output_path.clone();
    item.filename = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("video.mp4")
        .to_string();
    item.category = FileCategory::from_filename(&item.filename);
    item.total_bytes = Some(final_size);
    item.downloaded_bytes = final_size;
    item.speed_bps = 0;
    item.eta_seconds = Some(0);
    item.status = DownloadStatus::Completed;
    item.completed_at = Some(chrono::Utc::now());
    if let Some(ref mut mi) = item.media_info {
        mi.extractor_used = "direct-ytdlp".into();
    }
    Ok(DirectMediaOutcome::Completed)
}

async fn run_yt_dlp_download<F>(
    yt_dlp_path: &str,
    ffmpeg_path: Option<&str>,
    item: &mut DownloadItem,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &F,
) -> Result<()>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync,
{
    crate::package_grabber::validate_http_url(&item.url)?;
    let include_cookies = !is_youtube_url(&item.url);
    let res = run_yt_dlp_download_attempt(
        yt_dlp_path,
        ffmpeg_path,
        item,
        cancel,
        on_progress,
        include_cookies,
    )
    .await;
    if res.is_err() && !cancel.is_stopped() && include_cookies && has_cookie_header(&item.headers) {
        return run_yt_dlp_download_attempt(
            yt_dlp_path,
            ffmpeg_path,
            item,
            cancel,
            on_progress,
            false,
        )
        .await;
    }
    res
}

async fn run_yt_dlp_download_attempt<F>(
    yt_dlp_path: &str,
    ffmpeg_path: Option<&str>,
    item: &mut DownloadItem,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &F,
    include_cookies: bool,
) -> Result<()>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync,
{
    on_progress(
        Some(DownloadStatus::Probing),
        None,
        None,
        item.downloaded_bytes,
        item.total_bytes,
        0,
        None,
    );

    let output_template = item
        .save_dir
        .join("%(title).120B [%(id)s].%(ext)s")
        .to_string_lossy()
        .to_string();

    let mut cmd = Command::new(yt_dlp_path);
    crate::extractor::configure_silent_command(&mut cmd);
    cmd.env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("--newline")
        .arg("--no-quiet")
        .arg("--progress")
        .arg("--no-playlist")
        .arg("--no-warnings")
        .arg("--continue")
        .arg("--windows-filenames")
        .args(["--concurrent-fragments", YTDLP_CONCURRENT_FRAGMENTS])
        .args(["--retries", "6"])
        .args(["--fragment-retries", "6"])
        .args(["--file-access-retries", "5"])
        .args(["--buffer-size", YTDLP_BUFFER_SIZE])
        .arg("-o")
        .arg(&output_template)
        .arg("--print")
        .arg("after_move:VORTEX_FINAL_PATH:%(filepath)s");

    if let Some(rt) = detect_js_runtime() {
        cmd.args(["--js-runtimes", rt]);
    }

    if let Some(ffmpeg) = ffmpeg_path {
        if let Some(dir) = Path::new(ffmpeg).parent() {
            cmd.arg("--ffmpeg-location").arg(dir);
        }
    }

    if let Some(ref media) = item.media_info {
        if media.audio_only {
            cmd.args(["-x", "--audio-format", "mp3", "--audio-quality", "0"]);
        } else if let Some(ref fmt) = media.format_id {
            if fmt.contains('+') {
                cmd.arg("-f").arg(fmt);
            } else {
                cmd.arg("-f").arg(format!("{fmt}+bestaudio/best"));
            }
            cmd.args(["--merge-output-format", "mp4"]);
        } else {
            cmd.args(["-f", "bestvideo+bestaudio/best", "--merge-output-format", "mp4"]);
        }
        if media.embed_subtitles {
            cmd.args(["--write-subs", "--embed-subs", "--sub-langs", "all,-live_chat"]);
        }
    } else {
        cmd.args(["-f", "bestvideo+bestaudio/best", "--merge-output-format", "mp4"]);
    }

    append_yt_dlp_headers(&mut cmd, &item.headers, include_cookies);

    cmd.arg("--").arg(&item.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

    let mut child = ManagedChild::spawn(cmd).context("Falha ao iniciar yt-dlp")?;
    let stdout = child.take_stdout().ok_or_else(|| anyhow!("Sem stdout"))?;
    let stderr = child.take_stderr().ok_or_else(|| anyhow!("Sem stderr"))?;

    let stderr_buf = Arc::new(parking_lot::Mutex::new(String::new()));
    let stderr_clone = stderr_buf.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::with_capacity(512);
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    let line = line.trim_end_matches(['\r', '\n']);
                    let mut g = stderr_clone.lock();
                    if g.len() < 4096 {
                        g.push_str(line);
                        g.push('\n');
                    }
                }
            }
        }
    });

    let mut stdout_reader = BufReader::new(stdout);
    let mut line_buf = Vec::with_capacity(1024);
    let mut final_path: Option<PathBuf> = None;
    let mut fallback_path: Option<PathBuf> = None;
    let mut completed_streams_bytes: u64 = 0;
    let mut current_stream_total: Option<u64> = None;
    let mut speed_tracker = YtdlpSpeedTracker::new();
    let mut active_downloading = false;
    let mut merging = false;
    let mut last_ytdlp_progress_line_at: Option<Instant> = None;
    let mut last_part_poll: Option<(Instant, u64)> = None;
    let mut stall_tick = tokio::time::interval(Duration::from_millis(500));
    stall_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if cancel.is_stopped() {
            child.kill_tree().await;
            break;
        }
        line_buf.clear();
        let read_res = tokio::select! {
            res = stdout_reader.read_until(b'\n', &mut line_buf) => res?,
            _ = stall_tick.tick() => {
                if active_downloading && !merging {
                    let using_external_downloader = last_ytdlp_progress_line_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(1200));
                    let mut polled_growth = false;
                    if using_external_downloader {
                        if let Some(dest) = fallback_path.as_ref() {
                            let part_path = PathBuf::from(format!("{}.part", dest.display()));
                            let part_len = tokio::fs::metadata(&part_path)
                                .await
                                .map(|m| m.len())
                                .or_else(|_| {
                                    std::fs::metadata(dest).map(|m| m.len())
                                })
                                .unwrap_or(0);
                            let total_dl = completed_streams_bytes.saturating_add(part_len);
                            if total_dl > item.downloaded_bytes {
                                let now = Instant::now();
                                let raw_bps = match last_part_poll {
                                    Some((prev_t, prev_bytes)) if total_dl > prev_bytes => {
                                        let dt = now.saturating_duration_since(prev_t).as_secs_f64();
                                        if dt >= 0.1 {
                                            ((total_dl - prev_bytes) as f64 / dt).round() as u64
                                        } else {
                                            0
                                        }
                                    }
                                    _ => 0,
                                };
                                last_part_poll = Some((now, total_dl));
                                item.downloaded_bytes = total_dl;
                                let smoothed_speed =
                                    speed_tracker.record_sample_at(now, total_dl, raw_bps);
                                item.speed_bps = smoothed_speed;
                                item.eta_seconds = item.total_bytes.and_then(|tot| {
                                    if smoothed_speed > 0 && tot > item.downloaded_bytes {
                                        Some((tot - item.downloaded_bytes) / smoothed_speed)
                                    } else {
                                        None
                                    }
                                });
                                on_progress(
                                    Some(DownloadStatus::Downloading),
                                    None,
                                    None,
                                    item.downloaded_bytes,
                                    item.total_bytes,
                                    smoothed_speed,
                                    item.eta_seconds,
                                );
                                polled_growth = true;
                            }
                        }
                    }
                    if !polled_growth {
                        if let Some(decayed_bps) = speed_tracker.tick_at(Instant::now()) {
                            item.speed_bps = decayed_bps;
                            let eta = item.total_bytes.and_then(|tot| {
                                if decayed_bps > 0 && tot > item.downloaded_bytes {
                                    Some((tot - item.downloaded_bytes) / decayed_bps)
                                } else {
                                    None
                                }
                            });
                            item.eta_seconds = eta;
                            on_progress(
                                Some(DownloadStatus::Downloading),
                                None,
                                None,
                                item.downloaded_bytes,
                                item.total_bytes,
                                decayed_bps,
                                eta,
                            );
                        }
                    }
                }
                continue;
            }
            _ = cancel.notify.notified() => {
                child.kill_tree().await;
                break;
            }
        };
        if read_res == 0 {
            if cancel.is_stopped() {
                child.kill_tree().await;
            }
            break;
        }
        let line = String::from_utf8_lossy(&line_buf)
            .trim_end_matches(['\r', '\n'])
            .to_string();

        if let Some(p) = line.strip_prefix("VORTEX_FINAL_PATH:") {
            let pb = PathBuf::from(p.trim());
            final_path = Some(pb.clone());
            if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
                item.filename = name.to_string();
            }
            item.file_path = pb;
            item.category = FileCategory::from_filename(&item.filename);
            continue;
        }

        if let Some(dest) = line.strip_prefix("[download] Destination:") {
            if let Some(prev_tot) = current_stream_total.take() {
                completed_streams_bytes = completed_streams_bytes.saturating_add(prev_tot);
            }
            active_downloading = true;
            merging = false;
            let pb = PathBuf::from(dest.trim());
            if !is_ytdlp_intermediate_stream(&pb) || fallback_path.is_none() {
                fallback_path = Some(pb.clone());
                item.file_path = pb.clone();
            }
            if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
                item.filename = name.to_string();
                let current_speed = speed_tracker.current_bps();
                on_progress(
                    Some(DownloadStatus::Downloading),
                    Some(item.filename.clone()),
                    Some(pb),
                    item.downloaded_bytes,
                    item.total_bytes,
                    current_speed,
                    item.eta_seconds,
                );
            }
            continue;
        }

        if let Some(pb) = parse_ytdlp_already_downloaded(&line) {
            active_downloading = true;
            merging = false;
            if !is_ytdlp_intermediate_stream(&pb) || fallback_path.is_none() {
                fallback_path = Some(pb.clone());
            }
            if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
                item.filename = name.to_string();
                item.category = FileCategory::from_filename(&item.filename);
                let current_speed = speed_tracker.current_bps();
                on_progress(
                    Some(DownloadStatus::Downloading),
                    Some(item.filename.clone()),
                    Some(pb),
                    item.downloaded_bytes,
                    item.total_bytes,
                    current_speed,
                    item.eta_seconds,
                );
            }
            continue;
        }

        if let Some(pb) = parse_ytdlp_merger_path(&line).or_else(|| parse_ytdlp_extract_audio_path(&line)) {
            merging = true;
            fallback_path = Some(pb.clone());
            if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
                item.filename = name.to_string();
                item.category = FileCategory::from_filename(&item.filename);
            }
            item.file_path = pb.clone();
            on_progress(
                Some(DownloadStatus::Merging),
                Some(item.filename.clone()),
                Some(pb),
                item.downloaded_bytes,
                item.total_bytes,
                0,
                None,
            );
            continue;
        }

        if line.contains("[Merger]") || line.contains("[ExtractAudio]") {
            merging = true;
            on_progress(
                Some(DownloadStatus::Merging),
                None,
                None,
                item.downloaded_bytes,
                item.total_bytes,
                0,
                None,
            );
            continue;
        }

        if let Some((pct, total_est, raw_speed_bps, eta)) = parse_ytdlp_progress(&line) {
            active_downloading = true;
            merging = false;
            last_ytdlp_progress_line_at = Some(Instant::now());
            if total_est.is_some() {
                current_stream_total = total_est;
            }
            if let Some(stream_tot) = current_stream_total {
                let stream_dl = ((pct / 100.0).clamp(0.0, 1.0) * stream_tot as f64) as u64;
                let total = completed_streams_bytes.saturating_add(stream_tot);
                let downloaded = completed_streams_bytes
                    .saturating_add(stream_dl)
                    .max(item.downloaded_bytes);
                item.total_bytes = Some(total);
                item.downloaded_bytes = downloaded;
            }
            let smoothed_speed =
                speed_tracker.record_sample_at(Instant::now(), item.downloaded_bytes, raw_speed_bps);
            let smoothed_eta = match (item.total_bytes, smoothed_speed) {
                (Some(tot), spd) if spd > 0 && tot > item.downloaded_bytes => {
                    Some((tot - item.downloaded_bytes) / spd)
                }
                _ => eta,
            };
            item.speed_bps = smoothed_speed;
            item.eta_seconds = smoothed_eta;
            on_progress(
                Some(DownloadStatus::Downloading),
                None,
                None,
                item.downloaded_bytes,
                item.total_bytes,
                smoothed_speed,
                smoothed_eta,
            );
        }
    }

    if cancel.is_stopped() {
        child.kill_tree().await;
        if cancel.cancelled.load(Ordering::SeqCst)
            && cancel.delete_on_cancel.load(Ordering::SeqCst)
        {
            let media_id = final_path
                .as_deref()
                .and_then(extract_bracket_id)
                .or_else(|| fallback_path.as_deref().and_then(extract_bracket_id))
                .or_else(|| extract_url_media_id(&item.url));
            let stem_hint = fallback_path
                .as_deref()
                .and_then(|p| p.file_stem())
                .or_else(|| item.file_path.file_stem())
                .and_then(|s| s.to_str())
                .map(str::to_string);
            cleanup_ytdlp_part_files_for_media(
                &item.save_dir,
                media_id.as_deref(),
                stem_hint.as_deref(),
            );
        }
        return Ok(());
    }

    let status = child.wait().await?;
    if !status.success() {
        let err_txt = stderr_buf.lock().clone();
        return Err(anyhow!("yt-dlp falhou ({status}): {}", err_txt.trim()));
    }

    if let Some(pb) = resolve_ytdlp_final_path(
        final_path.as_deref(),
        fallback_path.as_deref(),
        Some(item.file_path.as_path()),
        &item.save_dir,
        &item.url,
    ) {
        if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
            item.filename = name.to_string();
        }
        item.category = FileCategory::from_filename(&item.filename);
        item.file_path = pb.clone();
        if let Ok(meta) = tokio::fs::metadata(&pb).await {
            item.total_bytes = Some(meta.len());
            item.downloaded_bytes = meta.len();
        }
    }
    item.status = DownloadStatus::Completed;
    item.speed_bps = 0;
    item.eta_seconds = Some(0);
    item.completed_at = Some(chrono::Utc::now());
    Ok(())
}

fn parse_ytdlp_already_downloaded(line: &str) -> Option<PathBuf> {
    let rest = line.strip_prefix("[download] ")?;
    let path = rest.strip_suffix(" has already been downloaded")?;
    let trimmed = path.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn parse_ytdlp_merger_path(line: &str) -> Option<PathBuf> {
    let rest = line.strip_prefix("[Merger] Merging formats into ")?;
    let trimmed = rest.trim().trim_matches('"');
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn parse_ytdlp_extract_audio_path(line: &str) -> Option<PathBuf> {
    let rest = line.strip_prefix("[ExtractAudio] Destination:")?;
    let trimmed = rest.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn is_ytdlp_intermediate_stream(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some((_, tail)) = stem.rsplit_once(".f") else {
        return false;
    };
    !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn extract_bracket_id(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let open = name.rfind('[')?;
    let close = name[open + 1..].find(']')?;
    let id = &name[open + 1..open + 1 + close];
    (!id.is_empty()).then(|| id.to_string())
}

pub(crate) fn extract_url_media_id(url: &str) -> Option<String> {
    if let Ok(parsed) = reqwest::Url::parse(url) {
        for (k, v) in parsed.query_pairs() {
            if k == "v" && !v.is_empty() {
                return Some(v.into_owned());
            }
        }
        if let Some(host) = parsed.host_str() {
            if host.contains("youtu.be") {
                if let Some(seg) = parsed.path_segments().and_then(|mut s| s.next()) {
                    if !seg.is_empty() {
                        return Some(seg.to_string());
                    }
                }
            }
            if host.contains("youtube.com") {
                let segs: Vec<&str> = parsed.path_segments()?.collect();
                if segs.len() >= 2 && matches!(segs[0], "shorts" | "embed" | "live") && !segs[1].is_empty() {
                    return Some(segs[1].to_string());
                }
            }
        }
    }
    None
}

fn resolve_ytdlp_final_path(
    final_path: Option<&Path>,
    fallback_path: Option<&Path>,
    current_path: Option<&Path>,
    save_dir: &Path,
    url: &str,
) -> Option<PathBuf> {
    for candidate in [final_path, fallback_path, current_path].into_iter().flatten() {
        if !candidate.as_os_str().is_empty() && candidate.is_file() {
            return Some(candidate.to_path_buf());
        }
    }

    let id_token = final_path
        .and_then(extract_bracket_id)
        .or_else(|| fallback_path.and_then(extract_bracket_id))
        .or_else(|| current_path.and_then(extract_bracket_id))
        .or_else(|| extract_url_media_id(url))?;
    let needle = format!("[{id_token}]");

    let entries = std::fs::read_dir(save_dir).ok()?;
    let mut best: Option<(bool, std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".part") || lower.ends_with(".ytdl") || lower.ends_with(".tmp") {
            continue;
        }
        if !name.contains(&needle) {
            continue;
        }
        let is_final = !is_ytdlp_intermediate_stream(&path);
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let replace = match &best {
            None => true,
            Some((best_final, best_mod, _)) => (is_final, modified) > (*best_final, *best_mod),
        };
        if replace {
            best = Some((is_final, modified, path));
        }
    }
    best.map(|(_, _, p)| p)
}

fn parse_ytdlp_progress(line: &str) -> Option<(f64, Option<u64>, u64, Option<u64>)> {
    if !line.starts_with("[download]") || !line.contains('%') {
        return None;
    }
    let pct_idx = line.find('%')?;
    let before_pct = &line[..pct_idx];
    let pct_str = before_pct.split_whitespace().last()?;
    let pct: f64 = pct_str.parse().ok()?;

    let mut total_bytes = None;
    if let Some(of_idx) = line.find(" of ") {
        let after_of = line[of_idx + 4..].trim_start().trim_start_matches('~').trim_start();
        let size_token = after_of.split_whitespace().next().unwrap_or("");
        total_bytes = parse_human_bytes(size_token);
    }

    let mut speed_bps = 0u64;
    if let Some(at_idx) = line.find(" at ") {
        let after_at = line[at_idx + 4..].trim_start();
        let spd_token = after_at.split_whitespace().next().unwrap_or("");
        if let Some(b) = parse_human_bytes(spd_token.trim_end_matches("/s")) {
            speed_bps = b;
        }
    }

    let mut eta = None;
    if let Some(eta_idx) = line.find("ETA ") {
        let token = line[eta_idx + 4..].split_whitespace().next().unwrap_or("");
        eta = parse_eta_hms(token);
    }

    Some((pct, total_bytes, speed_bps, eta))
}

fn parse_human_bytes(token: &str) -> Option<u64> {
    let clean = token.trim();
    if clean.is_empty() || clean == "Unknown" || clean == "N/A" {
        return None;
    }
    let split_pos = clean
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(clean.len());
    let num: f64 = clean[..split_pos].parse().ok()?;
    let unit = clean[split_pos..].trim().to_lowercase();
    let mult = match unit.as_str() {
        "b" | "" => 1.0,
        "kib" | "kb" => 1024.0,
        "mib" | "mb" => 1024.0 * 1024.0,
        "gib" | "gb" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    Some((num * mult) as u64)
}

fn parse_eta_hms(token: &str) -> Option<u64> {
    let parts: Vec<&str> = token.split(':').collect();
    match parts.len() {
        2 => {
            let m: u64 = parts[0].parse().ok()?;
            let s: u64 = parts[1].parse().ok()?;
            Some(m * 60 + s)
        }
        3 => {
            let h: u64 = parts[0].parse().ok()?;
            let m: u64 = parts[1].parse().ok()?;
            let s: u64 = parts[2].parse().ok()?;
            Some(h * 3600 + m * 60 + s)
        }
        _ => None,
    }
}

/// Native Rust HLS (.m3u8) parser + multi-connection segment downloader.
/// Works independently of yt-dlp for raw sniffed .m3u8 streams from any site!
async fn run_native_hls_download<F>(
    client: Client,
    mut item: DownloadItem,
    ffmpeg_path: Option<String>,
    cancel: Arc<DownloadCancelHandle>,
    resolve_destination: Option<DestinationResolver>,
    on_progress: F,
) -> Result<DownloadItem>
where
    F: Fn(Option<DownloadStatus>, Option<String>, Option<PathBuf>, u64, Option<u64>, u64, Option<u64>)
        + Send
        + Sync,
{
    on_progress(
        Some(DownloadStatus::Probing),
        None,
        None,
        0,
        None,
        0,
        None,
    );

    let playlist_text = apply_custom_headers(client.get(&item.url), &item.headers)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let base_url = url::Url::parse(&item.url)?;
    let media_playlist_url = select_best_hls_variant(&base_url, &playlist_text);

    let (final_playlist_url, media_text) = if let Some(variant_url) = media_playlist_url {
        let txt = apply_custom_headers(client.get(variant_url.as_str()), &item.headers)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        (variant_url, txt)
    } else {
        (base_url, playlist_text)
    };

    let segment_urls = parse_hls_segments(&final_playlist_url, &media_text);
    if segment_urls.is_empty() {
        return Err(anyhow!("Nenhum segmento de mídia encontrado no manifest HLS"));
    }

    let base_name = sanitize_filename(
        item.media_info
            .as_ref()
            .and_then(|m| m.title.as_deref())
            .unwrap_or("stream_video"),
    );
    let desired_mp4_name = format!("{base_name}.mp4");
    let mp4_path = match resolve_destination.as_ref() {
        Some(resolver) => resolver(item.id, &item.save_dir, &desired_mp4_name, false),
        None => unique_destination_path(&item.save_dir, &desired_mp4_name),
    };
    let final_mp4_name = mp4_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or(desired_mp4_name);
    let ts_candidate_name = mp4_path
        .with_extension("ts")
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{base_name}.ts"));
    let ts_path = unique_destination_path(&item.save_dir, &ts_candidate_name);

    on_progress(
        Some(DownloadStatus::Downloading),
        Some(final_mp4_name),
        Some(mp4_path.clone()),
        0,
        None,
        0,
        None,
    );

    let total_segs = segment_urls.len();
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    let completed_segs = Arc::new(AtomicU64::new(0));
    let done_flag = Arc::new(AtomicBool::new(false));

    struct HlsWriteQueue {
        next_write_idx: usize,
        ready: BTreeMap<usize, Vec<u8>>,
        writer: BufWriter<std::fs::File>,
    }

    let ts_file = std::fs::File::create(&ts_path)
        .with_context(|| format!("Falha ao criar arquivo HLS {}", ts_path.display()))?;
    let write_queue = Arc::new(parking_lot::Mutex::new(HlsWriteQueue {
        next_write_idx: 0,
        ready: BTreeMap::new(),
        writer: BufWriter::with_capacity(512 * 1024, ts_file),
    }));

    let next_idx = Arc::new(AtomicU64::new(0));
    let err_slot: Arc<parking_lot::Mutex<Option<String>>> = Arc::new(parking_lot::Mutex::new(None));

    let concurrency = item.connections.clamp(8, 16).min(total_segs.max(1));
    let mut workers = Vec::with_capacity(concurrency);
    for _ in 0..concurrency {
        let client = client.clone();
        let headers = item.headers.clone();
        let seg_urls = segment_urls.clone();
        let write_queue = write_queue.clone();
        let next_idx = next_idx.clone();
        let downloaded_bytes = downloaded_bytes.clone();
        let completed_segs = completed_segs.clone();
        let cancel = cancel.clone();
        let err_slot = err_slot.clone();

        workers.push(tokio::spawn(async move {
            loop {
                if cancel.is_stopped() || err_slot.lock().is_some() {
                    break;
                }
                // Backpressure: cap out-of-order buffered segments in RAM to at most 32
                while !cancel.is_stopped() && err_slot.lock().is_none() {
                    let buffered = write_queue.lock().ready.len();
                    if buffered < 32 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
                if cancel.is_stopped() || err_slot.lock().is_some() {
                    break;
                }

                let idx = next_idx.fetch_add(1, Ordering::Relaxed) as usize;
                if idx >= seg_urls.len() {
                    break;
                }
                let seg_url = &seg_urls[idx];
                let mut fetched: Option<Vec<u8>> = None;
                for attempt in 1..=5usize {
                    if cancel.is_stopped() || err_slot.lock().is_some() {
                        break;
                    }
                    let fetch_fut = async {
                        let resp = apply_custom_headers(client.get(seg_url.as_str()), &headers)
                            .send()
                            .await?;
                        if !resp.status().is_success() {
                            return Err(anyhow!("HTTP {}", resp.status()));
                        }
                        let bytes = resp.bytes().await?;
                        Ok::<Vec<u8>, anyhow::Error>(bytes.to_vec())
                    };
                    match tokio::time::timeout(std::time::Duration::from_secs(25), fetch_fut).await
                    {
                        Ok(Ok(bytes)) => {
                            fetched = Some(bytes);
                            break;
                        }
                        Ok(Err(_)) | Err(_) => {
                            if attempt < 5 {
                                let backoff = std::time::Duration::from_millis(200 * attempt as u64);
                                tokio::select! {
                                    _ = tokio::time::sleep(backoff) => {}
                                    _ = cancel.notify.notified() => break,
                                }
                            }
                        }
                    }
                }
                let Some(bytes) = fetched else {
                    if !cancel.is_stopped() {
                        *err_slot.lock() = Some(format!("Falha ao baixar segmento HLS #{idx}"));
                    }
                    break;
                };

                let len = bytes.len() as u64;
                downloaded_bytes.fetch_add(len, Ordering::Relaxed);
                completed_segs.fetch_add(1, Ordering::Relaxed);

                let write_res = run_blocking_io(|| -> std::io::Result<()> {
                    let mut q = write_queue.lock();
                    q.ready.insert(idx, bytes);
                    loop {
                        let next = q.next_write_idx;
                        let Some(buf) = q.ready.remove(&next) else {
                            break;
                        };
                        q.writer.write_all(&buf)?;
                        q.next_write_idx = next + 1;
                    }
                    Ok(())
                });
                if let Err(e) = write_res {
                    *err_slot.lock() = Some(format!("Erro de gravação HLS: {e}"));
                    break;
                }
            }
        }));
    }

    let start_t = std::time::Instant::now();
    let mut last_tick = std::time::Instant::now();
    let mut prev_bytes = 0u64;
    let mut ema_speed: f64 = 0.0;
    let mut first_tick = true;
    while completed_segs.load(Ordering::Relaxed) < total_segs as u64
        && !cancel.is_stopped()
        && err_slot.lock().is_none()
    {
        let wait_ms = if first_tick { 50 } else { 150 };
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {}
            _ = cancel.notify.notified() => break,
        }
        let cur = downloaded_bytes.load(Ordering::Relaxed);
        if first_tick && cur == 0 {
            continue;
        }
        let elapsed = if first_tick {
            start_t.elapsed().as_secs_f64().max(0.02)
        } else {
            last_tick.elapsed().as_secs_f64().max(0.03)
        };
        first_tick = false;
        last_tick = std::time::Instant::now();
        let delta = cur.saturating_sub(prev_bytes);
        prev_bytes = cur;
        let inst_speed = delta as f64 / elapsed;
        ema_speed = if ema_speed <= 0.0 {
            inst_speed
        } else {
            ema_speed * 0.65 + inst_speed * 0.35
        };
        let segs_done = completed_segs.load(Ordering::Relaxed).max(1);
        let est_total = (cur as f64 * (total_segs as f64 / segs_done as f64)) as u64;
        on_progress(
            Some(DownloadStatus::Downloading),
            None,
            None,
            cur,
            Some(est_total.max(cur)),
            ema_speed.max(0.0) as u64,
            None,
        );
    }

    for w in workers {
        let _ = w.await;
    }
    done_flag.store(true, Ordering::Relaxed);

    if cancel.cancelled.load(Ordering::SeqCst) {
        drop(write_queue);
        let _ = tokio::fs::remove_file(&ts_path).await;
        return Err(anyhow!("Download cancelado pelo usuário"));
    }
    if cancel.paused.load(Ordering::SeqCst) {
        item.status = DownloadStatus::Paused;
        return Ok(item);
    }
    let err_opt = err_slot.lock().take();
    if let Some(err) = err_opt {
        drop(write_queue);
        let _ = tokio::fs::remove_file(&ts_path).await;
        return Err(anyhow!(err));
    }

    let total_written = downloaded_bytes.load(Ordering::Relaxed);
    if total_written > 0 {
        let total_elapsed = start_t.elapsed().as_secs_f64().max(0.001);
        let speed = if ema_speed > 0.0 {
            ema_speed as u64
        } else {
            (total_written as f64 / total_elapsed) as u64
        };
        on_progress(
            Some(DownloadStatus::Downloading),
            None,
            None,
            total_written,
            Some(total_written),
            speed,
            Some(0),
        );
    }

    run_blocking_io(|| -> std::io::Result<()> {
        let mut q = write_queue.lock();
        loop {
            let next = q.next_write_idx;
            let Some(buf) = q.ready.remove(&next) else {
                break;
            };
            q.writer.write_all(&buf)?;
            q.next_write_idx = next + 1;
        }
        q.writer.flush()
    })?;
    drop(write_queue);

    on_progress(
        Some(DownloadStatus::Merging),
        None,
        None,
        total_written,
        Some(total_written),
        0,
        None,
    );

    let final_output = if let Some(ffmpeg) = ffmpeg_path {
        let mp4_path = if mp4_path.exists() {
            let desired = mp4_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("stream_video.mp4");
            match resolve_destination.as_ref() {
                Some(resolver) => resolver(item.id, &item.save_dir, desired, false),
                None => unique_destination_path(&item.save_dir, desired),
            }
        } else {
            mp4_path
        };
        let mut ff_cmd = Command::new(&ffmpeg);
        crate::extractor::configure_silent_command(&mut ff_cmd);
        ff_cmd.args([
            "-y",
            "-i",
            &ts_path.to_string_lossy(),
            "-c",
            "copy",
            "-bsf:a",
            "aac_adtstoasc",
            &mp4_path.to_string_lossy(),
        ]);
        let out = run_cancellable_output(ff_cmd, Some(&cancel)).await;
        if cancel.is_stopped() {
            if cancel.cancelled.load(Ordering::SeqCst) {
                let _ = tokio::fs::remove_file(&mp4_path).await;
                let _ = tokio::fs::remove_file(&ts_path).await;
                return Err(anyhow!("Download cancelado pelo usuário"));
            }
            item.status = DownloadStatus::Paused;
            return Ok(item);
        }
        if let Ok(Some(o)) = out {
            if o.status.success() {
                let _ = tokio::fs::remove_file(&ts_path).await;
                mp4_path
            } else {
                ts_path
            }
        } else {
            ts_path
        }
    } else {
        ts_path
    };

    let size = tokio::fs::metadata(&final_output).await?.len();
    item.file_path = final_output.clone();
    item.filename = final_output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("video.mp4")
        .to_string();
    item.category = FileCategory::Video;
    item.total_bytes = Some(size);
    item.downloaded_bytes = size;
    item.speed_bps = 0;
    item.eta_seconds = Some(0);
    item.status = DownloadStatus::Completed;
    item.completed_at = Some(chrono::Utc::now());
    Ok(item)
}

fn select_best_hls_variant(base: &url::Url, playlist: &str) -> Option<url::Url> {
    let mut best_bw = 0u64;
    let mut best_url = None;
    let lines: Vec<&str> = playlist.lines().map(str::trim).collect();
    for i in 0..lines.len() {
        if lines[i].starts_with("#EXT-X-STREAM-INF:") {
            let bw = lines[i]
                .split(',')
                .find_map(|p| p.trim().strip_prefix("BANDWIDTH="))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(1);
            if let Some(next_line) = lines.get(i + 1) {
                if !next_line.is_empty() && !next_line.starts_with('#') && bw >= best_bw {
                    if let Ok(u) = base.join(next_line) {
                        best_bw = bw;
                        best_url = Some(u);
                    }
                }
            }
        }
    }
    best_url
}

fn parse_hls_segments(base: &url::Url, playlist: &str) -> Vec<url::Url> {
    let mut segs = Vec::new();
    for line in playlist.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Ok(u) = base.join(trimmed) {
            segs.push(u);
        }
    }
    segs
}

pub fn resolve_ffprobe_path(ffmpeg_path: Option<&str>) -> Option<String> {
    if let Some(ff) = ffmpeg_path {
        let p = Path::new(ff);
        if let Some(parent) = p.parent() {
            for name in ["ffprobe.exe", "ffprobe"] {
                let candidate = parent.join(name);
                if candidate.exists() {
                    return Some(candidate.to_string_lossy().to_string());
                }
            }
        }
    }
    find_binary_everywhere(&["ffprobe.exe", "ffprobe"])
}

fn parse_ffprobe_rate(rate: &str) -> Option<f64> {
    let trimmed = rate.trim();
    if trimmed.is_empty() || trimmed == "0/0" {
        return None;
    }
    if let Some((num, den)) = trimmed.split_once('/') {
        let n: f64 = num.trim().parse().ok()?;
        let d: f64 = den.trim().parse().ok()?;
        if d > 0.0 && n > 0.0 {
            return Some(n / d);
        }
        return None;
    }
    let val: f64 = trimmed.parse().ok()?;
    if val > 0.0 { Some(val) } else { None }
}

pub async fn probe_video_file(path: &Path, ffmpeg_path: Option<&str>) -> Result<VideoProbeInfo> {
    if !path.exists() {
        return Err(anyhow!("Arquivo não encontrado: {}", path.display()));
    }
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("Não foi possível ler metadados de {}", path.display()))?;
    let file_size_bytes = meta.len();
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("video.mp4")
        .to_string();

    if let Some(ffprobe) = resolve_ffprobe_path(ffmpeg_path) {
        let mut cmd = Command::new(&ffprobe);
        crate::extractor::configure_silent_command(&mut cmd);
        let out = cmd
            .args([
                "-v",
                "quiet",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                &path.to_string_lossy(),
            ])
            .output()
            .await
            .context("Falha ao executar ffprobe")?;

        if out.status.success() {
            if let Ok(json) = serde_json::from_slice::<Value>(&out.stdout) {
                let streams = json["streams"].as_array();
                let video_stream = streams.and_then(|arr| {
                    arr.iter()
                        .find(|s| s["codec_type"].as_str() == Some("video"))
                });
                let audio_stream = streams.and_then(|arr| {
                    arr.iter()
                        .find(|s| s["codec_type"].as_str() == Some("audio"))
                });

                let duration_secs = json["format"]["duration"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| {
                        video_stream
                            .and_then(|s| s["duration"].as_str())
                            .and_then(|s| s.parse::<f64>().ok())
                    })
                    .unwrap_or(0.0);

                let width = video_stream
                    .and_then(|s| s["width"].as_u64())
                    .unwrap_or(0) as u32;
                let height = video_stream
                    .and_then(|s| s["height"].as_u64())
                    .unwrap_or(0) as u32;
                let fps = video_stream
                    .and_then(|s| {
                        s["avg_frame_rate"]
                            .as_str()
                            .and_then(parse_ffprobe_rate)
                            .or_else(|| s["r_frame_rate"].as_str().and_then(parse_ffprobe_rate))
                    })
                    .unwrap_or(30.0)
                    .clamp(1.0, 240.0);

                let video_codec = video_stream
                    .and_then(|s| s["codec_name"].as_str())
                    .unwrap_or("desconhecido")
                    .to_string();

                let total_bitrate_bps = json["format"]["bit_rate"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&b| b > 0)
                    .unwrap_or_else(|| {
                        if duration_secs > 0.2 {
                            ((file_size_bytes as f64 * 8.0) / duration_secs) as u64
                        } else {
                            0
                        }
                    });

                let has_audio = audio_stream.is_some();
                let audio_codec = audio_stream
                    .and_then(|s| s["codec_name"].as_str())
                    .map(|s| s.to_string());
                let audio_bitrate_bps = audio_stream
                    .and_then(|s| s["bit_rate"].as_str())
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&b| b > 0);

                return Ok(VideoProbeInfo {
                    path: path.to_path_buf(),
                    filename,
                    file_size_bytes,
                    duration_secs,
                    width,
                    height,
                    fps,
                    video_codec,
                    total_bitrate_bps,
                    has_audio,
                    audio_codec,
                    audio_bitrate_bps,
                });
            }
        }
    }

    // Fallback: inspect via `ffmpeg -i` stderr when ffprobe is unavailable
    let ffmpeg = ffmpeg_path
        .map(|s| s.to_string())
        .or_else(|| find_binary_everywhere(&["ffmpeg.exe", "ffmpeg"]))
        .ok_or_else(|| anyhow!("FFmpeg / ffprobe não encontrado. Instale na barra superior da aba Mídia."))?;

    let mut cmd = Command::new(&ffmpeg);
    crate::extractor::configure_silent_command(&mut cmd);
    let out = cmd.args(["-i", &path.to_string_lossy()]).output().await?;
    let stderr = String::from_utf8_lossy(&out.stderr);

    let duration_secs = regex::Regex::new(r"Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)")
        .ok()
        .and_then(|re| re.captures(&stderr))
        .map(|c| {
            let h: f64 = c[1].parse().unwrap_or(0.0);
            let m: f64 = c[2].parse().unwrap_or(0.0);
            let s: f64 = c[3].parse().unwrap_or(0.0);
            h * 3600.0 + m * 60.0 + s
        })
        .unwrap_or(0.0);

    let (width, height) = regex::Regex::new(r"Video:.*?,\s*(\d{2,5})x(\d{2,5})")
        .ok()
        .and_then(|re| re.captures(&stderr))
        .map(|c| (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0)))
        .unwrap_or((0, 0));

    let total_bitrate_bps = if duration_secs > 0.2 {
        ((file_size_bytes as f64 * 8.0) / duration_secs) as u64
    } else {
        0
    };

    Ok(VideoProbeInfo {
        path: path.to_path_buf(),
        filename,
        file_size_bytes,
        duration_secs,
        width,
        height,
        fps: 30.0,
        video_codec: "video".to_string(),
        total_bitrate_bps,
        has_audio: stderr.contains("Audio:"),
        audio_codec: None,
        audio_bitrate_bps: None,
    })
}

fn round_even(v: u32) -> u32 {
    let clamped = v.max(2);
    if clamped % 2 == 0 {
        clamped
    } else {
        clamped - 1
    }
}

fn scale_keeping_aspect_by_short_side(src_w: u32, src_h: u32, target_short: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (0, 0);
    }
    let src_short = src_w.min(src_h);
    if target_short >= src_short {
        return (round_even(src_w), round_even(src_h));
    }
    if src_w >= src_h {
        let out_h = round_even(target_short);
        let out_w = round_even(((src_w as f64) * (out_h as f64) / (src_h as f64)).round() as u32);
        (out_w, out_h)
    } else {
        let out_w = round_even(target_short);
        let out_h = round_even(((src_h as f64) * (out_w as f64) / (src_w as f64)).round() as u32);
        (out_w, out_h)
    }
}

pub fn plan_video_compression(
    probe: &VideoProbeInfo,
    target_ratio: f32,
    codec: VideoCompressionCodec,
    auto_downscale: bool,
) -> VideoCompressionPlan {
    let ratio = target_ratio.clamp(0.10, 0.95);
    let min_bytes = probe.file_size_bytes.min(64 * 1024);
    let target_bytes = ((probe.file_size_bytes as f64) * (ratio as f64))
        .round()
        .max(min_bytes as f64) as u64;

    let t = ((0.95 - ratio) / (0.95 - 0.10)).clamp(0.0, 1.0);
    let crf_fallback = match codec {
        VideoCompressionCodec::Hevc => (18.0 + t * 14.0).round() as u8,
        VideoCompressionCodec::H264 => (17.0 + t * 15.0).round() as u8,
    };

    let two_pass = probe.duration_secs > 0.25 && probe.file_size_bytes > 0;
    const CONTAINER_EFFICIENCY: f64 = 0.982;

    let (video_bitrate_bps, audio_bitrate_bps, copy_audio, estimated_bytes) = if two_pass {
        let usable_total_bps =
            ((target_bytes as f64 * 8.0) / probe.duration_secs) * CONTAINER_EFFICIENCY;

        let (audio_bps, copy_audio) = if !probe.has_audio {
            (0u64, false)
        } else {
            // Prioritize audio clarity: preserve >=128 kbps whenever the budget allows it,
            // and stream-copy existing AAC audio directly whenever it fits comfortably so
            // there is zero generational quality loss.
            let tier_bps: u64 = if usable_total_bps >= 1_400_000.0 {
                192_000
            } else if usable_total_bps >= 700_000.0 {
                160_000
            } else if usable_total_bps >= 300_000.0 {
                128_000
            } else if usable_total_bps >= 180_000.0 {
                96_000
            } else {
                64_000
            };
            let max_audio_share = (usable_total_bps * 0.40) as u64;
            let floor_audio = if usable_total_bps >= 200_000.0 {
                64_000
            } else {
                48_000
            };
            let chosen_audio = if let Some(src_abps) = probe.audio_bitrate_bps {
                tier_bps
                    .min(src_abps.max(floor_audio))
                    .min(max_audio_share.max(floor_audio))
            } else {
                tier_bps.min(max_audio_share.max(floor_audio))
            };

            if let Some(src_abps) = probe.audio_bitrate_bps {
                let is_aac = probe
                    .audio_codec
                    .as_deref()
                    .map(|c| c.eq_ignore_ascii_case("aac"))
                    .unwrap_or(false);
                if is_aac
                    && src_abps <= 192_000
                    && src_abps <= max_audio_share.max(128_000)
                    && usable_total_bps >= (src_abps as f64) + 140_000.0
                {
                    (src_abps, true)
                } else {
                    (chosen_audio, false)
                }
            } else {
                (chosen_audio, false)
            }
        };

        let video_bps = (usable_total_bps.round() as u64)
            .saturating_sub(audio_bps)
            .max(40_000);
        let est_bytes = (((video_bps + audio_bps) as f64 / 8.0) * probe.duration_secs
            / CONTAINER_EFFICIENCY)
            .round() as u64;
        (video_bps, audio_bps, copy_audio, est_bytes)
    } else {
        let fallback_audio = if probe.has_audio { 160_000 } else { 0 };
        (1_500_000, fallback_audio, false, target_bytes)
    };

    let src_w = round_even(probe.width);
    let src_h = round_even(probe.height);
    let fps = probe.fps.clamp(12.0, 120.0);
    let min_bpp = match codec {
        VideoCompressionCodec::Hevc => 0.042,
        VideoCompressionCodec::H264 => 0.068,
    };

    let mut out_w = src_w;
    let mut out_h = src_h;
    if auto_downscale && two_pass && probe.width > 0 && probe.height > 0 {
        let native_bpp = (video_bitrate_bps as f64) / ((src_w as f64) * (src_h as f64) * fps);
        if native_bpp < min_bpp {
            let src_short = src_w.min(src_h);
            let mut chosen = (src_w, src_h);
            let candidates = [2160u32, 1440, 1080, 900, 720, 540, 480, 360];
            let mut matched = false;
            for cand_short in candidates {
                if cand_short >= src_short {
                    continue;
                }
                let (cw, ch) = scale_keeping_aspect_by_short_side(src_w, src_h, cand_short);
                if cw == 0 || ch == 0 {
                    continue;
                }
                let bpp = (video_bitrate_bps as f64) / ((cw as f64) * (ch as f64) * fps);
                chosen = (cw, ch);
                if bpp >= min_bpp {
                    matched = true;
                    break;
                }
            }
            if !matched && src_short > 360 {
                chosen = scale_keeping_aspect_by_short_side(src_w, src_h, 360);
            }
            out_w = chosen.0;
            out_h = chosen.1;
        }
    }

    let downscaled = probe.width > 0 && probe.height > 0 && (out_w != src_w || out_h != src_h);
    let reduction_percent = if probe.file_size_bytes > 0 && estimated_bytes < probe.file_size_bytes {
        (((probe.file_size_bytes - estimated_bytes) as f64 / probe.file_size_bytes as f64) * 100.0)
            .round()
            .clamp(0.0, 99.0) as u8
    } else {
        0
    };

    let quality_note = if !two_pass {
        format!(
            "CRF {} {} (duração não informada; qualidade perceptual adaptativa)",
            crf_fallback,
            codec.short_label()
        )
    } else if downscaled {
        format!(
            "2-Pass {} · Resolução ajustada para {}x{} para evitar pixelização neste tamanho",
            codec.short_label(),
            out_w,
            out_h
        )
    } else if ratio >= 0.70 {
        format!(
            "2-Pass {} · Resolução nativa com bitrate otimizado por cena (fidelidade máxima)",
            codec.short_label()
        )
    } else {
        format!(
            "2-Pass {} · Alocação inteligente de bits por cena para máxima nitidez neste tamanho",
            codec.short_label()
        )
    };

    VideoCompressionPlan {
        target_bytes,
        estimated_bytes,
        reduction_percent,
        video_bitrate_bps,
        audio_bitrate_bps,
        copy_audio,
        out_width: out_w,
        out_height: out_h,
        downscaled,
        codec,
        two_pass,
        crf_fallback,
        quality_note,
    }
}

pub fn unique_compressed_output_path(input: &Path) -> PathBuf {
    let parent = input.parent().unwrap_or_else(|| Path::new("."));
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("video");
    let first = parent.join(format!("{stem}_comprimido.mp4"));
    if !first.exists() {
        return first;
    }
    for i in 2..=999 {
        let cand = parent.join(format!("{stem}_comprimido_{i}.mp4"));
        if !cand.exists() {
            return cand;
        }
    }
    parent.join(format!("{stem}_comprimido_{}.mp4", uuid::Uuid::new_v4()))
}

fn parse_ffmpeg_progress_kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

fn parse_ffmpeg_speed_x(val: &str) -> Option<f32> {
    val.trim().trim_end_matches('x').parse::<f32>().ok()
}

#[allow(clippy::too_many_arguments)]
pub async fn compress_video_file<F>(
    ffmpeg_path: &str,
    job_id: uuid::Uuid,
    input_path: &Path,
    output_path: &Path,
    probe: &VideoProbeInfo,
    plan: &VideoCompressionPlan,
    replace_original: bool,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<(PathBuf, u64)>
where
    F: Fn(CompressionJobStatus, f32, Option<f32>, Option<u64>) + Send + Sync + Clone + 'static,
{
    if !input_path.exists() {
        return Err(anyhow!(
            "Arquivo de origem não encontrado: {}",
            input_path.display()
        ));
    }

    if let Some(parent) = output_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let work_dir = std::env::temp_dir().join(format!("vortex_compress_{job_id}"));
    let _ = tokio::fs::remove_dir_all(&work_dir).await;
    tokio::fs::create_dir_all(&work_dir).await?;

    let tmp_output = output_path.with_extension("vortex_tmp.mp4");
    let _ = tokio::fs::remove_file(&tmp_output).await;

    let run_result = run_ffmpeg_compression_passes(
        ffmpeg_path,
        &work_dir,
        input_path,
        &tmp_output,
        probe,
        plan,
        &cancel,
        &on_progress,
    )
    .await;

    let _ = tokio::fs::remove_dir_all(&work_dir).await;

    if let Err(err) = run_result {
        let _ = tokio::fs::remove_file(&tmp_output).await;
        return Err(err);
    }

    let final_target = if replace_original {
        let backup = input_path.with_extension("vortex_orig.bak");
        let _ = tokio::fs::remove_file(&backup).await;
        if input_path != tmp_output {
            tokio::fs::rename(input_path, &backup).await?;
            match tokio::fs::rename(&tmp_output, output_path).await {
                Ok(()) => {
                    let _ = tokio::fs::remove_file(&backup).await;
                }
                Err(e) => {
                    let _ = tokio::fs::rename(&backup, input_path).await;
                    return Err(e.into());
                }
            }
        }
        output_path.to_path_buf()
    } else {
        if output_path.exists() {
            let _ = tokio::fs::remove_file(output_path).await;
        }
        tokio::fs::rename(&tmp_output, output_path).await?;
        output_path.to_path_buf()
    };

    let final_size = tokio::fs::metadata(&final_target).await?.len();
    on_progress(CompressionJobStatus::Completed, 1.0, None, Some(0));
    Ok((final_target, final_size))
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_compression_passes<F>(
    ffmpeg_path: &str,
    work_dir: &Path,
    input_path: &Path,
    tmp_output: &Path,
    probe: &VideoProbeInfo,
    plan: &VideoCompressionPlan,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> Result<()>
where
    F: Fn(CompressionJobStatus, f32, Option<f32>, Option<u64>) + Send + Sync + Clone + 'static,
{
    let video_k = (plan.video_bitrate_bps / 1000).max(40);
    let maxrate_k = ((video_k as f64) * 1.45).round() as u64;
    let bufsize_k = ((video_k as f64) * 2.5).round() as u64;
    let vf_arg = if plan.downscaled && plan.out_width > 0 && plan.out_height > 0 {
        Some(format!("scale={}:{}:flags=lanczos", plan.out_width, plan.out_height))
    } else {
        None
    };

    if plan.two_pass {
        on_progress(CompressionJobStatus::Pass1Analyzing, 0.01, None, None);
        let mut p1_args: Vec<String> = vec![
            "-y".into(),
            "-i".into(),
            input_path.to_string_lossy().to_string(),
        ];
        if let Some(ref vf) = vf_arg {
            p1_args.push("-vf".into());
            p1_args.push(vf.clone());
        }
        match plan.codec {
            VideoCompressionCodec::Hevc => {
                p1_args.extend([
                    "-c:v".into(),
                    "libx265".into(),
                    "-preset".into(),
                    "medium".into(),
                    "-b:v".into(),
                    format!("{video_k}k"),
                    "-maxrate".into(),
                    format!("{maxrate_k}k"),
                    "-bufsize".into(),
                    format!("{bufsize_k}k"),
                    "-x265-params".into(),
                    "pass=1:stats=x265_2pass.log:aq-mode=3:psy-rd=2.0:no-info=1".into(),
                ]);
            }
            VideoCompressionCodec::H264 => {
                p1_args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "slow".into(),
                    "-b:v".into(),
                    format!("{video_k}k"),
                    "-maxrate".into(),
                    format!("{maxrate_k}k"),
                    "-bufsize".into(),
                    format!("{bufsize_k}k"),
                    "-aq-mode".into(),
                    "3".into(),
                    "-pass".into(),
                    "1".into(),
                    "-passlogfile".into(),
                    "x264_2pass".into(),
                ]);
            }
        }
        let null_sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
        p1_args.extend([
            "-an".into(),
            "-f".into(),
            "null".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
            null_sink.into(),
        ]);

        run_ffmpeg_single_invocation(
            ffmpeg_path,
            work_dir,
            &p1_args,
            probe.duration_secs,
            0.0,
            0.35,
            CompressionJobStatus::Pass1Analyzing,
            cancel,
            on_progress,
        )
        .await?;

        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Compressão cancelada pelo usuário."));
        }

        on_progress(CompressionJobStatus::Pass2Encoding, 0.35, None, None);
        let mut p2_args: Vec<String> = vec![
            "-y".into(),
            "-i".into(),
            input_path.to_string_lossy().to_string(),
        ];
        if let Some(ref vf) = vf_arg {
            p2_args.push("-vf".into());
            p2_args.push(vf.clone());
        }
        match plan.codec {
            VideoCompressionCodec::Hevc => {
                p2_args.extend([
                    "-c:v".into(),
                    "libx265".into(),
                    "-preset".into(),
                    "medium".into(),
                    "-b:v".into(),
                    format!("{video_k}k"),
                    "-maxrate".into(),
                    format!("{maxrate_k}k"),
                    "-bufsize".into(),
                    format!("{bufsize_k}k"),
                    "-x265-params".into(),
                    "pass=2:stats=x265_2pass.log:aq-mode=3:psy-rd=2.0:no-info=1".into(),
                    "-tag:v".into(),
                    "hvc1".into(),
                ]);
            }
            VideoCompressionCodec::H264 => {
                p2_args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "slow".into(),
                    "-b:v".into(),
                    format!("{video_k}k"),
                    "-maxrate".into(),
                    format!("{maxrate_k}k"),
                    "-bufsize".into(),
                    format!("{bufsize_k}k"),
                    "-aq-mode".into(),
                    "3".into(),
                    "-pass".into(),
                    "2".into(),
                    "-passlogfile".into(),
                    "x264_2pass".into(),
                ]);
            }
        }
        append_audio_and_mux_args(&mut p2_args, probe, plan, tmp_output);

        run_ffmpeg_single_invocation(
            ffmpeg_path,
            work_dir,
            &p2_args,
            probe.duration_secs,
            0.35,
            1.0,
            CompressionJobStatus::Pass2Encoding,
            cancel,
            on_progress,
        )
        .await
    } else {
        on_progress(CompressionJobStatus::Encoding, 0.02, None, None);
        let mut args: Vec<String> = vec![
            "-y".into(),
            "-i".into(),
            input_path.to_string_lossy().to_string(),
        ];
        if let Some(ref vf) = vf_arg {
            args.push("-vf".into());
            args.push(vf.clone());
        }
        match plan.codec {
            VideoCompressionCodec::Hevc => {
                args.extend([
                    "-c:v".into(),
                    "libx265".into(),
                    "-preset".into(),
                    "medium".into(),
                    "-crf".into(),
                    plan.crf_fallback.to_string(),
                    "-x265-params".into(),
                    "aq-mode=3:psy-rd=2.0:no-info=1".into(),
                    "-tag:v".into(),
                    "hvc1".into(),
                ]);
            }
            VideoCompressionCodec::H264 => {
                args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "slow".into(),
                    "-crf".into(),
                    plan.crf_fallback.to_string(),
                    "-aq-mode".into(),
                    "3".into(),
                ]);
            }
        }
        append_audio_and_mux_args(&mut args, probe, plan, tmp_output);

        run_ffmpeg_single_invocation(
            ffmpeg_path,
            work_dir,
            &args,
            probe.duration_secs,
            0.0,
            1.0,
            CompressionJobStatus::Encoding,
            cancel,
            on_progress,
        )
        .await
    }
}

fn append_audio_and_mux_args(
    args: &mut Vec<String>,
    probe: &VideoProbeInfo,
    plan: &VideoCompressionPlan,
    tmp_output: &Path,
) {
    args.extend(["-pix_fmt".into(), "yuv420p".into()]);
    if !probe.has_audio {
        args.push("-an".into());
    } else if plan.copy_audio {
        args.extend(["-c:a".into(), "copy".into()]);
    } else {
        let ak = (plan.audio_bitrate_bps / 1000).clamp(32, 320);
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-ac".into(),
            "2".into(),
            "-b:a".into(),
            format!("{ak}k"),
        ]);
    }
    args.extend([
        "-map_metadata".into(),
        "0".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-nostats".into(),
        tmp_output.to_string_lossy().to_string(),
    ]);
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_single_invocation<F>(
    ffmpeg_path: &str,
    work_dir: &Path,
    args: &[String],
    duration_secs: f64,
    frac_start: f32,
    frac_end: f32,
    status: CompressionJobStatus,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> Result<()>
where
    F: Fn(CompressionJobStatus, f32, Option<f32>, Option<u64>) + Send + Sync,
{
    let mut cmd = Command::new(ffmpeg_path);
    crate::extractor::configure_silent_command(&mut cmd);
    cmd.current_dir(work_dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

    let mut child = ManagedChild::spawn(cmd).context("Falha ao iniciar FFmpeg")?;
    let stdout = child.take_stdout().ok_or_else(|| anyhow!("Sem stdout do FFmpeg"))?;
    let stderr = child.take_stderr().ok_or_else(|| anyhow!("Sem stderr do FFmpeg"))?;

    let stderr_tail = Arc::new(parking_lot::Mutex::new(String::new()));
    let stderr_clone = stderr_tail.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            let mut g = stderr_clone.lock();
            if g.len() > 6144 {
                let keep_from = g.len().saturating_sub(3072);
                let tail = g[keep_from..].to_string();
                *g = tail;
            }
            g.push_str(&line);
            g.push('\n');
        }
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut cur_speed: Option<f32> = None;
    let mut cur_out_secs: f64 = 0.0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            child.kill_tree().await;
            return Err(anyhow!("Compressão cancelada pelo usuário."));
        }

        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                if cancel.load(Ordering::Relaxed) {
                    child.kill_tree().await;
                    return Err(anyhow!("Compressão cancelada pelo usuário."));
                }
            }
            res = lines.next_line() => {
                match res {
                    Ok(Some(line)) => {
                        if let Some((k, v)) = parse_ffmpeg_progress_kv(&line) {
                            match k {
                                "out_time_us" | "out_time_ms" => {
                                    if let Ok(us) = v.parse::<f64>() {
                                        if us >= 0.0 {
                                            cur_out_secs = us / 1_000_000.0;
                                        }
                                    }
                                }
                                "speed" => {
                                    cur_speed = parse_ffmpeg_speed_x(v);
                                }
                                "progress" => {
                                    let local_frac = if duration_secs > 0.1 {
                                        (cur_out_secs / duration_secs).clamp(0.0, 1.0) as f32
                                    } else {
                                        0.5
                                    };
                                    let total_frac = frac_start + local_frac * (frac_end - frac_start);
                                    let eta_secs = match cur_speed {
                                        Some(spd) if spd > 0.05 && duration_secs > 0.1 => {
                                            let rem_media = (duration_secs - cur_out_secs).max(0.0);
                                            let rem_pass = rem_media / (spd as f64);
                                            let scale_remaining = if frac_end < 0.99 {
                                                rem_pass + (duration_secs / (spd as f64))
                                            } else {
                                                rem_pass
                                            };
                                            Some(scale_remaining.ceil() as u64)
                                        }
                                        _ => None,
                                    };
                                    on_progress(status.clone(), total_frac, cur_speed, eta_secs);
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => return Err(anyhow!("Erro ao ler progresso do FFmpeg: {e}")),
                }
            }
        }
    }

    let exit = child.wait().await?;
    if cancel.load(Ordering::Relaxed) {
        return Err(anyhow!("Compressão cancelada pelo usuário."));
    }
    if !exit.success() {
        let err_txt = stderr_tail.lock().clone();
        let last_lines: Vec<&str> = err_txt
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(4)
            .collect();
        let summary = last_lines.into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(anyhow!("FFmpeg falhou: {summary}"));
    }

    on_progress(status, frac_end, cur_speed, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ytdlp_progress_line() {
        let line = "[download]  42.5% of ~  120.00MiB at    5.50MiB/s ETA 00:12";
        let (pct, total, speed, eta) = parse_ytdlp_progress(line).expect("should parse");
        assert!((pct - 42.5).abs() < 0.01);
        assert!(total.is_some());
        assert!(speed > 5_000_000);
        assert_eq!(eta, Some(12));

        let unknown_spd = "[download]  88.5% of   11.04MiB at  Unknown B/s ETA Unknown";
        let (pct2, tot2, spd2, eta2) = parse_ytdlp_progress(unknown_spd).expect("should parse unknown speed");
        assert!((pct2 - 88.5).abs() < 0.01);
        assert!(tot2.unwrap() > 11_000_000);
        assert_eq!(spd2, 0);
        assert_eq!(eta2, None);

        let finished = "[download] 100% of   11.04MiB in 00:00:00 at 26.09MiB/s";
        let (pct3, tot3, spd3, eta3) = parse_ytdlp_progress(finished).expect("should parse finished");
        assert!((pct3 - 100.0).abs() < 0.01);
        assert!(tot3.unwrap() > 11_000_000);
        assert!(spd3 > 25_000_000);
        assert_eq!(eta3, None);
    }

    #[test]
    fn resolves_hls_master_and_segments() {
        let base = url::Url::parse("https://cdn.example.com/hls/master.m3u8").unwrap();
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=4500000\nhigh/index.m3u8\n";
        let best = select_best_hls_variant(&base, master).unwrap();
        assert_eq!(best.as_str(), "https://cdn.example.com/hls/high/index.m3u8");

        let media = "#EXTM3U\n#EXTINF:4.0,\nseg001.ts\n#EXTINF:4.0,\nseg002.ts\n";
        let segs = parse_hls_segments(&best, media);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].as_str(), "https://cdn.example.com/hls/high/seg001.ts");
    }

    #[test]
    fn detects_youtube_urls_and_cookie_headers() {
        assert!(is_youtube_url("https://www.youtube.com/watch?v=jcPpVsCwvJo&list=RDjcPpVsCwvJo"));
        assert!(is_youtube_url("https://youtu.be/jcPpVsCwvJo"));
        assert!(is_youtube_url("https://music.youtube.com/watch?v=abc"));
        assert!(!is_youtube_url("https://vimeo.com/123456"));
        assert!(!is_youtube_url("https://notyoutube.com/watch?v=123"));

        let mut hdrs = HashMap::new();
        hdrs.insert("Referer".to_string(), "https://www.youtube.com/".to_string());
        assert!(!has_cookie_header(&hdrs));
        hdrs.insert("Cookie".to_string(), "SID=abc".to_string());
        assert!(has_cookie_header(&hdrs));
    }

    #[test]
    fn detects_video_platform_and_stream_urls() {
        assert_eq!(
            detect_media_url("https://youtu.be/R7LeRXiYh68?si=6jkrk1582m_PXrRr"),
            Some(MediaUrlMatch {
                is_hls: false,
                is_dash: false
            })
        );
        assert_eq!(
            detect_media_url("https://x.com/user/status/1234567890"),
            Some(MediaUrlMatch {
                is_hls: false,
                is_dash: false
            })
        );
        assert_eq!(
            detect_media_url("https://www.tiktok.com/@creator/video/987654321"),
            Some(MediaUrlMatch {
                is_hls: false,
                is_dash: false
            })
        );
        assert_eq!(
            detect_media_url("https://cdn.example.com/live/master.m3u8?token=1"),
            Some(MediaUrlMatch {
                is_hls: true,
                is_dash: false
            })
        );
        assert_eq!(
            detect_media_url("https://cdn.example.com/file.mp4"),
            None
        );
        assert_eq!(
            detect_media_url("https://github.com/org/repo/archive/main.zip"),
            None
        );
    }

    #[test]
    fn compression_plan_preserves_native_resolution_at_high_ratio() {
        let probe = VideoProbeInfo {
            path: PathBuf::from("clip.mp4"),
            filename: "clip.mp4".into(),
            file_size_bytes: 100 * 1024 * 1024, // 100 MiB
            duration_secs: 60.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            video_codec: "h264".into(),
            total_bitrate_bps: 13_981_013,
            has_audio: true,
            audio_codec: Some("aac".into()),
            audio_bitrate_bps: Some(128_000),
        };

        let plan = plan_video_compression(&probe, 0.75, VideoCompressionCodec::Hevc, true);
        assert!(plan.two_pass);
        assert!(!plan.downscaled);
        assert_eq!(plan.out_width, 1920);
        assert_eq!(plan.out_height, 1080);
        assert!(plan.estimated_bytes <= 78 * 1024 * 1024);
        assert!(plan.estimated_bytes >= 72 * 1024 * 1024);
        assert!(plan.copy_audio);
        assert!(plan.reduction_percent >= 20 && plan.reduction_percent <= 30);
    }

    #[test]
    fn compression_plan_downscales_portrait_and_landscape_gracefully() {
        let portrait = VideoProbeInfo {
            path: PathBuf::from("reel.mp4"),
            filename: "reel.mp4".into(),
            file_size_bytes: 120 * 1024 * 1024,
            duration_secs: 300.0, // 5 min -> ~3.35 Mbps source
            width: 1080,
            height: 1920,
            fps: 60.0,
            video_codec: "h264".into(),
            total_bitrate_bps: 3_355_000,
            has_audio: true,
            audio_codec: Some("aac".into()),
            audio_bitrate_bps: Some(192_000),
        };

        // 15% of 120 MiB over 300s at 60fps: ~500 kbps -> too low for 1080x1920@60fps, should downscale keeping 9:16
        let aggressive = plan_video_compression(&portrait, 0.15, VideoCompressionCodec::H264, true);
        assert!(aggressive.downscaled);
        assert!(aggressive.out_width < 1080);
        assert!(aggressive.out_height < 1920);
        assert!(aggressive.out_height > aggressive.out_width);
        assert_eq!(aggressive.out_width % 2, 0);
        assert_eq!(aggressive.out_height % 2, 0);

        // When auto_downscale is disabled, keeps 1080x1920
        let keep_res = plan_video_compression(&portrait, 0.15, VideoCompressionCodec::H264, false);
        assert!(!keep_res.downscaled);
        assert_eq!(keep_res.out_width, 1080);
        assert_eq!(keep_res.out_height, 1920);
    }

    #[test]
    fn unique_compressed_output_path_handles_collisions() {
        let dir = std::env::temp_dir().join(format!("vortex_test_out_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("demo.mkv");
        std::fs::write(&src, b"x").unwrap();

        let p1 = unique_compressed_output_path(&src);
        assert_eq!(p1, dir.join("demo_comprimido.mp4"));
        std::fs::write(&p1, b"y").unwrap();

        let p2 = unique_compressed_output_path(&src);
        assert_eq!(p2, dir.join("demo_comprimido_2.mp4"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_ffmpeg_progress_and_speed() {
        assert_eq!(
            parse_ffmpeg_progress_kv("out_time_us=12500000"),
            Some(("out_time_us", "12500000"))
        );
        assert_eq!(parse_ffmpeg_speed_x(" 2.45x "), Some(2.45));
        assert_eq!(parse_ffmpeg_speed_x("N/A"), None);
    }

    #[test]
    fn parses_ytdlp_output_paths_and_resolves_unicode_disk_file() {
        assert_eq!(
            parse_ytdlp_already_downloaded(
                "[download] D:\\Videos\\Demo [PNcRsZYsNJc].mp4 has already been downloaded"
            ),
            Some(PathBuf::from("D:\\Videos\\Demo [PNcRsZYsNJc].mp4"))
        );
        assert_eq!(
            parse_ytdlp_merger_path(
                "[Merger] Merging formats into \"D:\\Videos\\Demo [PNcRsZYsNJc].mp4\""
            ),
            Some(PathBuf::from("D:\\Videos\\Demo [PNcRsZYsNJc].mp4"))
        );
        assert_eq!(
            parse_ytdlp_extract_audio_path(
                "[ExtractAudio] Destination: D:\\Videos\\Demo [PNcRsZYsNJc].mp3"
            ),
            Some(PathBuf::from("D:\\Videos\\Demo [PNcRsZYsNJc].mp3"))
        );

        let dir = std::env::temp_dir().join(format!("vortex_yt_resolve_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let intermediate = dir.join("Madeline Goldstein\u{ff1a} My Own Design [PNcRsZYsNJc].f401.mp4");
        let actual = dir.join("Madeline Goldstein\u{ff1a} My Own Design [PNcRsZYsNJc].mp4");
        std::fs::write(&intermediate, b"partial").unwrap();
        std::fs::write(&actual, b"merged-video").unwrap();

        // Simulate cp1252-mangled stdout path missing U+FF1A
        let mangled = dir.join("Madeline Goldstein My Own Design [PNcRsZYsNJc].mp4");
        let resolved = resolve_ytdlp_final_path(
            Some(&mangled),
            None,
            None,
            &dir,
            "https://www.youtube.com/watch?v=PNcRsZYsNJc",
        );
        assert_eq!(resolved.as_deref(), Some(actual.as_path()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compression_plan_prioritizes_audio_quality_and_copies_aac_when_fitting() {
        let music_video = VideoProbeInfo {
            path: PathBuf::from("music.mp4"),
            filename: "music.mp4".into(),
            file_size_bytes: 36 * 1024 * 1024,
            duration_secs: 270.0,
            width: 1280,
            height: 720,
            fps: 24.0,
            video_codec: "h264".into(),
            total_bitrate_bps: 1_100_000,
            has_audio: true,
            audio_codec: Some("aac".into()),
            audio_bitrate_bps: Some(128_000),
        };

        // At 40% (-60%) on a 36 MB music video, original 128 kbps AAC should be stream-copied untouched
        let copy_plan = plan_video_compression(&music_video, 0.40, VideoCompressionCodec::Hevc, true);
        assert!(copy_plan.copy_audio);
        assert_eq!(copy_plan.audio_bitrate_bps, 128_000);

        // Even when source audio is Opus (must transcode to AAC), audio stays >= 128 kbps
        let mut opus_video = music_video;
        opus_video.audio_codec = Some("opus".into());
        opus_video.audio_bitrate_bps = Some(160_000);
        let transcode_plan =
            plan_video_compression(&opus_video, 0.40, VideoCompressionCodec::Hevc, true);
        assert!(!transcode_plan.copy_audio);
        assert!(transcode_plan.audio_bitrate_bps >= 128_000);
    }

    #[test]
    fn find_binary_with_dirs_checks_bundled_exe_bin_and_prefers_user_bin() {
        let root = std::env::temp_dir().join(format!("vortex_bin_lookup_{}", uuid::Uuid::new_v4()));
        let user_bin = root.join("user_bin");
        let exe_dir = root.join("app");
        let exe_bin = exe_dir.join("bin");
        std::fs::create_dir_all(&user_bin).unwrap();
        std::fs::create_dir_all(&exe_bin).unwrap();

        let bundled_ff = exe_bin.join("ffmpeg.exe");
        std::fs::write(&bundled_ff, b"bundled").unwrap();
        assert_eq!(
            find_binary_with_dirs(&["ffmpeg.exe"], &user_bin, Some(&exe_dir)).as_deref(),
            Some(bundled_ff.to_string_lossy().as_ref())
        );

        let user_ff = user_bin.join("ffmpeg.exe");
        std::fs::write(&user_ff, b"updated").unwrap();
        assert_eq!(
            find_binary_with_dirs(&["ffmpeg.exe"], &user_bin, Some(&exe_dir)).as_deref(),
            Some(user_ff.to_string_lossy().as_ref())
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ytdlp_speed_tracker_smooths_spikes_and_ignores_chunk_boundary_unknown_zeros() {
        let t0 = Instant::now();
        let mut tracker = YtdlpSpeedTracker::new();

        // Warm-up at ~20 MiB/s
        let s1 = tracker.record_sample_at(t0, 5 * 1024 * 1024, 20 * 1024 * 1024);
        assert_eq!(s1, 20 * 1024 * 1024);

        // Steady progress at ~22 MiB/s over 500ms
        let s2 = tracker.record_sample_at(
            t0 + Duration::from_millis(500),
            16 * 1024 * 1024,
            22 * 1024 * 1024,
        );
        assert!(s2 > 18 * 1024 * 1024 && s2 < 24 * 1024 * 1024);

        // Chunk boundary: yt-dlp reports "Unknown B/s" (0) during 200ms Range reconnect
        let s_boundary =
            tracker.record_sample_at(t0 + Duration::from_millis(700), 16 * 1024 * 1024, 0);
        assert_eq!(
            s_boundary, s2,
            "chunk boundary Unknown B/s must not drop reported speed to zero"
        );
        assert_eq!(
            tracker.tick_at(t0 + Duration::from_millis(1200)),
            None,
            "short sub-1.5s boundary pause must not decay speed"
        );

        // Chunk-start burst spike (120 MiB/s reported right after reconnect) must be clamped & smoothed
        let s_spike = tracker.record_sample_at(
            t0 + Duration::from_millis(900),
            20 * 1024 * 1024,
            120 * 1024 * 1024,
        );
        assert!(
            s_spike < 35 * 1024 * 1024,
            "chunk-start burst spike was not smoothed enough: {s_spike}"
        );

        // Real stall >= 1.5s decays gently instead of staying stuck forever
        let decayed = tracker
            .tick_at(t0 + Duration::from_millis(2600))
            .expect("real >=1.5s stall should decay speed");
        assert!(decayed < s_spike);
    }

    #[test]
    fn ytdlp_tuning_uses_sweet_spot_buffer_and_concurrency() {
        assert_eq!(YTDLP_BUFFER_SIZE, "512K");
        assert_eq!(YTDLP_CONCURRENT_FRAGMENTS, "12");
    }

    #[test]
    fn parse_ytdlp_direct_plan_extracts_dual_https_streams_and_headers() {
        let json = r#"{
            "id": "8aOPE3iGsM8",
            "title": "Sample: 4K/HDR Video Title?",
            "requested_formats": [
                {
                    "format_id": "401",
                    "ext": "mp4",
                    "protocol": "https",
                    "filesize": 820109818,
                    "url": "https://rr4---sn-test.googlevideo.com/videoplayback?itag=401",
                    "http_headers": {
                        "User-Agent": "Mozilla/5.0",
                        "Sec-Fetch-Mode": "navigate"
                    }
                },
                {
                    "format_id": "251-20",
                    "ext": "webm",
                    "protocol": "https",
                    "filesize": 14297264,
                    "url": "https://rr4---sn-test.googlevideo.com/videoplayback?itag=251",
                    "http_headers": {
                        "User-Agent": "Mozilla/5.0"
                    }
                }
            ]
        }"#;

        let mut custom = HashMap::new();
        custom.insert("Cookie".to_string(), "secret=1".to_string());
        custom.insert("X-Custom".to_string(), "abc".to_string());
        let plan = parse_ytdlp_direct_plan(json, &custom, false).expect("valid dual https plan");
        assert_eq!(plan.title.as_deref(), Some("Sample: 4K/HDR Video Title?"));
        assert_eq!(plan.media_id.as_deref(), Some("8aOPE3iGsM8"));
        assert_eq!(plan.streams.len(), 2);
        assert_eq!(plan.streams[0].ext, "mp4");
        assert_eq!(plan.streams[0].filesize, Some(820109818));
        assert_eq!(plan.streams[1].ext, "webm");
        assert_eq!(plan.streams[1].filesize, Some(14297264));
        assert!(
            !plan.streams[0]
                .headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("cookie")),
            "cookies must be stripped when include_cookies=false"
        );
        assert_eq!(
            plan.streams[0].headers.get("X-Custom").map(String::as_str),
            Some("abc")
        );
    }

    #[test]
    fn parse_ytdlp_direct_plan_rejects_hls_or_non_http_streams() {
        let hls_json = r#"{
            "id": "abc",
            "title": "HLS Stream",
            "url": "https://example.com/playlist.m3u8",
            "protocol": "m3u8_native",
            "ext": "mp4"
        }"#;
        assert!(parse_ytdlp_direct_plan(hls_json, &HashMap::new(), false).is_none());
    }

    #[test]
    fn build_direct_media_filename_sanitizes_and_truncates_utf8() {
        let long_title = "É".repeat(80); // 160 bytes in UTF-8
        let name = build_direct_media_filename(Some(&long_title), Some("8aOPE3iGsM8"), "mp4");
        assert!(name.ends_with(" [8aOPE3iGsM8].mp4"));
        assert!(name.len() < 145);
        assert!(!name.contains('/'));
        assert!(!name.contains(':'));
    }

    #[test]
    fn cleanup_ytdlp_part_files_removes_matching_part_and_ytdl_only() {
        let dir = std::env::temp_dir().join(format!("vortex_yt_part_clean_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let target_mp4 = dir.join("Video [8aOPE3iGsM8].mp4");
        let stale_part = dir.join("Video [8aOPE3iGsM8].f401.mp4.part");
        let stale_ytdl = dir.join("Video [8aOPE3iGsM8].f401.mp4.ytdl");
        let other_part = dir.join("Other [XYZ999].f401.mp4.part");

        std::fs::write(&target_mp4, b"ok").unwrap();
        std::fs::write(&stale_part, b"part").unwrap();
        std::fs::write(&stale_ytdl, b"ytdl").unwrap();
        std::fs::write(&other_part, b"other").unwrap();

        cleanup_ytdlp_part_files_for_media(&dir, Some("8aOPE3iGsM8"), None);

        assert!(target_mp4.is_file(), "completed mp4 must stay intact");
        assert!(!stale_part.exists(), "stale .f401.mp4.part must be removed");
        assert!(!stale_ytdl.exists(), "stale .ytdl must be removed");
        assert!(other_part.is_file(), "unrelated video .part must not be touched");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn managed_child_kill_tree_terminates_descendants_and_unlocks_part_file() {
        let dir = std::env::temp_dir().join(format!("vortex_job_tree_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("Tealzlol (live) [319697469813].mp4.part");

        let ps_script = "$fs = [System.IO.File]::Open($env:VORTEX_TEST_PART, [System.IO.FileMode]::Create, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None); Start-Sleep -Seconds 30";
        let utf16_bytes: Vec<u8> = ps_script
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut encoded = String::new();
        for chunk in utf16_bytes.chunks(3) {
            let b0 = chunk[0] as usize;
            let b1 = *chunk.get(1).unwrap_or(&0) as usize;
            let b2 = *chunk.get(2).unwrap_or(&0) as usize;
            let n = (b0 << 16) | (b1 << 8) | b2;
            encoded.push(B64[(n >> 18) & 63] as char);
            encoded.push(B64[(n >> 12) & 63] as char);
            encoded.push(if chunk.len() > 1 { B64[(n >> 6) & 63] as char } else { '=' });
            encoded.push(if chunk.len() > 2 { B64[n & 63] as char } else { '=' });
        }

        let mut cmd = Command::new("cmd.exe");
        cmd.env("VORTEX_TEST_PART", &part_path)
            .args([
                "/C",
                &format!(
                    "powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}"
                ),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);

        let mut managed = ManagedChild::spawn(cmd).expect("spawn nested cmd -> powershell tree");

        let mut locked = false;
        for _ in 0..80 {
            if part_path.exists() && std::fs::remove_file(&part_path).is_err() {
                locked = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            locked,
            "grandchild process should hold an open lock on .part (exists={})",
            part_path.exists()
        );

        managed.kill_tree().await;
        cleanup_ytdlp_part_files_for_media(&dir, Some("319697469813"), None);

        assert!(
            !part_path.exists(),
            ".part file must be unlocked and deleted after process tree termination"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn run_cancellable_output_kills_running_process_immediately() {
        let cancel = Arc::new(DownloadCancelHandle::new());
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            cancel_trigger.cancel();
        });

        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 30 127.0.0.1 > NUL"])
            .creation_flags(0x0800_0000);

        let started = Instant::now();
        let res = run_cancellable_output(cmd, Some(&cancel)).await.unwrap();
        assert!(res.is_none(), "cancelled command must return Ok(None)");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancellation must terminate the command promptly"
        );
    }
}
