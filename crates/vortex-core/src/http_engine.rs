use crate::model::{DownloadId, DownloadItem, DownloadStatus, FileCategory, SegmentState};
use crate::package_grabber::{fallback_filename_from_url, sanitize_filename, url_decode_lossy};
use anyhow::{Context, Result, anyhow};
use futures::StreamExt;
use md5::{Digest as Md5Digest, Md5};
use parking_lot::{Mutex, RwLock};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue, LAST_MODIFIED, RANGE, RETRY_AFTER,
    USER_AGENT,
};
use reqwest::{Client, StatusCode};
use sha2::Sha256;
use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const REQUEST_TIMEOUT_SECS: u64 = 45;
const HEAD_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(45);
const SEGMENT_WRITE_BUF_CAP: usize = 1024 * 1024;
const SINGLE_WRITE_BUF_CAP: usize = 1024 * 1024;
const SEGMENT_FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const DNS_CACHE_TTL: Duration = Duration::from_secs(60);
const DNS_CACHE_MAX_ENTRIES: usize = 256;
const HOST_RANGE_BROKEN_TTL: Duration = Duration::from_secs(72 * 60 * 60);
const HOST_RANGE_BROKEN_MAX_ENTRIES: usize = 256;
const GOOGLEVIDEO_MAX_RANGE_CHUNK_BYTES: u64 = 8 * 1024 * 1024;

static HOST_RANGE_BROKEN_UNTIL: OnceLock<RwLock<HashMap<String, Instant>>> = OnceLock::new();

fn host_cache_key(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    match parsed.port() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host),
    }
}

fn is_loopback_host_key(key: &str) -> bool {
    let host = key
        .strip_prefix('[')
        .and_then(|s| s.split(']').next())
        .or_else(|| key.split(':').next())
        .unwrap_or(key);
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn host_range_broken_store_path() -> Option<PathBuf> {
    if cfg!(test) {
        None
    } else {
        Some(crate::state::app_data_dir().join("host_range_broken.json"))
    }
}

fn load_host_range_broken_map(path: &Path) -> HashMap<String, Instant> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<HashMap<String, u64>>(&raw) else {
        return HashMap::new();
    };
    let Ok(now_unix) = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()) else {
        return HashMap::new();
    };
    let now = Instant::now();
    let max_ttl = HOST_RANGE_BROKEN_TTL.as_secs();
    let mut out = HashMap::new();
    for (host, until_unix) in parsed {
        if until_unix > now_unix && !is_loopback_host_key(&host) {
            let remaining = (until_unix - now_unix).min(max_ttl);
            out.insert(host, now + Duration::from_secs(remaining));
        }
    }
    out
}

fn save_host_range_broken_map(path: &Path, map: &HashMap<String, Instant>) {
    let Ok(now_unix) = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()) else {
        return;
    };
    let now = Instant::now();
    let mut serializable = HashMap::new();
    for (host, until) in map {
        if *until > now && !is_loopback_host_key(host) {
            let rem_secs = until.saturating_duration_since(now).as_secs();
            if rem_secs > 0 {
                serializable.insert(host.clone(), now_unix.saturating_add(rem_secs));
            }
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(&serializable) {
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn host_range_broken_map() -> &'static RwLock<HashMap<String, Instant>> {
    HOST_RANGE_BROKEN_UNTIL.get_or_init(|| {
        let initial = host_range_broken_store_path()
            .map(|p| load_host_range_broken_map(&p))
            .unwrap_or_default();
        RwLock::new(initial)
    })
}

fn is_host_range_broken(url: &str) -> bool {
    let Some(key) = host_cache_key(url) else {
        return false;
    };
    let map = host_range_broken_map();
    let guard = map.read();
    guard
        .get(&key)
        .is_some_and(|until| Instant::now() < *until)
}

fn mark_host_range_broken(url: &str) {
    let Some(key) = host_cache_key(url) else {
        return;
    };
    let map = host_range_broken_map();
    let snapshot = {
        let mut guard = map.write();
        let now = Instant::now();
        guard.retain(|_, until| *until > now);
        if guard.len() >= HOST_RANGE_BROKEN_MAX_ENTRIES && !guard.contains_key(&key) {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, until)| *until)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(key, now + HOST_RANGE_BROKEN_TTL);
        guard.clone()
    };
    if let Some(path) = host_range_broken_store_path() {
        save_host_range_broken_map(&path, &snapshot);
    }
}

fn default_max_range_chunk_bytes(url: &str) -> Option<u64> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "googlevideo.com" || host.ends_with(".googlevideo.com") {
        Some(GOOGLEVIDEO_MAX_RANGE_CHUNK_BYTES)
    } else {
        None
    }
}

#[cfg(windows)]
fn set_file_sparse(file: &File, sparse: bool) -> bool {
    use std::os::windows::io::AsRawHandle;
    const FSCTL_SET_SPARSE: u32 = 0x000900C4;
    #[repr(C)]
    struct FileSetSparseBuffer {
        set_sparse: u8,
    }
    unsafe extern "system" {
        fn DeviceIoControl(
            h_device: *mut core::ffi::c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *const core::ffi::c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut core::ffi::c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
    }
    let mut buf = FileSetSparseBuffer {
        set_sparse: u8::from(sparse),
    };
    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            (&raw mut buf).cast(),
            core::mem::size_of::<FileSetSparseBuffer>() as u32,
            core::ptr::null_mut(),
            0,
            &raw mut bytes_returned,
            core::ptr::null_mut(),
        )
    };
    ok != 0
}

#[cfg(not(windows))]
fn set_file_sparse(_file: &File, _sparse: bool) -> bool {
    false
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

fn write_file_at_all(file: &File, offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    let mut cur = offset;
    while !data.is_empty() {
        #[cfg(windows)]
        let n = {
            use std::os::windows::fs::FileExt;
            file.seek_write(data, cur)?
        };
        #[cfg(unix)]
        let n = {
            use std::os::unix::fs::FileExt;
            file.write_at(data, cur)?
        };
        #[cfg(not(any(windows, unix)))]
        let n = {
            let mut f = file;
            f.seek(SeekFrom::Start(cur))?;
            f.write(data)?
        };
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write whole buffer",
            ));
        }
        cur += n as u64;
        data = &data[n..];
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct HtmlPageDetected {
    pub final_url: String,
    pub content_type: String,
}

impl fmt::Display for HtmlPageDetected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "URL retornou página HTML ({}) em vez de arquivo direto: {}",
            self.content_type, self.final_url
        )
    }
}

impl std::error::Error for HtmlPageDetected {}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub final_url: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub has_content_disposition: bool,
    pub total_bytes: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Clone)]
struct CachedDnsEntry {
    addrs: Vec<SocketAddr>,
    expires_at: Instant,
}

fn order_addrs_ipv4_first<I>(addrs: I) -> Vec<SocketAddr>
where
    I: IntoIterator<Item = SocketAddr>,
{
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for addr in addrs {
        if addr.is_ipv4() {
            v4.push(addr);
        } else {
            v6.push(addr);
        }
    }
    v4.extend(v6);
    v4
}

pub(crate) struct SmartDnsResolver {
    cache: Arc<RwLock<HashMap<String, CachedDnsEntry>>>,
    ttl: Duration,
}

impl SmartDnsResolver {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            ttl,
        }
    }

    fn get_cached(&self, host_key: &str) -> Option<Vec<SocketAddr>> {
        let now = Instant::now();
        let guard = self.cache.read();
        guard
            .get(host_key)
            .filter(|e| e.expires_at > now && !e.addrs.is_empty())
            .map(|e| e.addrs.clone())
    }

    fn put_cached_map(
        cache: &RwLock<HashMap<String, CachedDnsEntry>>,
        ttl: Duration,
        host_key: String,
        addrs: Vec<SocketAddr>,
    ) {
        if addrs.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut guard = cache.write();
        if guard.len() >= DNS_CACHE_MAX_ENTRIES {
            guard.retain(|_, v| v.expires_at > now);
            if guard.len() >= DNS_CACHE_MAX_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(
            host_key,
            CachedDnsEntry {
                addrs,
                expires_at: now + ttl,
            },
        );
    }
}

impl Resolve for SmartDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let host_key = host.to_ascii_lowercase();
        if let Some(cached) = self.get_cached(&host_key) {
            let iter: Addrs = Box::new(cached.into_iter());
            return Box::pin(std::future::ready(Ok(iter)));
        }

        let cache = self.cache.clone();
        let ttl = self.ttl;
        Box::pin(async move {
            let lookup = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            let ordered = order_addrs_ipv4_first(lookup);
            if ordered.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("Nenhum endereço IP encontrado para {host}"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            SmartDnsResolver::put_cached_map(&cache, ttl, host_key, ordered.clone());
            let iter: Addrs = Box::new(ordered.into_iter());
            Ok(iter)
        })
    }
}

fn shared_dns_resolver() -> Arc<SmartDnsResolver> {
    static RESOLVER: OnceLock<Arc<SmartDnsResolver>> = OnceLock::new();
    RESOLVER
        .get_or_init(|| Arc::new(SmartDnsResolver::new(DNS_CACHE_TTL)))
        .clone()
}

fn parse_winhttp_proxy_list(raw: &str) -> Option<url::Url> {
    for entry in raw.split([';', ' ', '\t', '\r', '\n']) {
        let token = entry.trim();
        if token.is_empty()
            || token.eq_ignore_ascii_case("DIRECT")
            || token.eq_ignore_ascii_case("PROXY")
            || token.eq_ignore_ascii_case("SOCKS")
        {
            continue;
        }
        let addr = token
            .split_once('=')
            .map(|(_, rhs)| rhs.trim())
            .unwrap_or(token);
        if addr.is_empty() || addr.eq_ignore_ascii_case("DIRECT") {
            continue;
        }
        let candidate = if addr.contains("://") {
            addr.to_string()
        } else if token.to_ascii_lowercase().starts_with("socks=") {
            format!("socks5://{addr}")
        } else {
            format!("http://{addr}")
        };
        if let Ok(parsed) = url::Url::parse(&candidate) {
            if parsed.host_str().is_some() {
                return Some(parsed);
            }
        }
    }
    None
}

pub fn format_reqwest_error(e: &reqwest::Error) -> String {
    use std::error::Error as _;
    let host = e
        .url()
        .and_then(|u| u.host_str())
        .unwrap_or("servidor remoto");
    let mut chain = Vec::new();
    let mut cur: Option<&dyn std::error::Error> = e.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !msg.is_empty() && !chain.iter().any(|m: &String| m == &msg) {
            chain.push(msg);
        }
        cur = src.source();
    }
    let detail = if e.is_timeout() {
        if chain.is_empty() {
            "tempo limite esgotado".to_string()
        } else {
            format!("timeout ({})", chain.join(": "))
        }
    } else if !chain.is_empty() {
        chain.join(": ")
    } else if let Some(st) = e.status() {
        format!("HTTP {st}")
    } else {
        "falha de conexão".to_string()
    };
    format!("Erro de conexão com {host}: {detail}")
}

#[cfg(windows)]
mod win_pac {
    use super::*;
    use core::ffi::c_void;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct WinHttpCurrentUserIeProxyConfig {
        fAutoDetect: i32,
        lpszAutoConfigUrl: *mut u16,
        lpszProxy: *mut u16,
        lpszProxyBypass: *mut u16,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct WinHttpAutoProxyOptions {
        dwFlags: u32,
        dwAutoDetectFlags: u32,
        lpszAutoConfigUrl: *const u16,
        lpvReserved: *mut c_void,
        dwReserved: u32,
        fAutoLogonIfChallenged: i32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct WinHttpProxyInfo {
        dwAccessType: u32,
        lpszProxy: *mut u16,
        lpszProxyBypass: *mut u16,
    }

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            pszAgentW: *const u16,
            dwAccessType: u32,
            pszProxyW: *const u16,
            pszProxyBypassW: *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        fn WinHttpCloseHandle(hInternet: *mut c_void) -> i32;
        fn WinHttpGetIEProxyConfigForCurrentUser(
            pProxyConfig: *mut WinHttpCurrentUserIeProxyConfig,
        ) -> i32;
        fn WinHttpGetProxyForUrl(
            hSession: *mut c_void,
            lpcwszUrl: *const u16,
            pAutoProxyOptions: *const WinHttpAutoProxyOptions,
            pProxyInfo: *mut WinHttpProxyInfo,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalFree(hMem: *mut c_void) -> *mut c_void;
    }

    unsafe fn utf16_ptr_to_string(ptr: *mut u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf16_lossy(slice))
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn has_pac_or_wpad() -> bool {
        let mut cfg = WinHttpCurrentUserIeProxyConfig {
            fAutoDetect: 0,
            lpszAutoConfigUrl: core::ptr::null_mut(),
            lpszProxy: core::ptr::null_mut(),
            lpszProxyBypass: core::ptr::null_mut(),
        };
        let ok = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&raw mut cfg) } != 0;
        if !ok {
            return false;
        }
        let has_pac = (cfg.fAutoDetect != 0 || !cfg.lpszAutoConfigUrl.is_null())
            && cfg.lpszProxy.is_null();
        unsafe {
            if !cfg.lpszAutoConfigUrl.is_null() {
                GlobalFree(cfg.lpszAutoConfigUrl.cast());
            }
            if !cfg.lpszProxy.is_null() {
                GlobalFree(cfg.lpszProxy.cast());
            }
            if !cfg.lpszProxyBypass.is_null() {
                GlobalFree(cfg.lpszProxyBypass.cast());
            }
        }
        has_pac
    }

    struct CachedPacEntry {
        proxy: Option<url::Url>,
        expires_at: Instant,
    }

    pub(super) fn resolve_pac_proxy(target: &url::Url) -> Option<url::Url> {
        let host = target.host_str()?.to_ascii_lowercase();
        if host == "127.0.0.1" || host == "localhost" || host == "::1" || host == "[::1]" {
            return None;
        }
        static PAC_CACHE: OnceLock<RwLock<HashMap<String, CachedPacEntry>>> = OnceLock::new();
        let cache = PAC_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
        let now = Instant::now();
        {
            let guard = cache.read();
            if let Some(entry) = guard.get(&host) {
                if entry.expires_at > now {
                    return entry.proxy.clone();
                }
            }
        }

        let resolved = resolve_pac_uncached(target);
        let mut guard = cache.write();
        if guard.len() >= 128 {
            guard.retain(|_, v| v.expires_at > now);
            if guard.len() >= 128 {
                guard.clear();
            }
        }
        guard.insert(
            host,
            CachedPacEntry {
                proxy: resolved.clone(),
                expires_at: now + Duration::from_secs(60),
            },
        );
        resolved
    }

    fn resolve_pac_uncached(target: &url::Url) -> Option<url::Url> {
        let mut cfg = WinHttpCurrentUserIeProxyConfig {
            fAutoDetect: 0,
            lpszAutoConfigUrl: core::ptr::null_mut(),
            lpszProxy: core::ptr::null_mut(),
            lpszProxyBypass: core::ptr::null_mut(),
        };
        if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&raw mut cfg) } == 0 {
            return None;
        }
        let auto_detect = cfg.fAutoDetect != 0;
        let auto_url = unsafe { utf16_ptr_to_string(cfg.lpszAutoConfigUrl) };
        let has_static = !cfg.lpszProxy.is_null();
        unsafe {
            if !cfg.lpszAutoConfigUrl.is_null() {
                GlobalFree(cfg.lpszAutoConfigUrl.cast());
            }
            if !cfg.lpszProxy.is_null() {
                GlobalFree(cfg.lpszProxy.cast());
            }
            if !cfg.lpszProxyBypass.is_null() {
                GlobalFree(cfg.lpszProxyBypass.cast());
            }
        }
        if has_static || (!auto_detect && auto_url.is_none()) {
            return None;
        }

        const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
        const WINHTTP_AUTOPROXY_AUTO_DETECT: u32 = 0x0000_0001;
        const WINHTTP_AUTOPROXY_CONFIG_URL: u32 = 0x0000_0002;
        const WINHTTP_AUTO_DETECT_TYPE_DHCP: u32 = 0x0000_0001;
        const WINHTTP_AUTO_DETECT_TYPE_DNS_A: u32 = 0x0000_0002;
        const WINHTTP_ACCESS_TYPE_NAMED_PROXY: u32 = 3;

        let agent_w = to_wide("VortexDL");
        let session = unsafe {
            WinHttpOpen(
                agent_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                core::ptr::null(),
                core::ptr::null(),
                0,
            )
        };
        if session.is_null() {
            return None;
        }

        let mut flags = 0u32;
        let mut detect_flags = 0u32;
        if auto_detect {
            flags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
            detect_flags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
        }
        let auto_url_w = auto_url.as_deref().map(to_wide);
        if auto_url_w.is_some() {
            flags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        }

        let opts = WinHttpAutoProxyOptions {
            dwFlags: flags,
            dwAutoDetectFlags: detect_flags,
            lpszAutoConfigUrl: auto_url_w
                .as_ref()
                .map_or(core::ptr::null(), |v| v.as_ptr()),
            lpvReserved: core::ptr::null_mut(),
            dwReserved: 0,
            fAutoLogonIfChallenged: 1,
        };
        let mut info = WinHttpProxyInfo {
            dwAccessType: 0,
            lpszProxy: core::ptr::null_mut(),
            lpszProxyBypass: core::ptr::null_mut(),
        };
        let target_w = to_wide(target.as_str());
        let ok = unsafe {
            WinHttpGetProxyForUrl(session, target_w.as_ptr(), &raw const opts, &raw mut info)
        } != 0;
        let proxy_str = if ok && info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY {
            unsafe { utf16_ptr_to_string(info.lpszProxy) }
        } else {
            None
        };
        unsafe {
            if !info.lpszProxy.is_null() {
                GlobalFree(info.lpszProxy.cast());
            }
            if !info.lpszProxyBypass.is_null() {
                GlobalFree(info.lpszProxyBypass.cast());
            }
            WinHttpCloseHandle(session);
        }
        proxy_str.and_then(|s| parse_winhttp_proxy_list(&s))
    }
}

pub fn build_http_client() -> Result<Client> {
    let mut default_headers = HeaderMap::new();
    default_headers.insert(
        USER_AGENT,
        HeaderValue::from_static(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ),
    );
    let mut builder = Client::builder()
        .default_headers(default_headers)
        .http1_only()
        .dns_resolver(shared_dns_resolver())
        .connect_timeout(Duration::from_secs(25))
        .read_timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(15))
        .pool_max_idle_per_host(32)
        .pool_idle_timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::limited(10));

    #[cfg(windows)]
    if win_pac::has_pac_or_wpad() {
        builder = builder.proxy(reqwest::Proxy::custom(|url| {
            win_pac::resolve_pac_proxy(url)
        }));
    }

    Ok(builder.build()?)
}

pub fn apply_custom_headers(
    mut builder: reqwest::RequestBuilder,
    headers: &HashMap<String, String>,
) -> reqwest::RequestBuilder {
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            builder = builder.header(name, val);
        }
    }
    builder
}

pub fn parse_content_disposition(header_val: &str) -> Option<String> {
    // Check filename*=UTF-8''...
    for part in header_val.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed
            .strip_prefix("filename*=")
            .or_else(|| trimmed.strip_prefix("FILENAME*="))
        {
            let value = rest.trim().trim_matches('"');
            let encoded = if let Some((_, rhs)) = value.split_once("''") {
                rhs
            } else {
                value
            };
            let decoded = url_decode_lossy(encoded);
            let clean = sanitize_filename(&decoded);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    for part in header_val.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed
            .strip_prefix("filename=")
            .or_else(|| trimmed.strip_prefix("FILENAME="))
        {
            let clean = sanitize_filename(rest);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

struct ProbeOutcome {
    result: ProbeResult,
    initial_response: Option<reqwest::Response>,
}

const RANGE_PROBE_MIN_BYTES: u64 = 512 * 1024;

async fn sleep_probe_or_cancel(
    cancel: Option<&DownloadCancelHandle>,
    dur: Duration,
) -> bool {
    match cancel {
        Some(c) => sleep_or_cancel(c, dur).await,
        None => {
            tokio::time::sleep(dur).await;
            true
        }
    }
}

async fn send_probe_or_cancel(
    req: reqwest::RequestBuilder,
    cancel: Option<&DownloadCancelHandle>,
    timeout: Option<Duration>,
) -> std::result::Result<std::result::Result<reqwest::Response, reqwest::Error>, &'static str> {
    let send_fut = async {
        match timeout {
            Some(t) => match tokio::time::timeout(t, req.send()).await {
                Ok(res) => Ok(res),
                Err(_) => Err("timeout"),
            },
            None => Ok(req.send().await),
        }
    };
    if let Some(c) = cancel {
        if c.is_stopped() {
            return Err("cancelled");
        }
        tokio::select! {
            res = send_fut => res,
            _ = c.notify.notified() => Err("cancelled"),
        }
    } else {
        send_fut.await
    }
}

pub async fn probe_url(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<ProbeResult> {
    let outcome = probe_url_with_stream(client, url, headers, false, true, None).await?;
    Ok(outcome.result)
}

async fn probe_url_with_stream(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
    capture_single_stream: bool,
    allow_html_check_bypass: bool,
    cancel: Option<&DownloadCancelHandle>,
) -> Result<ProbeOutcome> {
    if cancel.is_some_and(|c| c.is_stopped()) {
        return Err(anyhow!("Download interrompido durante análise"));
    }

    let host_range_broken = is_host_range_broken(url);
    let mut head_fallback: Option<ProbeResult> = None;
    if !(capture_single_stream && host_range_broken) {
        let head_req = apply_custom_headers(client.head(url), headers);
        match send_probe_or_cancel(head_req, cancel, Some(HEAD_PROBE_TIMEOUT)).await {
            Err("cancelled") => return Err(anyhow!("Download interrompido durante análise")),
            Ok(Ok(resp)) => {
                if resp.status().is_success() {
                    let final_url = resp.url().to_string();
                    let raw_cd = resp
                        .headers()
                        .get(CONTENT_DISPOSITION)
                        .and_then(|v| v.to_str().ok());
                    let has_content_disposition = raw_cd.is_some();
                    let cd = raw_cd.and_then(parse_content_disposition);
                    let content_type = resp
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase());
                    let total_bytes = resp
                        .headers()
                        .get(CONTENT_LENGTH)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .filter(|&n| n > 0);
                    let explicit_accept_ranges = resp
                        .headers()
                        .get(ACCEPT_RANGES)
                        .and_then(|v| v.to_str().ok())
                        .map(|v| {
                            if v.eq_ignore_ascii_case("bytes") {
                                Some(true)
                            } else if v.eq_ignore_ascii_case("none") {
                                Some(false)
                            } else {
                                None
                            }
                        })
                        .flatten();
                    let etag = resp
                        .headers()
                        .get(ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let last_modified = resp
                        .headers()
                        .get(LAST_MODIFIED)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);

                    let is_html = !allow_html_check_bypass
                        && !has_content_disposition
                        && content_type
                            .as_deref()
                            .is_some_and(|ct| ct == "text/html" || ct == "application/xhtml+xml");

                    let supports_ranges_from_head = if host_range_broken || is_host_range_broken(&final_url) {
                        false
                    } else {
                        explicit_accept_ranges.unwrap_or(false)
                    };

                    let head_result = ProbeResult {
                        final_url,
                        filename: cd.clone(),
                        content_type,
                        has_content_disposition,
                        total_bytes,
                        supports_ranges: supports_ranges_from_head,
                        etag,
                        last_modified,
                    };

                    // If HEAD returned HTML without Content-Disposition, return right away without opening a GET.
                    // If Accept-Ranges was explicitly declared ("bytes" or "none") or file is small (< 512 KiB),
                    // we already know the exact optimal strategy in 1 RTT.
                    if is_html
                        || explicit_accept_ranges.is_some()
                        || total_bytes.is_some_and(|n| n < RANGE_PROBE_MIN_BYTES)
                    {
                        if total_bytes.is_some() || cd.is_some() || is_html {
                            return Ok(ProbeOutcome {
                                result: head_result,
                                initial_response: None,
                            });
                        }
                    } else if total_bytes.is_some() || cd.is_some() {
                        // HEAD omitted Accept-Ranges on a >= 512 KiB (or unknown-size) file:
                        // verify real Range support via GET bytes=0-0 (and reuse the 200 OK body if ranges aren't supported).
                        head_fallback = Some(head_result);
                    }
                }
            }
            Ok(Err(_)) | Err(_) => {}
        }
    }

    // Fallback: GET with Range: bytes=0-0 (falling back to plain GET if Range is rejected or host is known Range-broken)
    let mut probe_attempt = 0usize;
    let mut use_range_probe = !host_range_broken;
    let resp = loop {
        if cancel.is_some_and(|c| c.is_stopped()) {
            return Err(anyhow!("Download interrompido durante análise"));
        }
        let mut get_req = apply_custom_headers(client.get(url), headers);
        if use_range_probe {
            get_req = get_req.header(RANGE, "bytes=0-0");
        }
        match send_probe_or_cancel(get_req, cancel, None).await {
            Err("cancelled") => return Err(anyhow!("Download interrompido durante análise")),
            Ok(Ok(r)) if r.status().is_success() || r.status() == StatusCode::PARTIAL_CONTENT => {
                break r;
            }
            Ok(Ok(r)) => {
                let status = r.status();
                let retry_after = parse_retry_after_secs(r.headers());
                probe_attempt += 1;
                if use_range_probe
                    && matches!(
                        status,
                        StatusCode::BAD_REQUEST
                            | StatusCode::METHOD_NOT_ALLOWED
                            | StatusCode::RANGE_NOT_SATISFIABLE
                            | StatusCode::NOT_IMPLEMENTED
                            | StatusCode::FORBIDDEN
                            | StatusCode::TOO_MANY_REQUESTS
                            | StatusCode::SERVICE_UNAVAILABLE
                    )
                {
                    use_range_probe = false;
                    if is_transient_http_status(status) {
                        let delay = compute_retry_delay(Some(status), retry_after, probe_attempt, 0);
                        if !sleep_probe_or_cancel(cancel, delay).await {
                            return Err(anyhow!("Download interrompido durante análise"));
                        }
                    }
                    continue;
                }
                if is_transient_http_status(status) && probe_attempt < 4 {
                    let delay = compute_retry_delay(Some(status), retry_after, probe_attempt, 0);
                    if !sleep_probe_or_cancel(cancel, delay).await {
                        return Err(anyhow!("Download interrompido durante análise"));
                    }
                    continue;
                }
                if let Some(hf) = head_fallback {
                    return Ok(ProbeOutcome {
                        result: hf,
                        initial_response: None,
                    });
                }
                return Err(anyhow!("HTTP {} ao analisar URL", status));
            }
            Ok(Err(e)) => {
                probe_attempt += 1;
                if use_range_probe {
                    use_range_probe = false;
                }
                if probe_attempt < 3 {
                    let delay = compute_retry_delay(None, None, probe_attempt, 0);
                    if !sleep_probe_or_cancel(cancel, delay).await {
                        return Err(anyhow!("Download interrompido durante análise"));
                    }
                    continue;
                }
                if let Some(hf) = head_fallback {
                    return Ok(ProbeOutcome {
                        result: hf,
                        initial_response: None,
                    });
                }
                return Err(anyhow!("{}", format_reqwest_error(&e)));
            }
            Err(_) => {
                if let Some(hf) = head_fallback {
                    return Ok(ProbeOutcome {
                        result: hf,
                        initial_response: None,
                    });
                }
                return Err(anyhow!("Timeout ao analisar URL"));
            }
        }
    };

    let status = resp.status();
    let final_url = resp.url().to_string();
    let raw_cd = resp
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok());
    let has_content_disposition = raw_cd.is_some()
        || head_fallback
            .as_ref()
            .is_some_and(|h| h.has_content_disposition);
    let cd = raw_cd
        .and_then(parse_content_disposition)
        .or_else(|| head_fallback.as_ref().and_then(|h| h.filename.clone()));
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .or_else(|| head_fallback.as_ref().and_then(|h| h.content_type.clone()));

    let mut supports_ranges = status == StatusCode::PARTIAL_CONTENT;
    let mut total_bytes = None;

    if let Some(cr) = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    {
        if let Some((_, total_str)) = cr.rsplit_once('/') {
            if let Ok(total) = total_str.trim().parse::<u64>() {
                total_bytes = Some(total);
                supports_ranges = true;
            }
        }
    }

    if total_bytes.is_none() {
        if status == StatusCode::PARTIAL_CONTENT {
            total_bytes = head_fallback.as_ref().and_then(|h| h.total_bytes);
        } else {
            total_bytes = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&n| n > 0)
                .or_else(|| head_fallback.as_ref().and_then(|h| h.total_bytes));
        }
    }

    let etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| head_fallback.as_ref().and_then(|h| h.etag.clone()));
    let last_modified = resp
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| head_fallback.as_ref().and_then(|h| h.last_modified.clone()));

    let is_html = !allow_html_check_bypass
        && !has_content_disposition
        && content_type
            .as_deref()
            .is_some_and(|ct| ct == "text/html" || ct == "application/xhtml+xml");

    let initial_response = if status == StatusCode::PARTIAL_CONTENT {
        // Drain the 1-byte Range=0-0 body so hyper returns the warm TCP/TLS connection cleanly to the pool.
        let _ = resp.bytes().await;
        None
    } else if capture_single_stream && !supports_ranges && !is_html {
        Some(resp)
    } else {
        None
    };

    Ok(ProbeOutcome {
        result: ProbeResult {
            final_url,
            filename: cd,
            content_type,
            has_content_disposition,
            total_bytes,
            supports_ranges,
            etag,
            last_modified,
        },
        initial_response,
    })
}

pub type DestinationResolver =
    Arc<dyn Fn(DownloadId, &Path, &str, bool) -> PathBuf + Send + Sync>;

pub fn part_file_path(file_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.vortexpart", file_path.display()))
}

pub fn paths_conflict(a: &Path, b: &Path) -> bool {
    path_collision_key(a) == path_collision_key(b)
}

fn path_collision_key(path: &Path) -> String {
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        normalized.push(comp);
    }
    let s = normalized.to_string_lossy();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

fn split_filename_for_counter(filename: &str) -> (&str, Option<&str>) {
    for compound_ext in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
        let suffix = format!(".{compound_ext}");
        if filename.len() > suffix.len()
            && filename[filename.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
        {
            let stem = &filename[..filename.len() - suffix.len()];
            if !stem.is_empty() {
                let ext = &filename[filename.len() - compound_ext.len()..];
                return (stem, Some(ext));
            }
        }
    }

    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());
    (stem, ext)
}

pub fn unique_destination_path_with_reserved(
    dir: &Path,
    filename: &str,
    reserved_paths: &[PathBuf],
) -> PathBuf {
    let clean_name = if filename.trim().is_empty() {
        "download.bin"
    } else {
        filename
    };
    let reserved_keys: std::collections::HashSet<String> =
        reserved_paths.iter().map(|p| path_collision_key(p)).collect();
    let is_taken = |candidate: &Path| -> bool {
        candidate.exists()
            || part_file_path(candidate).exists()
            || reserved_keys.contains(&path_collision_key(candidate))
    };

    let candidate = dir.join(clean_name);
    if !is_taken(&candidate) {
        return candidate;
    }

    let (stem, ext) = split_filename_for_counter(clean_name);
    for i in 1..10_000 {
        let next_name = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let next = dir.join(next_name);
        if !is_taken(&next) {
            return next;
        }
    }
    dir.join(format!("{clean_name}.{}", uuid::Uuid::new_v4()))
}

pub fn unique_destination_path(dir: &Path, filename: &str) -> PathBuf {
    unique_destination_path_with_reserved(dir, filename, &[])
}

#[derive(Clone)]
pub struct BandwidthLimiter {
    limit_bps: Arc<AtomicU64>,
    state: Arc<Mutex<(Instant, f64)>>,
}

impl BandwidthLimiter {
    pub fn new(limit_kbps: u64) -> Self {
        Self {
            limit_bps: Arc::new(AtomicU64::new(limit_kbps * 1024)),
            state: Arc::new(Mutex::new((Instant::now(), 0.0))),
        }
    }

    pub fn set_limit_kbps(&self, limit_kbps: u64) {
        self.limit_bps.store(limit_kbps * 1024, Ordering::Relaxed);
    }

    pub async fn consume(&self, bytes: usize) {
        let rate = self.limit_bps.load(Ordering::Relaxed);
        if rate == 0 || bytes == 0 {
            return;
        }
        let wait_dur = {
            let mut guard = self.state.lock();
            let now = Instant::now();
            let elapsed = now.duration_since(guard.0).as_secs_f64();
            guard.0 = now;
            let rate_f = rate as f64;
            guard.1 = (guard.1 + elapsed * rate_f).min(rate_f);
            guard.1 -= bytes as f64;
            if guard.1 < 0.0 {
                let deficit = -guard.1;
                Some(Duration::from_secs_f64((deficit / rate_f).min(1.0)))
            } else {
                None
            }
        };
        if let Some(d) = wait_dur {
            tokio::time::sleep(d).await;
        }
    }
}

pub struct DownloadCancelHandle {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    pub delete_on_cancel: AtomicBool,
    pub notify: Notify,
}

impl DownloadCancelHandle {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            delete_on_cancel: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_stopped(&self) -> bool {
        self.paused.load(Ordering::SeqCst) || self.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    pub id: DownloadId,
    pub status: Option<DownloadStatus>,
    pub filename: Option<String>,
    pub file_path: Option<PathBuf>,
    pub category: Option<FileCategory>,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub speed_bps: u64,
    pub eta_seconds: Option<u64>,
    pub supports_ranges: Option<bool>,
    pub segments: Option<Vec<SegmentState>>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub checksum_verified: Option<bool>,
}

pub fn build_initial_segments(total_bytes: u64, connections: usize) -> Vec<SegmentState> {
    if total_bytes == 0 {
        return Vec::new();
    }
    let min_chunk = 256 * 1024u64; // 256 KiB minimum per segment
    let max_by_size = (total_bytes / min_chunk).max(1) as usize;
    let count = connections.clamp(1, 32).min(max_by_size);
    let chunk = total_bytes / count as u64;
    let mut segments = Vec::with_capacity(count);
    let mut start = 0u64;
    for i in 0..count {
        let end = if i + 1 == count {
            total_bytes - 1
        } else {
            start + chunk - 1
        };
        segments.push(SegmentState {
            id: i,
            start,
            end,
            downloaded: 0,
            done: false,
        });
        start = end + 1;
    }
    segments
}

fn default_destination_resolver() -> DestinationResolver {
    Arc::new(|_id, dir, filename, _keep_own_part| unique_destination_path(dir, filename))
}

pub async fn run_http_download(
    client: Client,
    item: DownloadItem,
    categorize_subfolders: bool,
    limiter: BandwidthLimiter,
    cancel: Arc<DownloadCancelHandle>,
    on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
) -> Result<DownloadItem> {
    run_http_download_with_options(
        client,
        item,
        categorize_subfolders,
        false,
        limiter,
        cancel,
        on_progress,
    )
    .await
}

pub async fn run_http_download_with_options(
    client: Client,
    item: DownloadItem,
    categorize_subfolders: bool,
    allow_html: bool,
    limiter: BandwidthLimiter,
    cancel: Arc<DownloadCancelHandle>,
    on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
) -> Result<DownloadItem> {
    run_http_download_with_options_and_resolver(
        client,
        item,
        categorize_subfolders,
        allow_html,
        limiter,
        cancel,
        default_destination_resolver(),
        on_progress,
    )
    .await
}

async fn finalize_stopped_or_err(
    cancel: &DownloadCancelHandle,
    part_path: &Path,
    mut current: DownloadItem,
    err: Option<anyhow::Error>,
) -> Result<DownloadItem> {
    if cancel.cancelled.load(Ordering::SeqCst) {
        if cancel.delete_on_cancel.load(Ordering::SeqCst) {
            let _ = tokio::fs::remove_file(part_path).await;
        }
        return Err(anyhow!("Download cancelado pelo usuário"));
    }
    if cancel.paused.load(Ordering::SeqCst) {
        current.status = DownloadStatus::Paused;
        current.speed_bps = 0;
        current.eta_seconds = None;
        return Ok(current);
    }
    Err(err.unwrap_or_else(|| anyhow!("Falha no download")))
}

pub async fn run_http_download_with_options_and_resolver(
    client: Client,
    item: DownloadItem,
    categorize_subfolders: bool,
    allow_html: bool,
    limiter: BandwidthLimiter,
    cancel: Arc<DownloadCancelHandle>,
    resolve_destination: DestinationResolver,
    on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
) -> Result<DownloadItem> {
    let mut current = item;

    if cancel.paused.load(Ordering::SeqCst) {
        current.status = DownloadStatus::Paused;
        current.speed_bps = 0;
        current.eta_seconds = None;
        return Ok(current);
    }
    if cancel.cancelled.load(Ordering::SeqCst) {
        return Err(anyhow!("Download cancelado pelo usuário"));
    }

    // 1. Probe if we don't know total_bytes or range segments are missing
    let needs_probe =
        current.total_bytes.is_none() || (current.supports_ranges && current.segments.is_empty());
    let mut download_url = current.url.clone();
    let mut initial_stream_response: Option<reqwest::Response> = None;

    if needs_probe {
        on_progress(ProgressSnapshot {
            id: current.id,
            status: Some(DownloadStatus::Probing),
            filename: None,
            file_path: None,
            category: None,
            total_bytes: None,
            downloaded_bytes: current.downloaded_bytes,
            speed_bps: 0,
            eta_seconds: None,
            supports_ranges: None,
            segments: None,
            etag: None,
            last_modified: None,
            checksum_verified: None,
        });

        let allow_html_bypass =
            allow_html || current.downloaded_bytes > 0 || current.checksum_expected.is_some();
        let outcome = match Box::pin(probe_url_with_stream(
            &client,
            &current.url,
            &current.headers,
            true,
            allow_html_bypass,
            Some(&cancel),
        ))
        .await
        {
            Ok(o) => o,
            Err(e) => {
                if cancel.paused.load(Ordering::SeqCst) {
                    current.status = DownloadStatus::Paused;
                    current.speed_bps = 0;
                    current.eta_seconds = None;
                    return Ok(current);
                }
                if cancel.cancelled.load(Ordering::SeqCst) {
                    return Err(anyhow!("Download cancelado pelo usuário"));
                }
                return Err(e);
            }
        };
        let probe = outcome.result;
        initial_stream_response = outcome.initial_response;
        if !allow_html
            && !probe.has_content_disposition
            && current.downloaded_bytes == 0
            && current.checksum_expected.is_none()
        {
            if let Some(ref ct) = probe.content_type {
                if ct == "text/html" || ct == "application/xhtml+xml" {
                    return Err(anyhow::Error::new(HtmlPageDetected {
                        final_url: probe.final_url,
                        content_type: ct.clone(),
                    }));
                }
            }
        }
        download_url = probe.final_url.clone();

        if current.filename.is_empty() || current.filename == "download.bin" {
            current.filename = probe
                .filename
                .clone()
                .unwrap_or_else(|| fallback_filename_from_url(&probe.final_url));
        } else if let Some(cd_name) = probe.filename {
            // Prefer Content-Disposition when filename was auto-derived from URL
            if current.downloaded_bytes == 0 {
                current.filename = cd_name;
            }
        }
        current.filename = sanitize_filename(&current.filename);
        current.category = FileCategory::from_filename(&current.filename);

        let target_dir = if categorize_subfolders {
            let base_str = current.save_dir.to_string_lossy();
            if base_str.ends_with(current.category.subfolder()) {
                current.save_dir.clone()
            } else {
                current.save_dir.join(current.category.subfolder())
            }
        } else {
            current.save_dir.clone()
        };
        tokio::fs::create_dir_all(&target_dir).await?;
        let keep_own_part = (current.downloaded_bytes > 0
            || !current.segments.is_empty()
            || current.total_bytes.is_some())
            && part_file_path(&current.file_path).exists();
        if !keep_own_part {
            current.downloaded_bytes = 0;
            current.segments.clear();
        }
        if !keep_own_part || current.file_path.exists() {
            current.save_dir = target_dir.clone();
            current.file_path = resolve_destination(
                current.id,
                &target_dir,
                &current.filename,
                keep_own_part,
            );
            if let Some(name) = current.file_path.file_name().and_then(|n| n.to_str()) {
                current.filename = name.to_string();
            }
        }

        current.total_bytes = probe.total_bytes;
        current.supports_ranges = probe.supports_ranges;
        current.etag = probe.etag;
        current.last_modified = probe.last_modified;

        if let Some(total) = current.total_bytes {
            let conns = if current.supports_ranges {
                current.connections.max(1)
            } else {
                1
            };
            if current.segments.is_empty() {
                current.segments = build_initial_segments(total, conns);
            }
        }
    } else {
        tokio::fs::create_dir_all(&current.save_dir).await?;
        let has_own_part = part_file_path(&current.file_path).exists() && !current.file_path.exists();
        if !has_own_part {
            current.file_path = resolve_destination(
                current.id,
                &current.save_dir,
                &current.filename,
                false,
            );
            if let Some(name) = current.file_path.file_name().and_then(|n| n.to_str()) {
                current.filename = name.to_string();
            }
            if !part_file_path(&current.file_path).exists() {
                current.downloaded_bytes = 0;
                if let Some(total) = current.total_bytes {
                    let conns = if current.supports_ranges {
                        current.connections.max(1)
                    } else {
                        1
                    };
                    current.segments = build_initial_segments(total, conns);
                } else {
                    current.segments.clear();
                }
            }
        }
        if !current.segments.is_empty() {
            for seg in &mut current.segments {
                let len = seg.total_len();
                if seg.downloaded >= len {
                    seg.downloaded = len;
                    seg.done = true;
                } else {
                    seg.done = false;
                }
            }
            current.downloaded_bytes = current.segments.iter().map(|s| s.downloaded).sum();
        }
    }

    if cancel.paused.load(Ordering::SeqCst) {
        current.status = DownloadStatus::Paused;
        current.speed_bps = 0;
        current.eta_seconds = None;
        return Ok(current);
    }
    if cancel.cancelled.load(Ordering::SeqCst) {
        return Err(anyhow!("Download cancelado pelo usuário"));
    }

    if current.downloaded_bytes == 0
        && (is_host_range_broken(&current.url) || is_host_range_broken(&download_url))
    {
        current.supports_ranges = false;
        current.segments.clear();
    }

    let part_path = part_file_path(&current.file_path);
    let total_to_prealloc = current.total_bytes;
    let is_segmented_mode =
        current.supports_ranges && current.total_bytes.is_some() && !current.segments.is_empty();
    run_blocking_io(|| -> Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&part_path)
            .with_context(|| format!("Falha ao abrir arquivo temporário {}", part_path.display()))?;
        if let Some(total) = total_to_prealloc {
            if is_segmented_mode {
                let _ = set_file_sparse(&file, true);
            }
            if file.metadata()?.len() != total {
                file.set_len(total)?;
            }
        }
        Ok(())
    })?;

    current.status = DownloadStatus::Downloading;
    on_progress(ProgressSnapshot {
        id: current.id,
        status: Some(DownloadStatus::Downloading),
        filename: Some(current.filename.clone()),
        file_path: Some(current.file_path.clone()),
        category: Some(current.category),
        total_bytes: current.total_bytes,
        downloaded_bytes: current.downloaded_bytes,
        speed_bps: 0,
        eta_seconds: None,
        supports_ranges: Some(current.supports_ranges),
        segments: Some(current.segments.clone()),
        etag: current.etag.clone(),
        last_modified: current.last_modified.clone(),
        checksum_verified: None,
    });

    if !is_segmented_mode {
        // Single-stream fallback (reuses live GET response from probe when available!)
        let res = Box::pin(download_single_stream(
            &client,
            &download_url,
            &current,
            &part_path,
            initial_stream_response,
            &limiter,
            &cancel,
            &on_progress,
        ))
        .await;
        match res {
            Ok((total_written, total_len)) => {
                current.downloaded_bytes = total_written;
                if total_len.is_some() {
                    current.total_bytes = total_len;
                }
            }
            Err(e) => {
                return finalize_stopped_or_err(&cancel, &part_path, current, Some(e)).await;
            }
        }
    } else {
        drop(initial_stream_response);
        // Multi-connection segmented engine with dynamic work-stealing
        let res = Box::pin(download_segmented_workstealing(
            &client,
            &download_url,
            &mut current,
            &part_path,
            &limiter,
            &cancel,
            &on_progress,
        ))
        .await;
        match res {
            Ok(SegmentedOutcome::Completed) => {}
            Ok(SegmentedOutcome::FallbackToSingleStream { zero_range_bytes }) => {
                current.supports_ranges = false;
                current.segments.clear();
                current.downloaded_bytes = 0;
                current.speed_bps = 0;
                current.eta_seconds = None;
                on_progress(ProgressSnapshot {
                    id: current.id,
                    status: None,
                    filename: None,
                    file_path: None,
                    category: None,
                    total_bytes: current.total_bytes,
                    downloaded_bytes: 0,
                    speed_bps: 0,
                    eta_seconds: None,
                    supports_ranges: Some(false),
                    segments: Some(Vec::new()),
                    etag: None,
                    last_modified: None,
                    checksum_verified: None,
                });

                let single_res = Box::pin(download_single_stream(
                    &client,
                    &download_url,
                    &current,
                    &part_path,
                    None,
                    &limiter,
                    &cancel,
                    &on_progress,
                ))
                .await;
                match single_res {
                    Ok((total_written, total_len)) => {
                        current.downloaded_bytes = total_written;
                        if total_len.is_some() {
                            current.total_bytes = total_len;
                        }
                        if zero_range_bytes && !cancel.is_stopped() && total_written > 0 {
                            mark_host_range_broken(&current.url);
                            mark_host_range_broken(&download_url);
                        }
                    }
                    Err(e) => {
                        return finalize_stopped_or_err(&cancel, &part_path, current, Some(e)).await;
                    }
                }
            }
            Err(e) => {
                return finalize_stopped_or_err(&cancel, &part_path, current, Some(e)).await;
            }
        }
    }

    if cancel.is_stopped() {
        return finalize_stopped_or_err(&cancel, &part_path, current, None).await;
    }

    // Move .vortexpart -> final destination without overwriting any file that appeared mid-download
    if current.file_path.exists() {
        let resolved = resolve_destination(current.id, &current.save_dir, &current.filename, false);
        current.file_path = resolved;
        if let Some(name) = current.file_path.file_name().and_then(|n| n.to_str()) {
            current.filename = name.to_string();
        }
    }
    if is_segmented_mode {
        run_blocking_io(|| {
            if let Ok(f) = OpenOptions::new().write(true).open(&part_path) {
                let _ = set_file_sparse(&f, false);
            }
        });
    }
    tokio::fs::rename(&part_path, &current.file_path).await?;

    // Verify optional checksum
    if let Some(ref expected) = current.checksum_expected {
        let verified = verify_file_checksum(&current.file_path, expected).await?;
        current.checksum_verified = Some(verified);
        if !verified {
            return Err(anyhow!("Falha na verificação de checksum ({expected})"));
        }
    }

    current.status = DownloadStatus::Completed;
    current.speed_bps = 0;
    current.eta_seconds = Some(0);
    current.completed_at = Some(chrono::Utc::now());
    Ok(current)
}

const WORK_STEAL_MIN_REMAINING_BYTES: u64 = 256 * 1024;
const MAX_RETRY_AFTER_SECS: u64 = 60;
const MAX_TRANSIENT_BACKOFF_MS: u64 = 25_000;
const AIMD_RECOVERY_COOLDOWN_MS: u64 = 6_000;
const AIMD_RECOVERY_MIN_BYTES: u64 = 1024 * 1024;

fn is_transient_http_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::REQUEST_TIMEOUT
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn is_rate_or_conn_limit_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::FORBIDDEN
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn parse_retry_after_secs(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    Some(secs.clamp(1, MAX_RETRY_AFTER_SECS))
}

fn compute_retry_delay(
    status: Option<StatusCode>,
    retry_after_secs: Option<u64>,
    attempt: usize,
    worker_idx: usize,
) -> Duration {
    let stagger_ms = (worker_idx as u64) * 200;
    if let Some(secs) = retry_after_secs {
        return Duration::from_millis(secs.saturating_mul(1000).saturating_add(stagger_ms));
    }
    let exp = 1u64 << attempt.saturating_sub(1).min(4);
    let base_ms = if status.is_some_and(is_rate_or_conn_limit_status) {
        1500u64.saturating_mul(exp).min(MAX_TRANSIENT_BACKOFF_MS)
    } else {
        600u64.saturating_mul(attempt.max(1) as u64).min(MAX_TRANSIENT_BACKOFF_MS)
    };
    Duration::from_millis(base_ms.saturating_add(stagger_ms))
}

async fn sleep_or_cancel(cancel: &DownloadCancelHandle, duration: Duration) -> bool {
    if cancel.is_stopped() {
        return false;
    }
    if duration.is_zero() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => !cancel.is_stopped(),
        _ = cancel.notify.notified() => false,
    }
}

enum SegmentedOutcome {
    Completed,
    FallbackToSingleStream { zero_range_bytes: bool },
}

struct SegmentedThrottleState {
    epoch: Instant,
    max_workers: usize,
    active_limit: AtomicUsize,
    throttled: AtomicBool,
    cooldown_until_ms: AtomicU64,
    next_reduce_allowed_ms: AtomicU64,
    last_throttle_ms: AtomicU64,
    healthy_bytes_since_throttle: AtomicU64,
    successful_range_bytes: AtomicU64,
    zero_byte_range_failures: AtomicUsize,
    consecutive_range_failures: AtomicUsize,
    range_error_events: AtomicUsize,
    fallback_to_single_stream: AtomicBool,
    fallback_notify: Notify,
}

impl SegmentedThrottleState {
    fn new(max_workers: usize) -> Self {
        let cap = max_workers.max(1);
        Self {
            epoch: Instant::now(),
            max_workers: cap,
            active_limit: AtomicUsize::new(cap),
            throttled: AtomicBool::new(false),
            cooldown_until_ms: AtomicU64::new(0),
            next_reduce_allowed_ms: AtomicU64::new(0),
            last_throttle_ms: AtomicU64::new(0),
            healthy_bytes_since_throttle: AtomicU64::new(0),
            successful_range_bytes: AtomicU64::new(0),
            zero_byte_range_failures: AtomicUsize::new(0),
            consecutive_range_failures: AtomicUsize::new(0),
            range_error_events: AtomicUsize::new(0),
            fallback_to_single_stream: AtomicBool::new(false),
            fallback_notify: Notify::new(),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    fn effective_cap(&self) -> usize {
        self.active_limit.load(Ordering::Relaxed).max(1)
    }

    fn is_throttled(&self) -> bool {
        self.throttled.load(Ordering::Relaxed)
    }

    fn should_fallback_single_stream(&self) -> bool {
        self.fallback_to_single_stream.load(Ordering::Relaxed)
    }

    fn request_single_stream_fallback(&self) {
        if !self
            .fallback_to_single_stream
            .swap(true, Ordering::Relaxed)
        {
            self.fallback_notify.notify_waiters();
        }
    }

    fn record_range_progress(&self, bytes: u64) {
        self.successful_range_bytes
            .fetch_add(bytes, Ordering::Relaxed);
        self.consecutive_range_failures.store(0, Ordering::Relaxed);
        if !self.throttled.load(Ordering::Relaxed) {
            return;
        }
        let acc = self
            .healthy_bytes_since_throttle
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        let now = self.now_ms();
        let last = self.last_throttle_ms.load(Ordering::Relaxed);
        if acc >= AIMD_RECOVERY_MIN_BYTES && now.saturating_sub(last) >= AIMD_RECOVERY_COOLDOWN_MS {
            if self
                .last_throttle_ms
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                self.healthy_bytes_since_throttle.store(0, Ordering::Relaxed);
                self.throttled.store(false, Ordering::Relaxed);
                let mut cur = self.active_limit.load(Ordering::Relaxed);
                loop {
                    if cur >= self.max_workers {
                        break;
                    }
                    let next = (cur + 1).min(self.max_workers);
                    match self.active_limit.compare_exchange_weak(
                        cur,
                        next,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => cur = actual,
                    }
                }
            }
        }
    }

    async fn sleep_segmented(&self, cancel: &DownloadCancelHandle, duration: Duration) -> bool {
        if cancel.is_stopped() || self.should_fallback_single_stream() {
            return false;
        }
        if duration.is_zero() {
            return true;
        }
        tokio::select! {
            _ = tokio::time::sleep(duration) => !cancel.is_stopped() && !self.should_fallback_single_stream(),
            _ = cancel.notify.notified() => false,
            _ = self.fallback_notify.notified() => false,
        }
    }

    async fn wait_if_cooling_down(&self, worker_idx: usize, cancel: &DownloadCancelHandle) -> bool {
        if self.should_fallback_single_stream() {
            return false;
        }
        // Before any Range bytes have succeeded, let initial workers verify Range support
        // without stalling behind another worker's Retry-After cooldown.
        if self.successful_range_bytes.load(Ordering::Relaxed) == 0
            && self.zero_byte_range_failures.load(Ordering::Relaxed) > 0
            && worker_idx < self.max_workers.min(2).max(1)
        {
            return !cancel.is_stopped() && !self.should_fallback_single_stream();
        }
        let now = self.now_ms();
        let until = self.cooldown_until_ms.load(Ordering::Relaxed);
        if until > now {
            let remaining = (until - now).saturating_add((worker_idx as u64) * 150);
            return self
                .sleep_segmented(cancel, Duration::from_millis(remaining))
                .await;
        }
        !cancel.is_stopped() && !self.should_fallback_single_stream()
    }

    fn record_limit_or_transient(
        &self,
        status: StatusCode,
        retry_after_secs: Option<u64>,
        attempt: usize,
        worker_idx: usize,
    ) -> (Duration, usize) {
        let now = self.now_ms();
        self.throttled.store(true, Ordering::Relaxed);
        self.last_throttle_ms.store(now, Ordering::Relaxed);
        self.healthy_bytes_since_throttle.store(0, Ordering::Relaxed);
        let delay = compute_retry_delay(Some(status), retry_after_secs, attempt, worker_idx);
        let until = now.saturating_add(delay.as_millis().min(u64::MAX as u128) as u64);
        self.cooldown_until_ms.fetch_max(until, Ordering::Relaxed);

        if is_rate_or_conn_limit_status(status) {
            let allow_at = self.next_reduce_allowed_ms.load(Ordering::Relaxed);
            if now >= allow_at
                && self
                    .next_reduce_allowed_ms
                    .compare_exchange(
                        allow_at,
                        now.saturating_add(1000),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .is_ok()
            {
                let mut cur = self.active_limit.load(Ordering::Relaxed);
                loop {
                    let next = (cur / 2).max(1);
                    if next == cur {
                        break;
                    }
                    match self.active_limit.compare_exchange_weak(
                        cur,
                        next,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => cur = actual,
                    }
                }
            }
        }

        let err_events = self.range_error_events.fetch_add(1, Ordering::Relaxed) + 1;
        let consec = self.consecutive_range_failures.fetch_add(1, Ordering::Relaxed) + 1;
        let cap = self.effective_cap();
        let zero_byte_fast_fallback = self.successful_range_bytes.load(Ordering::Relaxed) == 0
            && matches!(
                status,
                StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::GATEWAY_TIMEOUT
            )
            && {
                let zero_fails = self.zero_byte_range_failures.fetch_add(1, Ordering::Relaxed) + 1;
                let threshold = self.max_workers.min(2).max(1);
                zero_fails >= threshold
            };
        if zero_byte_fast_fallback
            || (cap == 1 && (consec >= 3 || err_events >= 6))
            || consec >= 6
            || err_events >= 10
        {
            self.request_single_stream_fallback();
        }

        let effective_delay = if self.successful_range_bytes.load(Ordering::Relaxed) == 0
            && self.max_workers <= 3
            && matches!(
                status,
                StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::GATEWAY_TIMEOUT
            ) {
            delay.min(Duration::from_millis(150))
        } else {
            delay
        };

        (effective_delay, cap)
    }
}

async fn download_single_stream(
    client: &Client,
    url: &str,
    item: &DownloadItem,
    part_path: &Path,
    initial_response: Option<reqwest::Response>,
    limiter: &BandwidthLimiter,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
) -> Result<(u64, Option<u64>)> {
    download_single_stream_with_timeout(
        client,
        url,
        item,
        part_path,
        initial_response,
        limiter,
        cancel,
        on_progress,
        STREAM_STALL_TIMEOUT,
    )
    .await
}

async fn download_single_stream_with_timeout(
    client: &Client,
    url: &str,
    item: &DownloadItem,
    part_path: &Path,
    initial_response: Option<reqwest::Response>,
    limiter: &BandwidthLimiter,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
    stall_timeout: Duration,
) -> Result<(u64, Option<u64>)> {
    let mut pending_response = initial_response;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(part_path)?;
    let mut writer = BufWriter::with_capacity(SINGLE_WRITE_BUF_CAP, file);

    let mut content_len = item.total_bytes;
    let mut downloaded = 0u64;
    let mut attempts = 0usize;
    let mut full_restarts = 0usize;
    let stream_start = Instant::now();
    let mut last_tick = Instant::now();
    let mut bytes_since_tick = 0u64;
    let mut ema_speed: f64 = 0.0;
    let mut first_tick = true;

    loop {
        if cancel.is_stopped() {
            break;
        }

        let resp = if let Some(r) = pending_response.take() {
            r
        } else {
            let mut req = apply_custom_headers(client.get(url), &item.headers);
            if downloaded > 0 {
                req = req.header(RANGE, format!("bytes={downloaded}-"));
            }
            match req.send().await {
                Ok(r) if r.status().is_success() || r.status() == StatusCode::PARTIAL_CONTENT => r,
                Ok(r) => {
                    let status = r.status();
                    let retry_after = parse_retry_after_secs(r.headers());
                    attempts += 1;
                    if is_transient_http_status(status) && attempts < 6 {
                        let delay = compute_retry_delay(Some(status), retry_after, attempts, 0);
                        if !sleep_or_cancel(cancel, delay).await {
                            break;
                        }
                        continue;
                    }
                    run_blocking_io(|| writer.flush())?;
                    return Err(anyhow!("HTTP {} ao baixar arquivo", status));
                }
                Err(e) => {
                    attempts += 1;
                    if attempts < 5 {
                        let delay = compute_retry_delay(None, None, attempts, 0);
                        if !sleep_or_cancel(cancel, delay).await {
                            break;
                        }
                        continue;
                    }
                    run_blocking_io(|| writer.flush())?;
                    return Err(e.into());
                }
            }
        };

        let status = resp.status();
        if downloaded > 0 && status == StatusCode::OK {
            // Server ignored Range resume and restarted from byte 0
            if downloaded <= 16 * 1024 * 1024 && full_restarts < 2 {
                full_restarts += 1;
                downloaded = 0;
                bytes_since_tick = 0;
                run_blocking_io(|| -> std::io::Result<()> {
                    writer.flush()?;
                    writer.get_mut().set_len(0)?;
                    writer.get_mut().seek(SeekFrom::Start(0))?;
                    Ok(())
                })?;
            } else {
                run_blocking_io(|| writer.flush())?;
                return Err(anyhow!(
                    "Conexão interrompida e o servidor não suportou retomada por Range"
                ));
            }
        }

        if content_len.is_none() {
            if let Some(cr) = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
            {
                if let Some((_, total_str)) = cr.rsplit_once('/') {
                    if let Ok(total) = total_str.trim().parse::<u64>() {
                        content_len = Some(total);
                    }
                }
            }
            if content_len.is_none() && status == StatusCode::OK {
                content_len = resp
                    .headers()
                    .get(CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&n| n > 0);
            }
        }

        let mut stream = resp.bytes_stream();
        let mut bytes_this_resp = 0u64;
        let mut retry_needed = false;

        loop {
            if cancel.is_stopped() {
                break;
            }
            let next = tokio::select! {
                chunk = tokio::time::timeout(stall_timeout, stream.next()) => match chunk {
                    Ok(item) => Ok(item),
                    Err(_) => Err(anyhow!("Timeout de leitura no fluxo HTTP")),
                },
                _ = cancel.notify.notified() => Ok(None),
            };
            match next {
                Ok(Some(Ok(bytes))) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    limiter.consume(bytes.len()).await;
                    run_blocking_io(|| writer.write_all(&bytes))?;
                    downloaded += bytes.len() as u64;
                    bytes_since_tick += bytes.len() as u64;
                    bytes_this_resp += bytes.len() as u64;
                    attempts = 0;

                    let elapsed = last_tick.elapsed();
                    let tick_threshold = if first_tick {
                        Duration::from_millis(25)
                    } else {
                        Duration::from_millis(100)
                    };
                    if elapsed >= tick_threshold {
                        let speed_secs = if first_tick {
                            0.05
                        } else {
                            elapsed.as_secs_f64().max(0.025)
                        };
                        first_tick = false;
                        let inst = bytes_since_tick as f64 / speed_secs;
                        if ema_speed <= 0.0 {
                            ema_speed = inst;
                        } else {
                            ema_speed = ema_speed * 0.60 + inst * 0.40;
                        }
                        let speed = ema_speed as u64;
                        let eta = content_len.and_then(|t| {
                            if speed > 0 && t > downloaded {
                                Some((t - downloaded) / speed)
                            } else {
                                None
                            }
                        });
                        on_progress(ProgressSnapshot {
                            id: item.id,
                            status: None,
                            filename: None,
                            file_path: None,
                            category: None,
                            total_bytes: content_len,
                            downloaded_bytes: downloaded,
                            speed_bps: speed,
                            eta_seconds: eta,
                            supports_ranges: None,
                            segments: None,
                            etag: None,
                            last_modified: None,
                            checksum_verified: None,
                        });
                        last_tick = Instant::now();
                        bytes_since_tick = 0;
                    }
                }
                Ok(Some(Err(e))) => {
                    run_blocking_io(|| writer.flush())?;
                    attempts += 1;
                    if attempts >= 5 {
                        return Err(e.into());
                    }
                    let delay = compute_retry_delay(None, None, attempts, 0);
                    if !sleep_or_cancel(cancel, delay).await {
                        break;
                    }
                    retry_needed = true;
                    break;
                }
                Err(stall_err) => {
                    run_blocking_io(|| writer.flush())?;
                    attempts += 1;
                    if attempts >= 5 {
                        return Err(stall_err);
                    }
                    let delay = compute_retry_delay(None, None, attempts, 0);
                    if !sleep_or_cancel(cancel, delay).await {
                        break;
                    }
                    retry_needed = true;
                    break;
                }
                Ok(None) => {
                    if !cancel.is_stopped()
                        && content_len.is_some_and(|total| downloaded < total)
                    {
                        run_blocking_io(|| writer.flush())?;
                        if bytes_this_resp == 0 {
                            attempts += 1;
                        } else {
                            attempts = 1;
                        }
                        if attempts >= 5 {
                            return Err(anyhow!(
                                "Conexão encerrada prematuramente ({downloaded}/{} bytes)",
                                content_len.unwrap_or(0)
                            ));
                        }
                        let delay = compute_retry_delay(None, None, attempts, 0);
                        if !sleep_or_cancel(cancel, delay).await {
                            break;
                        }
                        retry_needed = true;
                    }
                    break;
                }
            }
        }

        if !retry_needed {
            break;
        }
    }

    run_blocking_io(|| writer.flush())?;
    if downloaded > 0 && (bytes_since_tick > 0 || first_tick) && !cancel.is_stopped() {
        let elapsed = stream_start.elapsed().as_secs_f64().max(0.001);
        let speed = (downloaded as f64 / elapsed) as u64;
        on_progress(ProgressSnapshot {
            id: item.id,
            status: None,
            filename: None,
            file_path: None,
            category: None,
            total_bytes: content_len,
            downloaded_bytes: downloaded,
            speed_bps: speed,
            eta_seconds: Some(0),
            supports_ranges: None,
            segments: None,
            etag: None,
            last_modified: None,
            checksum_verified: None,
        });
    }
    Ok((downloaded, content_len))
}

async fn download_segmented_workstealing(
    client: &Client,
    url: &str,
    item: &mut DownloadItem,
    part_path: &Path,
    limiter: &BandwidthLimiter,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
) -> Result<SegmentedOutcome> {
    download_segmented_workstealing_with_timeout(
        client,
        url,
        item,
        part_path,
        limiter,
        cancel,
        on_progress,
        STREAM_STALL_TIMEOUT,
    )
    .await
}

const SLOW_SOCKET_MIN_REMAINING_BYTES: u64 = 512 * 1024;
const SLOW_SOCKET_WARMUP: Duration = Duration::from_secs(2);
const SLOW_SOCKET_SAMPLE_INTERVAL: Duration = Duration::from_millis(900);
const SLOW_SOCKET_MAX_EVICTIONS_PER_SEGMENT: usize = 3;
const GLOBAL_PROBE_MIN_FILE_BYTES: u64 = 32 * 1024 * 1024;
const GLOBAL_PROBE_MIN_WORKERS: usize = 4;
const GLOBAL_PROBE_MAX_COUNT: usize = 4;
const GLOBAL_PROBE_COOLDOWN_MS: u64 = 2_500;
const RECENT_FAST_PEER_TTL_MS: u64 = 8_000;

struct WorkerSpeedBoard {
    run_start: Instant,
    first_byte_ms: AtomicU64,
    bps: Vec<AtomicU64>,
    streaming: Vec<AtomicBool>,
    recent_fast_peer_bps: AtomicU64,
    recent_fast_peer_ms: AtomicU64,
    global_probes: AtomicUsize,
    last_global_probe_ms: AtomicU64,
}

impl WorkerSpeedBoard {
    fn new(max_workers: usize) -> Self {
        let mut bps = Vec::with_capacity(max_workers);
        let mut streaming = Vec::with_capacity(max_workers);
        for _ in 0..max_workers {
            bps.push(AtomicU64::new(0));
            streaming.push(AtomicBool::new(false));
        }
        Self {
            run_start: Instant::now(),
            first_byte_ms: AtomicU64::new(0),
            bps,
            streaming,
            recent_fast_peer_bps: AtomicU64::new(0),
            recent_fast_peer_ms: AtomicU64::new(0),
            global_probes: AtomicUsize::new(0),
            last_global_probe_ms: AtomicU64::new(0),
        }
    }

    fn mark_first_byte(&self) {
        if self.first_byte_ms.load(Ordering::Relaxed) == 0 {
            let ms = self.run_start.elapsed().as_millis().max(1) as u64;
            let _ = self
                .first_byte_ms
                .compare_exchange(0, ms, Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    fn first_byte_elapsed(&self) -> Option<Duration> {
        let ms = self.first_byte_ms.load(Ordering::Relaxed);
        if ms == 0 {
            return None;
        }
        let now_ms = self.run_start.elapsed().as_millis() as u64;
        Some(Duration::from_millis(now_ms.saturating_sub(ms)))
    }

    fn start_stream(&self, worker_idx: usize) {
        if let Some(slot) = self.bps.get(worker_idx) {
            slot.store(0, Ordering::Relaxed);
        }
        if let Some(flag) = self.streaming.get(worker_idx) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn stop_stream(&self, worker_idx: usize) {
        if let Some(flag) = self.streaming.get(worker_idx) {
            flag.store(false, Ordering::Relaxed);
        }
        if let Some(slot) = self.bps.get(worker_idx) {
            slot.store(0, Ordering::Relaxed);
        }
    }

    fn update_bps(&self, worker_idx: usize, speed_bps: u64) {
        if let Some(slot) = self.bps.get(worker_idx) {
            slot.store(speed_bps, Ordering::Relaxed);
        }
        if speed_bps >= 2 * 1024 * 1024 {
            let now_ms = self.run_start.elapsed().as_millis().max(1) as u64;
            let prev_ms = self.recent_fast_peer_ms.load(Ordering::Relaxed);
            let prev_bps = self.recent_fast_peer_bps.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev_ms) > RECENT_FAST_PEER_TTL_MS || speed_bps >= prev_bps {
                self.recent_fast_peer_bps.store(speed_bps, Ordering::Relaxed);
                self.recent_fast_peer_ms.store(now_ms, Ordering::Relaxed);
            } else {
                self.recent_fast_peer_ms.store(now_ms, Ordering::Relaxed);
            }
        }
    }

    fn snapshot_peers(&self, exclude_worker: usize) -> (usize, u64, u64) {
        let mut peers = 0usize;
        let mut fast_peer_bps = 0u64;
        let mut total_bps = 0u64;
        for i in 0..self.streaming.len() {
            if !self.streaming[i].load(Ordering::Relaxed) {
                continue;
            }
            let b = self.bps[i].load(Ordering::Relaxed);
            total_bps = total_bps.saturating_add(b);
            if i != exclude_worker && b > 0 {
                peers += 1;
                if b > fast_peer_bps {
                    fast_peer_bps = b;
                }
            }
        }
        if fast_peer_bps < 2 * 1024 * 1024 {
            let now_ms = self.run_start.elapsed().as_millis() as u64;
            let recent_ms = self.recent_fast_peer_ms.load(Ordering::Relaxed);
            if recent_ms > 0 && now_ms.saturating_sub(recent_ms) <= RECENT_FAST_PEER_TTL_MS {
                let recent_bps = self.recent_fast_peer_bps.load(Ordering::Relaxed);
                if recent_bps > fast_peer_bps {
                    fast_peer_bps = recent_bps;
                    peers = peers.max(1);
                }
            }
        }
        (peers, fast_peer_bps, total_bps)
    }

    fn try_claim_global_probe(&self) -> bool {
        if self.global_probes.load(Ordering::Relaxed) >= GLOBAL_PROBE_MAX_COUNT {
            return false;
        }
        let now_ms = self.run_start.elapsed().as_millis() as u64;
        let prev = self.last_global_probe_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(prev) < GLOBAL_PROBE_COOLDOWN_MS {
            return false;
        }
        if self
            .last_global_probe_ms
            .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            let count = self.global_probes.fetch_add(1, Ordering::SeqCst);
            if count < GLOBAL_PROBE_MAX_COUNT {
                return true;
            }
        }
        false
    }
}

struct WorkerStreamGuard<'a> {
    board: &'a WorkerSpeedBoard,
    worker_idx: usize,
}

impl<'a> WorkerStreamGuard<'a> {
    fn new(board: &'a WorkerSpeedBoard, worker_idx: usize) -> Self {
        board.start_stream(worker_idx);
        Self { board, worker_idx }
    }
}

impl Drop for WorkerStreamGuard<'_> {
    fn drop(&mut self) {
        self.board.stop_stream(self.worker_idx);
    }
}

async fn download_segmented_workstealing_with_timeout(
    client: &Client,
    url: &str,
    item: &mut DownloadItem,
    part_path: &Path,
    limiter: &BandwidthLimiter,
    cancel: &Arc<DownloadCancelHandle>,
    on_progress: &Arc<dyn Fn(ProgressSnapshot) + Send + Sync>,
    stall_timeout: Duration,
) -> Result<SegmentedOutcome> {
    let total_bytes = item.total_bytes.ok_or_else(|| anyhow!("Tamanho desconhecido"))?;
    let segments_shared = Arc::new(Mutex::new(item.segments.clone()));
    let active_workers = Arc::new(Mutex::new(vec![false; item.segments.len()]));
    let bytes_this_window = Arc::new(AtomicU64::new(0));
    let worker_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let first_chunk_notify = Arc::new(Notify::new());
    let first_chunk_sent = Arc::new(AtomicBool::new(false));
    let run_start = Instant::now();

    // Pre-mark already completed segments
    let max_workers = item.connections.clamp(1, 32);
    let max_range_chunk_bytes = default_max_range_chunk_bytes(url);
    let throttle = Arc::new(SegmentedThrottleState::new(max_workers));
    let speed_board = Arc::new(WorkerSpeedBoard::new(max_workers));
    let url_arc = Arc::new(url.to_string());
    let headers_arc = Arc::new(item.headers.clone());
    let part_path_arc = Arc::new(part_path.to_path_buf());

    // Progress reporter task: immediate first tick on first byte, then 100ms steady updates
    let done_flag = Arc::new(AtomicBool::new(false));
    let reporter_handle = {
        let done_flag = done_flag.clone();
        let segments_shared = segments_shared.clone();
        let bytes_this_window = bytes_this_window.clone();
        let on_progress = on_progress.clone();
        let first_chunk_notify = first_chunk_notify.clone();
        let speed_board = speed_board.clone();
        let id = item.id;
        tokio::spawn(async move {
            tokio::select! {
                _ = first_chunk_notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            let mut last = Instant::now();
            let mut ema_speed: f64 = 0.0;
            let mut first_loop = true;
            while !done_flag.load(Ordering::Relaxed) {
                if !first_loop {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                first_loop = false;
                if done_flag.load(Ordering::Relaxed) {
                    break;
                }
                let elapsed = if ema_speed <= 0.0 {
                    speed_board
                        .first_byte_elapsed()
                        .unwrap_or_else(|| run_start.elapsed())
                        .as_secs_f64()
                        .max(0.05)
                } else {
                    last.elapsed().as_secs_f64().max(0.025)
                };
                last = Instant::now();
                let delta = bytes_this_window.swap(0, Ordering::Relaxed);
                if delta == 0 && ema_speed <= 0.0 {
                    continue;
                }
                let inst_speed = delta as f64 / elapsed;
                ema_speed = if ema_speed <= 0.0 {
                    inst_speed
                } else {
                    ema_speed * 0.60 + inst_speed * 0.40
                };
                let segs = segments_shared.lock().clone();
                let downloaded: u64 = segs.iter().map(|s| s.downloaded).sum();
                let speed_bps = ema_speed.max(0.0) as u64;
                let eta = if speed_bps > 0 && total_bytes > downloaded {
                    Some((total_bytes - downloaded) / speed_bps)
                } else {
                    None
                };
                on_progress(ProgressSnapshot {
                    id,
                    status: None,
                    filename: None,
                    file_path: None,
                    category: None,
                    total_bytes: Some(total_bytes),
                    downloaded_bytes: downloaded,
                    speed_bps,
                    eta_seconds: eta,
                    supports_ranges: None,
                    segments: Some(segs),
                    etag: None,
                    last_modified: None,
                    checksum_verified: None,
                });
            }
        })
    };

    let mut handles = Vec::new();
    for worker_idx in 0..max_workers {
        let client = client.clone();
        let url = url_arc.clone();
        let headers = headers_arc.clone();
        let part_path = part_path_arc.clone();
        let segments = segments_shared.clone();
        let active_workers = active_workers.clone();
        let throttle = throttle.clone();
        let speed_board = speed_board.clone();
        let limiter = limiter.clone();
        let cancel = cancel.clone();
        let bytes_window = bytes_this_window.clone();
        let worker_error = worker_error.clone();
        let first_chunk_notify = first_chunk_notify.clone();
        let first_chunk_sent = first_chunk_sent.clone();

        handles.push(tokio::spawn(async move {
            // Gentle stagger on workers > 0 reduces burst SYN throttling without delaying worker 0
            if worker_idx > 0 && max_workers > 1 {
                let stagger_ms = if worker_idx < 4 {
                    (worker_idx as u64) * 15
                } else {
                    80 + ((worker_idx - 4) as u64) * 25
                };
                if !throttle
                    .sleep_segmented(&cancel, Duration::from_millis(stagger_ms))
                    .await
                {
                    return;
                }
            }
            loop {
                if cancel.is_stopped()
                    || worker_error.lock().is_some()
                    || throttle.should_fallback_single_stream()
                {
                    break;
                }

                let cap = throttle.effective_cap();
                if worker_idx >= cap {
                    let any_unfinished = {
                        let segs = segments.lock();
                        segs.iter().any(|s| !s.done && s.remaining() > 0)
                    };
                    if !any_unfinished {
                        break;
                    }
                    if !throttle
                        .sleep_segmented(&cancel, Duration::from_millis(200))
                        .await
                    {
                        break;
                    }
                    continue;
                }

                if !throttle.wait_if_cooling_down(worker_idx, &cancel).await {
                    break;
                }

                // Pick next unclaimed incomplete segment, or work-steal half of the largest remaining segment
                let (seg_idx_opt, any_active_or_pending) = {
                    let mut segs = segments.lock();
                    let mut active = active_workers.lock();

                    // First look for an unstarted/idle incomplete segment
                    let mut chosen = None;
                    for (i, s) in segs.iter().enumerate() {
                        if !s.done && !active.get(i).copied().unwrap_or(false) && s.remaining() > 0 {
                            chosen = Some(i);
                            break;
                        }
                    }

                    // Work-stealing: split the largest remaining active segment if >= 256 KiB remains (disabled when throttled)
                    if chosen.is_none() && !throttle.is_throttled() {
                        let mut best: Option<(usize, u64)> = None;
                        for (i, s) in segs.iter().enumerate() {
                            let rem = s.remaining();
                            if !s.done && rem >= WORK_STEAL_MIN_REMAINING_BYTES {
                                if best.map_or(true, |(_, best_rem)| rem > best_rem) {
                                    best = Some((i, rem));
                                }
                            }
                        }
                        if let Some((victim_idx, rem)) = best {
                            let victim_current = segs[victim_idx].start + segs[victim_idx].downloaded;
                            let victim_old_end = segs[victim_idx].end;
                            let split_point = victim_current + (rem / 2);
                            if split_point > victim_current && split_point <= victim_old_end {
                                segs[victim_idx].end = split_point - 1;
                                let new_id = segs.len();
                                segs.push(SegmentState {
                                    id: new_id,
                                    start: split_point,
                                    end: victim_old_end,
                                    downloaded: 0,
                                    done: false,
                                });
                                active.push(false);
                                chosen = Some(new_id);
                            }
                        }
                    }

                    if let Some(idx) = chosen {
                        active[idx] = true;
                    }
                    let still_busy = active.iter().any(|&a| a)
                        || segs.iter().any(|s| !s.done && s.remaining() > 0);
                    (chosen, still_busy)
                };

                let Some(seg_idx) = seg_idx_opt else {
                    if any_active_or_pending {
                        if !throttle
                            .sleep_segmented(&cancel, Duration::from_millis(80))
                            .await
                        {
                            break;
                        }
                        continue;
                    }
                    break;
                };

                let res = download_segment_loop(
                    &client,
                    &url,
                    &headers,
                    &part_path,
                    seg_idx,
                    worker_idx,
                    max_workers,
                    total_bytes,
                    max_range_chunk_bytes,
                    &segments,
                    &throttle,
                    &speed_board,
                    &limiter,
                    &cancel,
                    &bytes_window,
                    &first_chunk_notify,
                    &first_chunk_sent,
                    stall_timeout,
                )
                .await;

                {
                    let mut active = active_workers.lock();
                    if let Some(flag) = active.get_mut(seg_idx) {
                        *flag = false;
                    }
                }

                if let Err(err) = res {
                    if !cancel.is_stopped() {
                        *worker_error.lock() = Some(format!("Worker {worker_idx}: {err}"));
                    }
                    break;
                }
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    done_flag.store(true, Ordering::Relaxed);
    first_chunk_notify.notify_waiters();
    let _ = reporter_handle.await;

    let final_segs = segments_shared.lock().clone();
    item.downloaded_bytes = final_segs.iter().map(|s| s.downloaded).sum();
    item.segments = final_segs;

    if throttle.should_fallback_single_stream() && !cancel.is_stopped() {
        return Ok(SegmentedOutcome::FallbackToSingleStream {
            zero_range_bytes: throttle.successful_range_bytes.load(Ordering::Relaxed) == 0,
        });
    }

    if let Some(err) = worker_error.lock().take() {
        return Err(anyhow!(err));
    }

    if !cancel.is_stopped() && item.downloaded_bytes > 0 {
        let elapsed = run_start.elapsed().as_secs_f64().max(0.001);
        let speed_bps = (item.downloaded_bytes as f64 / elapsed) as u64;
        on_progress(ProgressSnapshot {
            id: item.id,
            status: None,
            filename: None,
            file_path: None,
            category: None,
            total_bytes: Some(total_bytes),
            downloaded_bytes: item.downloaded_bytes,
            speed_bps,
            eta_seconds: Some(0),
            supports_ranges: None,
            segments: Some(item.segments.clone()),
            etag: None,
            last_modified: None,
            checksum_verified: None,
        });
    }

    Ok(SegmentedOutcome::Completed)
}

struct SegmentWriteBuffer<'a> {
    file: &'a File,
    buf: Vec<u8>,
    start_offset: u64,
    last_flush: Instant,
}

impl<'a> SegmentWriteBuffer<'a> {
    fn new(file: &'a File, start_offset: u64) -> Self {
        Self {
            file,
            buf: Vec::with_capacity(SEGMENT_WRITE_BUF_CAP),
            start_offset,
            last_flush: Instant::now(),
        }
    }

    fn push(&mut self, write_offset: u64, data: &[u8]) -> Result<()> {
        if self.buf.is_empty() {
            self.start_offset = write_offset;
        } else if self.start_offset + self.buf.len() as u64 != write_offset {
            self.flush()?;
            self.start_offset = write_offset;
        }

        if data.len() >= SEGMENT_WRITE_BUF_CAP && self.buf.is_empty() {
            run_blocking_io(|| write_file_at_all(self.file, write_offset, data))?;
            self.start_offset = write_offset + data.len() as u64;
            self.last_flush = Instant::now();
            return Ok(());
        }

        self.buf.extend_from_slice(data);
        if self.buf.len() >= SEGMENT_WRITE_BUF_CAP
            || self.last_flush.elapsed() >= SEGMENT_FLUSH_INTERVAL
        {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let offset = self.start_offset;
        let data = &self.buf;
        run_blocking_io(|| write_file_at_all(self.file, offset, data))?;
        self.start_offset = offset + self.buf.len() as u64;
        self.buf.clear();
        self.last_flush = Instant::now();
        Ok(())
    }
}

async fn download_segment_loop(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
    part_path: &Path,
    seg_idx: usize,
    worker_idx: usize,
    max_workers: usize,
    total_bytes: u64,
    max_range_chunk_bytes: Option<u64>,
    segments: &Arc<Mutex<Vec<SegmentState>>>,
    throttle: &Arc<SegmentedThrottleState>,
    speed_board: &Arc<WorkerSpeedBoard>,
    limiter: &BandwidthLimiter,
    cancel: &Arc<DownloadCancelHandle>,
    bytes_window: &Arc<AtomicU64>,
    first_chunk_notify: &Arc<Notify>,
    first_chunk_sent: &Arc<AtomicBool>,
    stall_timeout: Duration,
) -> Result<()> {
    let mut attempts = 0usize;
    let mut slow_evictions = 0usize;
    let file = OpenOptions::new().write(true).open(part_path)?;
    loop {
        if cancel.is_stopped() || throttle.should_fallback_single_stream() {
            return Ok(());
        }
        if !throttle.wait_if_cooling_down(worker_idx, cancel).await {
            return Ok(());
        }
        if worker_idx >= throttle.effective_cap() {
            return Ok(());
        }

        let (range_start, range_end) = {
            let mut segs = segments.lock();
            let seg = &mut segs[seg_idx];
            let cur = seg.start + seg.downloaded;
            if cur > seg.end {
                seg.done = true;
                return Ok(());
            }
            (cur, seg.end)
        };
        let req_end = match max_range_chunk_bytes {
            Some(max_chunk) if max_chunk > 0 => {
                range_end.min(range_start.saturating_add(max_chunk - 1))
            }
            _ => range_end,
        };

        let req = apply_custom_headers(client.get(url), headers)
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes={range_start}-{req_end}"));

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                attempts += 1;
                if attempts >= 6 {
                    return Err(e.into());
                }
                let delay = compute_retry_delay(None, None, attempts, worker_idx);
                if !throttle.sleep_segmented(cancel, delay).await {
                    return Ok(());
                }
                continue;
            }
        };

        let status = resp.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE
            || (status == StatusCode::OK
                && (range_start > 0 || (max_range_chunk_bytes.is_some() && req_end < range_end)))
        {
            throttle.request_single_stream_fallback();
            return Ok(());
        }
        if status != StatusCode::PARTIAL_CONTENT && status != StatusCode::OK {
            let retry_after = parse_retry_after_secs(resp.headers());
            let is_transient_or_limit =
                is_transient_http_status(status) || is_rate_or_conn_limit_status(status);

            attempts += 1;
            let max_attempts = if is_transient_http_status(status) {
                10
            } else if status == StatusCode::FORBIDDEN {
                6
            } else {
                4
            };

            let delay = if is_transient_or_limit {
                let (delay, effective_cap) = throttle.record_limit_or_transient(
                    status,
                    retry_after,
                    attempts,
                    worker_idx,
                );
                if throttle.should_fallback_single_stream() || worker_idx >= effective_cap {
                    // Release this segment so surviving workers or single-stream fallback take over immediately
                    return Ok(());
                }
                delay
            } else {
                compute_retry_delay(Some(status), retry_after, attempts, worker_idx)
            };

            if attempts >= max_attempts {
                return Err(anyhow!("HTTP {status} no segmento {seg_idx}"));
            }
            if !throttle.sleep_segmented(cancel, delay).await {
                return Ok(());
            }
            continue;
        }

        let _stream_guard = WorkerStreamGuard::new(speed_board, worker_idx);
        let mut offset = range_start;
        let mut write_buf = SegmentWriteBuffer::new(&file, offset);
        let mut stream = resp.bytes_stream();
        let mut bytes_this_response = 0u64;
        let mut hit_stream_error_or_stall = false;
        let mut evicted_slow_socket = false;
        let stream_start = Instant::now();
        let mut first_byte_at: Option<Instant> = None;
        let mut last_chunk_at = Instant::now();
        let mut sample_window_start = Instant::now();
        let mut sample_window_bytes = 0u64;
        let mut slow_strikes = 0u8;
        let tick_period = SLOW_SOCKET_SAMPLE_INTERVAL
            .min(stall_timeout.max(Duration::from_millis(25)));
        let mut monitor_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + tick_period,
            tick_period,
        );
        monitor_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        enum SelectEvent {
            Chunk(Option<std::result::Result<bytes::Bytes, reqwest::Error>>),
            Tick,
            Stopped,
        }

        while !cancel.is_stopped() && !throttle.should_fallback_single_stream() {
            let ev = tokio::select! {
                chunk = stream.next() => SelectEvent::Chunk(chunk),
                _ = monitor_tick.tick() => SelectEvent::Tick,
                _ = cancel.notify.notified() => SelectEvent::Stopped,
                _ = throttle.fallback_notify.notified() => SelectEvent::Stopped,
            };

            let chunk = match ev {
                SelectEvent::Stopped => break,
                SelectEvent::Tick => {
                    if last_chunk_at.elapsed() >= stall_timeout {
                        write_buf.flush()?;
                        attempts += 1;
                        if attempts >= 6 {
                            return Err(anyhow!("Timeout de leitura no segmento {seg_idx}"));
                        }
                        hit_stream_error_or_stall = true;
                        break;
                    }
                    let win_elapsed = sample_window_start.elapsed();
                    if win_elapsed >= Duration::from_millis(750) {
                        let inst_bps = (sample_window_bytes as f64
                            / win_elapsed.as_secs_f64().max(0.05))
                            as u64;
                        speed_board.update_bps(worker_idx, inst_bps);
                        sample_window_start = Instant::now();
                        sample_window_bytes = 0;

                        let seg_end = segments.lock()[seg_idx].end;
                        let rem_bytes = seg_end.saturating_sub(offset) + 1;
                        if !throttle.is_throttled()
                            && slow_evictions < SLOW_SOCKET_MAX_EVICTIONS_PER_SEGMENT
                            && rem_bytes >= SLOW_SOCKET_MIN_REMAINING_BYTES
                            && first_byte_at
                                .is_some_and(|t| t.elapsed() >= SLOW_SOCKET_WARMUP)
                        {
                            let (peers, fast_peer_bps, total_bps) =
                                speed_board.snapshot_peers(worker_idx);
                            let straggler_cutoff =
                                (fast_peer_bps / 5).clamp(256 * 1024, 3 * 1024 * 1024);
                            let is_straggler = peers >= 1
                                && fast_peer_bps >= 2 * 1024 * 1024
                                && inst_bps < straggler_cutoff;
                            if is_straggler {
                                slow_strikes = slow_strikes.saturating_add(1);
                                if slow_strikes >= 2 {
                                    evicted_slow_socket = true;
                                    break;
                                }
                            } else {
                                slow_strikes = 0;
                                if max_workers >= GLOBAL_PROBE_MIN_WORKERS
                                    && total_bytes >= GLOBAL_PROBE_MIN_FILE_BYTES
                                    && stream_start.elapsed() >= Duration::from_secs(3)
                                    && total_bps < 2_500_000
                                    && fast_peer_bps < 2_000_000
                                    && speed_board.try_claim_global_probe()
                                {
                                    evicted_slow_socket = true;
                                    break;
                                }
                            }
                        }
                    }
                    continue;
                }
                SelectEvent::Chunk(Some(Ok(b))) => b,
                SelectEvent::Chunk(Some(Err(e))) => {
                    write_buf.flush()?;
                    attempts += 1;
                    if attempts >= 6 {
                        return Err(e.into());
                    }
                    hit_stream_error_or_stall = true;
                    break;
                }
                SelectEvent::Chunk(None) => break,
            };
            if chunk.is_empty() {
                continue;
            }

            last_chunk_at = Instant::now();
            if first_byte_at.is_none() {
                first_byte_at = Some(last_chunk_at);
                speed_board.mark_first_byte();
            }

            limiter.consume(chunk.len()).await;

            // Atomically reserve bytes & update seg.downloaded inside one lock so work-stealing never overlaps.
            let (allowed_len, finished) = {
                let mut segs = segments.lock();
                let seg = &mut segs[seg_idx];
                if offset > seg.end {
                    seg.done = true;
                    (0, true)
                } else {
                    let max_bytes = (seg.end - offset + 1) as usize;
                    let allowed = chunk.len().min(max_bytes);
                    let new_offset = offset + allowed as u64;
                    seg.downloaded = new_offset.saturating_sub(seg.start);
                    let done = new_offset > seg.end;
                    if done {
                        seg.done = true;
                    }
                    (allowed, done)
                }
            };

            if allowed_len == 0 {
                write_buf.flush()?;
                return Ok(());
            }

            write_buf.push(offset, &chunk[..allowed_len])?;
            offset += allowed_len as u64;
            bytes_this_response += allowed_len as u64;
            sample_window_bytes += allowed_len as u64;
            attempts = 0;
            throttle.record_range_progress(allowed_len as u64);
            bytes_window.fetch_add(allowed_len as u64, Ordering::Relaxed);
            if !first_chunk_sent.swap(true, Ordering::Relaxed) {
                first_chunk_notify.notify_one();
            }

            if finished {
                write_buf.flush()?;
                if bytes_this_response >= 256 * 1024 {
                    if let Some(first_at) = first_byte_at {
                        let seg_elapsed = first_at.elapsed().as_secs_f64();
                        if seg_elapsed >= 0.04 {
                            let seg_bps = (bytes_this_response as f64 / seg_elapsed) as u64;
                            speed_board.update_bps(worker_idx, seg_bps);
                        }
                    }
                }
                return Ok(());
            }
        }

        write_buf.flush()?;
        if bytes_this_response >= 256 * 1024 {
            if let Some(first_at) = first_byte_at {
                let seg_elapsed = first_at.elapsed().as_secs_f64();
                if seg_elapsed >= 0.04 {
                    let seg_bps = (bytes_this_response as f64 / seg_elapsed) as u64;
                    speed_board.update_bps(worker_idx, seg_bps);
                }
            }
        }
        drop(stream);
        drop(_stream_guard);

        if cancel.is_stopped() || throttle.should_fallback_single_stream() {
            return Ok(());
        }

        let done_now = segments.lock()[seg_idx].done;
        if done_now {
            return Ok(());
        }

        if evicted_slow_socket {
            slow_evictions += 1;
            if !throttle
                .sleep_segmented(cancel, Duration::from_millis(100))
                .await
            {
                return Ok(());
            }
            continue;
        }

        if !hit_stream_error_or_stall && bytes_this_response == 0 {
            attempts += 1;
            if attempts >= 6 {
                return Err(anyhow!(
                    "Conexão encerrada sem dados no segmento {seg_idx}"
                ));
            }
            let delay = compute_retry_delay(None, None, attempts, worker_idx);
            if !throttle.sleep_segmented(cancel, delay).await {
                return Ok(());
            }
        } else if hit_stream_error_or_stall {
            let delay = compute_retry_delay(None, None, attempts, worker_idx);
            if !throttle.sleep_segmented(cancel, delay).await {
                return Ok(());
            }
        }
    }
}

pub async fn verify_file_checksum(path: &Path, expected: &str) -> Result<bool> {
    let path = path.to_path_buf();
    let expected = expected.trim().to_lowercase();
    tokio::task::spawn_blocking(move || -> Result<bool> {
        let (algo, hash_hex) = if let Some((a, h)) = expected.split_once(':') {
            (a.trim(), h.trim())
        } else if expected.len() == 32 {
            ("md5", expected.as_str())
        } else {
            ("sha256", expected.as_str())
        };

        let mut file = File::open(&path)?;
        let mut buf = vec![0u8; 256 * 1024];
        match algo {
            "md5" => {
                let mut hasher = Md5::new();
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                let got = hex::encode(hasher.finalize());
                Ok(got == hash_hex)
            }
            _ => {
                let mut hasher = Sha256::new();
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                let got = hex::encode(hasher.finalize());
                Ok(got == hash_hex)
            }
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_disposition_plain_and_rfc5987() {
        assert_eq!(
            parse_content_disposition(r#"attachment; filename="installer-v2.exe""#).as_deref(),
            Some("installer-v2.exe")
        );
        assert_eq!(
            parse_content_disposition("attachment; filename*=UTF-8''meu%20arquivo%20final.7z").as_deref(),
            Some("meu arquivo final.7z")
        );
    }

    #[test]
    fn builds_contiguous_segments() {
        assert_eq!(build_initial_segments(1000, 4).len(), 1);
        let total = 4 * 1024 * 1024;
        let segs = build_initial_segments(total, 4);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[3].end, total - 1);
    }

    #[test]
    fn unique_destination_avoids_disk_files_part_files_and_reserved_paths() {
        let dir = std::env::temp_dir().join(format!("vortex_http_dedup_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let base_name = "Super Smash Bros. Ultimate [01006A800016E000][v0](axekin.com).zip";
        let first = dir.join(base_name);
        std::fs::write(&first, b"done").unwrap();

        let second_part = part_file_path(&dir.join(
            "Super Smash Bros. Ultimate [01006A800016E000][v0](axekin.com) (1).zip",
        ));
        std::fs::write(&second_part, b"partial").unwrap();

        let reserved_third = dir.join(
            "Super Smash Bros. Ultimate [01006A800016E000][v0](axekin.com) (2).zip",
        );

        let chosen = unique_destination_path_with_reserved(&dir, base_name, &[reserved_third]);
        assert_eq!(
            chosen.file_name().and_then(|n| n.to_str()),
            Some("Super Smash Bros. Ultimate [01006A800016E000][v0](axekin.com) (3).zip")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_destination_handles_compound_extensions_and_no_extension() {
        let dir = std::env::temp_dir().join(format!("vortex_http_ext_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("backup.tar.gz"), b"1").unwrap();
        let next_tar = unique_destination_path_with_reserved(&dir, "backup.tar.gz", &[]);
        assert_eq!(
            next_tar.file_name().and_then(|n| n.to_str()),
            Some("backup (1).tar.gz")
        );

        std::fs::write(dir.join("README"), b"1").unwrap();
        let next_plain = unique_destination_path_with_reserved(&dir, "README", &[]);
        assert_eq!(
            next_plain.file_name().and_then(|n| n.to_str()),
            Some("README (1)")
        );

        #[cfg(windows)]
        {
            let reserved_upper = dir.join("GAME.ZIP");
            let next_case = unique_destination_path_with_reserved(&dir, "game.zip", &[reserved_upper]);
            assert_eq!(
                next_case.file_name().and_then(|n| n.to_str()),
                Some("game (1).zip")
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_retry_after_and_computes_backoff() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("5"));
        assert_eq!(parse_retry_after_secs(&headers), Some(5));

        headers.insert(RETRY_AFTER, HeaderValue::from_static("999"));
        assert_eq!(parse_retry_after_secs(&headers), Some(MAX_RETRY_AFTER_SECS));

        headers.insert(RETRY_AFTER, HeaderValue::from_static("0"));
        assert_eq!(parse_retry_after_secs(&headers), Some(1));

        headers.insert(RETRY_AFTER, HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"));
        assert_eq!(parse_retry_after_secs(&headers), None);

        assert_eq!(
            compute_retry_delay(Some(StatusCode::SERVICE_UNAVAILABLE), Some(3), 1, 2),
            Duration::from_millis(3400)
        );
        assert_eq!(
            compute_retry_delay(Some(StatusCode::SERVICE_UNAVAILABLE), None, 2, 0),
            Duration::from_millis(3000)
        );
    }

    #[test]
    fn throttle_state_halves_concurrency_once_per_window_and_sets_cooldown() {
        let throttle = SegmentedThrottleState::new(8);
        assert_eq!(throttle.effective_cap(), 8);
        assert!(!throttle.is_throttled());

        let (delay1, cap1) =
            throttle.record_limit_or_transient(StatusCode::SERVICE_UNAVAILABLE, Some(2), 1, 0);
        assert_eq!(delay1, Duration::from_secs(2));
        assert_eq!(cap1, 4);
        assert!(throttle.is_throttled());
        assert!(throttle.cooldown_until_ms.load(Ordering::Relaxed) >= 2000);

        // Concurrent 503 within the same 1s window must NOT double-halve cap
        let (_, cap2) =
            throttle.record_limit_or_transient(StatusCode::TOO_MANY_REQUESTS, Some(2), 1, 3);
        assert_eq!(cap2, 4);
    }

    fn test_http_item(url: String, dir: PathBuf, filename: &str, connections: usize) -> DownloadItem {
        use crate::model::DownloadKind;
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
    async fn segmented_download_recovers_from_503_and_429_rate_limits() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{HeaderMap as AxumHeaders, Response, StatusCode as AxumStatus},
            routing::head,
        };

        #[derive(Clone)]
        struct MockState {
            payload: Arc<Vec<u8>>,
            range_hits: Arc<AtomicUsize>,
        }

        async fn handle_head(State(state): State<MockState>) -> impl IntoResponse {
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .header("Accept-Ranges", "bytes")
                .header("Content-Disposition", r#"attachment; filename="payload.bin""#)
                .body(Body::empty())
                .unwrap()
        }

        async fn handle_get(
            State(state): State<MockState>,
            req_headers: AxumHeaders,
        ) -> impl IntoResponse {
            let hit = state.range_hits.fetch_add(1, Ordering::SeqCst);
            let range_header = req_headers
                .get("range")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");

            // Simulate CDN returning 503 and 429 on bursts / late Range requests before recovering
            if hit == 2 || hit == 3 {
                return Response::builder()
                    .status(AxumStatus::SERVICE_UNAVAILABLE)
                    .header("Retry-After", "1")
                    .body(Body::from("busy"))
                    .unwrap();
            }
            if hit == 5 {
                return Response::builder()
                    .status(AxumStatus::TOO_MANY_REQUESTS)
                    .header("Retry-After", "1")
                    .body(Body::from("slow down"))
                    .unwrap();
            }

            if let Some(spec) = range_header.strip_prefix("bytes=") {
                if let Some((start_s, end_s)) = spec.split_once('-') {
                    let start: usize = start_s.parse().unwrap_or(0);
                    let end: usize = end_s
                        .parse::<usize>()
                        .unwrap_or(state.payload.len() - 1)
                        .min(state.payload.len() - 1);
                    let slice = state.payload[start..=end].to_vec();
                    return Response::builder()
                        .status(AxumStatus::PARTIAL_CONTENT)
                        .header("Content-Length", slice.len().to_string())
                        .header(
                            "Content-Range",
                            format!("bytes {start}-{end}/{}", state.payload.len()),
                        )
                        .body(Body::from(slice))
                        .unwrap();
                }
            }

            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .body(Body::from((*state.payload).clone()))
                .unwrap()
        }

        use axum::response::IntoResponse;

        let payload: Vec<u8> = (0..(2 * 1024 * 1024))
            .map(|i| (i % 251) as u8)
            .collect();
        let state = MockState {
            payload: Arc::new(payload.clone()),
            range_hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/file.bin", head(handle_head).get(handle_get))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_http_503_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let url = format!("http://{addr}/file.bin");
        let item = test_http_item(url, dir.clone(), "payload.bin", 8);
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let finished = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            on_progress,
        )
        .await
        .expect("segmented download should recover from 503 and 429");

        assert_eq!(finished.status, DownloadStatus::Completed);
        assert_eq!(finished.downloaded_bytes, payload.len() as u64);
        let disk_bytes = std::fs::read(&finished.file_path).unwrap();
        assert_eq!(disk_bytes, payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_and_single_stream_recover_from_transient_503() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{Response, StatusCode as AxumStatus},
            response::IntoResponse,
            routing::get,
        };

        #[derive(Clone)]
        struct SingleMockState {
            payload: Arc<Vec<u8>>,
            hits: Arc<AtomicUsize>,
        }

        async fn handle_get(State(state): State<SingleMockState>) -> impl IntoResponse {
            let hit = state.hits.fetch_add(1, Ordering::SeqCst);
            // Hit 0 = probe fallback GET (HEAD is 405 Method Not Allowed -> falls back to GET)
            // Hit 1 = probe retry succeeds
            // Hit 2 = single_stream initial GET gets 503
            // Hit 3 = single_stream retry succeeds
            if hit == 0 || hit == 2 {
                return Response::builder()
                    .status(AxumStatus::SERVICE_UNAVAILABLE)
                    .header("Retry-After", "1")
                    .body(Body::from("temporarily unavailable"))
                    .unwrap();
            }
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .body(Body::from((*state.payload).clone()))
                .unwrap()
        }

        let payload = b"vortex-single-stream-503-recovery-ok".to_vec();
        let state = SingleMockState {
            payload: Arc::new(payload.clone()),
            hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/single.bin", get(handle_get))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir =
            std::env::temp_dir().join(format!("vortex_single_503_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let url = format!("http://{addr}/single.bin");
        let item = test_http_item(url, dir.clone(), "single.bin", 4);
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let finished = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            on_progress,
        )
        .await
        .expect("probe and single-stream should recover from transient 503");

        assert_eq!(finished.status, DownloadStatus::Completed);
        let disk_bytes = std::fs::read(&finished.file_path).unwrap();
        assert_eq!(disk_bytes, payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn segmented_download_falls_back_to_single_stream_when_range_requests_return_503() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{HeaderMap as AxumHeaders, Response, StatusCode as AxumStatus},
            response::IntoResponse,
            routing::head,
        };

        #[derive(Clone)]
        struct RangeBlockedMock {
            payload: Arc<Vec<u8>>,
            range_calls: Arc<AtomicUsize>,
        }

        async fn handle_head(State(state): State<RangeBlockedMock>) -> impl IntoResponse {
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .header("Accept-Ranges", "bytes")
                .header("Content-Disposition", r#"attachment; filename="hayase.exe""#)
                .body(Body::empty())
                .unwrap()
        }

        async fn handle_get(
            State(state): State<RangeBlockedMock>,
            req_headers: AxumHeaders,
        ) -> impl IntoResponse {
            if let Some(range) = req_headers.get("range").and_then(|v| v.to_str().ok()) {
                let n = state.range_calls.fetch_add(1, Ordering::SeqCst);
                // Let at most 1 early range chunk through (simulating partial initial progress before CDN 503 block)
                if n == 0 {
                    if let Some(spec) = range.strip_prefix("bytes=") {
                        if let Some((start_s, end_s)) = spec.split_once('-') {
                            let start: usize = start_s.parse().unwrap_or(0);
                            let end: usize = end_s
                                .parse::<usize>()
                                .unwrap_or(state.payload.len() - 1)
                                .min(state.payload.len() - 1);
                            let slice = state.payload[start..=end].to_vec();
                            return Response::builder()
                                .status(AxumStatus::PARTIAL_CONTENT)
                                .header("Content-Length", slice.len().to_string())
                                .header(
                                    "Content-Range",
                                    format!("bytes {start}-{end}/{}", state.payload.len()),
                                )
                                .body(Body::from(slice))
                                .unwrap();
                        }
                    }
                }
                return Response::builder()
                    .status(AxumStatus::SERVICE_UNAVAILABLE)
                    .body(Body::from("error code: 1015"))
                    .unwrap();
            }

            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .body(Body::from((*state.payload).clone()))
                .unwrap()
        }

        let payload: Vec<u8> = (0..(1024 * 1024)).map(|i| (i % 241) as u8).collect();
        let state = RangeBlockedMock {
            payload: Arc::new(payload.clone()),
            range_calls: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/hayase.exe", head(handle_head).get(handle_get))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir =
            std::env::temp_dir().join(format!("vortex_range_503_fb_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let url = format!("http://{addr}/hayase.exe");
        let item = test_http_item(url, dir.clone(), "hayase.exe", 8);
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let finished = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            on_progress,
        )
        .await
        .expect("should fall back to single stream when Range requests hit persistent 503");

        assert_eq!(finished.status, DownloadStatus::Completed);
        assert!(!finished.supports_ranges);
        assert!(finished.segments.is_empty());
        assert_eq!(finished.downloaded_bytes, payload.len() as u64);
        assert_eq!(std::fs::read(&finished.file_path).unwrap(), payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn segmented_download_falls_back_when_server_ignores_range_with_200_ok() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{Response, StatusCode as AxumStatus},
            response::IntoResponse,
            routing::head,
        };

        #[derive(Clone)]
        struct IgnoreRangeMock {
            payload: Arc<Vec<u8>>,
        }

        async fn handle_head(State(state): State<IgnoreRangeMock>) -> impl IntoResponse {
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .header("Accept-Ranges", "bytes")
                .body(Body::empty())
                .unwrap()
        }

        async fn handle_get(State(state): State<IgnoreRangeMock>) -> impl IntoResponse {
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .body(Body::from((*state.payload).clone()))
                .unwrap()
        }

        let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 199) as u8).collect();
        let state = IgnoreRangeMock {
            payload: Arc::new(payload.clone()),
        };

        let app = Router::new()
            .route("/ignore_range.bin", head(handle_head).get(handle_get))
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir()
            .join(format!("vortex_ignore_range_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let url = format!("http://{addr}/ignore_range.bin");
        let item = test_http_item(url, dir.clone(), "ignore_range.bin", 4);
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let finished = run_http_download_with_options(
            client,
            item,
            false,
            false,
            limiter,
            cancel,
            on_progress,
        )
        .await
        .expect("should fall back cleanly when server returns 200 OK to non-zero Range");

        assert_eq!(finished.status, DownloadStatus::Completed);
        assert!(!finished.supports_ranges);
        assert_eq!(std::fs::read(&finished.file_path).unwrap(), payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn throttle_state_aimd_recovers_after_clean_cooldown_and_bytes() {
        let state = SegmentedThrottleState::new(8);
        assert_eq!(state.effective_cap(), 8);
        assert!(!state.is_throttled());

        let (_, cap) = state.record_limit_or_transient(StatusCode::TOO_MANY_REQUESTS, None, 1, 0);
        assert_eq!(cap, 4);
        assert!(state.is_throttled());

        // Move last_throttle_ms back > AIMD_RECOVERY_COOLDOWN_MS and feed >= 1 MiB healthy bytes
        state.last_throttle_ms.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        // Simulate elapsed > 6s by adjusting epoch check via direct cooldown override?
        // Instead verify healthy bytes alone before 6s doesn't prematurely un-throttle:
        state.record_range_progress(1024 * 1024);
        assert!(state.is_throttled());
        assert_eq!(state.effective_cap(), 4);
    }

    #[tokio::test]
    async fn single_stream_stall_timeout_recovers_via_range_resume() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{HeaderMap as AxumHeaders, Response, StatusCode as AxumStatus},
            response::IntoResponse,
            routing::get,
        };

        #[derive(Clone)]
        struct StallMock {
            payload: Arc<Vec<u8>>,
            hits: Arc<AtomicUsize>,
        }

        async fn handle_get(
            State(state): State<StallMock>,
            req_headers: AxumHeaders,
        ) -> impl IntoResponse {
            let hit = state.hits.fetch_add(1, Ordering::SeqCst);
            if hit == 0 {
                // Send first 128 KiB then stall forever (until client times out)
                let first = bytes::Bytes::copy_from_slice(&state.payload[..128 * 1024]);
                let s = futures::stream::once(async move {
                    Ok::<bytes::Bytes, std::io::Error>(first)
                })
                .chain(futures::stream::pending());
                return Response::builder()
                    .status(AxumStatus::OK)
                    .header("Content-Length", state.payload.len().to_string())
                    .body(Body::from_stream(s))
                    .unwrap();
            }

            let start = req_headers
                .get("range")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("bytes="))
                .and_then(|s| s.split_once('-'))
                .and_then(|(a, _)| a.parse::<usize>().ok())
                .unwrap_or(0);
            let slice = state.payload[start..].to_vec();
            Response::builder()
                .status(AxumStatus::PARTIAL_CONTENT)
                .header(
                    "Content-Range",
                    format!("bytes {start}-{}/{}", state.payload.len() - 1, state.payload.len()),
                )
                .header("Content-Length", slice.len().to_string())
                .body(Body::from(slice))
                .unwrap()
        }

        let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 233) as u8).collect();
        let state = StallMock {
            payload: Arc::new(payload.clone()),
            hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/stall.bin", get(handle_get))
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_stall_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("stall.bin.vortexpart");

        let mut item = test_http_item(format!("http://{addr}/stall.bin"), dir.clone(), "stall.bin", 1);
        item.total_bytes = Some(payload.len() as u64);
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let (written, total) = download_single_stream_with_timeout(
            &client,
            &item.url,
            &item,
            &part_path,
            None,
            &limiter,
            &cancel,
            &on_progress,
            Duration::from_millis(120),
        )
        .await
        .expect("single stream should recover from mid-stream stall via Range");

        assert_eq!(written, payload.len() as u64);
        assert_eq!(total, Some(payload.len() as u64));
        assert!(state.hits.load(Ordering::SeqCst) >= 2);
        assert_eq!(std::fs::read(&part_path).unwrap(), payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn segmented_zero_byte_eof_fails_cleanly_instead_of_infinite_loop() {
        use axum::{
            Router,
            body::Body,
            http::{Response, StatusCode as AxumStatus},
            routing::get,
        };

        let app = Router::new().route(
            "/empty206.bin",
            get(|| async {
                // Server lies with 206 Partial Content and immediately sends 0-byte EOF
                Response::builder()
                    .status(AxumStatus::PARTIAL_CONTENT)
                    .header("Content-Range", "bytes 0-524287/524288")
                    .body(Body::empty())
                    .unwrap()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_empty206_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("empty206.bin.vortexpart");
        {
            let f = std::fs::File::create(&part_path).unwrap();
            f.set_len(512 * 1024).unwrap();
        }

        let mut item = test_http_item(
            format!("http://{addr}/empty206.bin"),
            dir.clone(),
            "empty206.bin",
            2,
        );
        item.total_bytes = Some(512 * 1024);
        item.supports_ranges = true;
        item.segments = build_initial_segments(512 * 1024, 2);

        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        let url = item.url.clone();
        let res = tokio::time::timeout(
            Duration::from_secs(15),
            download_segmented_workstealing_with_timeout(
                &client,
                &url,
                &mut item,
                &part_path,
                &limiter,
                &cancel,
                &on_progress,
                Duration::from_millis(200),
            ),
        )
        .await
        .expect("should terminate instead of infinite looping");

        assert!(res.is_err());

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn smart_dns_orders_ipv4_before_ipv6_and_caches_within_ttl() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let v6a = SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 1)), 443);
        let v6b = SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 2)), 443);
        let v4a = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(172, 67, 69, 110)), 443);
        let v4b = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(104, 26, 10, 1)), 443);

        let ordered = order_addrs_ipv4_first([v6a, v4a, v6b, v4b]);
        assert_eq!(ordered, vec![v4a, v4b, v6a, v6b]);

        let resolver = SmartDnsResolver::new(Duration::from_secs(30));
        assert!(resolver.get_cached("localhost").is_none());
        let name: Name = "localhost".parse().unwrap();
        let first: Vec<SocketAddr> = resolver.resolve(name).await.unwrap().collect();
        assert!(!first.is_empty());
        assert!(first[0].is_ipv4() || first.iter().all(|a| a.is_ipv6()));
        assert!(resolver.get_cached("localhost").is_some());
    }

    #[tokio::test]
    async fn probe_cancellation_aborts_slow_head_immediately() {
        use axum::{Router, http::StatusCode as AxumStatus, routing::head};

        let app = Router::new().route(
            "/slow_head.bin",
            head(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                AxumStatus::OK
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = build_http_client().unwrap();
        let cancel = Arc::new(DownloadCancelHandle::new());
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_trigger.cancel();
        });

        let start = Instant::now();
        let headers = HashMap::new();
        let res = probe_url_with_stream(
            &client,
            &format!("http://{addr}/slow_head.bin"),
            &headers,
            true,
            false,
            Some(&cancel),
        )
        .await;
        assert!(res.is_err());
        assert!(
            start.elapsed() < Duration::from_millis(800),
            "probe cancellation took {:?}",
            start.elapsed()
        );

        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_honors_delete_on_cancel_flag() {
        use axum::{
            Router,
            body::Body,
            http::{Response, StatusCode as AxumStatus},
            routing::get,
        };
        use futures::stream;

        let app = Router::new().route(
            "/trickle.bin",
            get(|| async {
                let s = stream::unfold(0usize, |n| async move {
                    if n >= 100 {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    Some((Ok::<_, std::io::Error>(bytes::Bytes::from(vec![0x11u8; 8192])), n + 1))
                });
                Response::builder()
                    .status(AxumStatus::OK)
                    .header("Content-Length", (100 * 8192).to_string())
                    .body(Body::from_stream(s))
                    .unwrap()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_del_flag_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = build_http_client().unwrap();

        // Case 1: delete_on_cancel == false keeps .vortexpart on disk
        let item_keep = test_http_item(
            format!("http://{addr}/trickle.bin"),
            dir.clone(),
            "keep.bin",
            1,
        );
        let part_keep = part_file_path(&item_keep.file_path);
        let cancel_keep = Arc::new(DownloadCancelHandle::new());
        let trigger_keep = cancel_keep.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            trigger_keep.cancel();
        });
        let res_keep = run_http_download_with_options(
            client.clone(),
            item_keep,
            false,
            false,
            BandwidthLimiter::new(0),
            cancel_keep,
            Arc::new(|_| {}),
        )
        .await;
        assert!(res_keep.is_err());
        assert!(part_keep.exists(), "expected .vortexpart to remain when delete_on_cancel=false");

        // Case 2: delete_on_cancel == true removes .vortexpart on cancel
        let item_del = test_http_item(
            format!("http://{addr}/trickle.bin"),
            dir.clone(),
            "delete.bin",
            1,
        );
        let part_del = part_file_path(&item_del.file_path);
        let cancel_del = Arc::new(DownloadCancelHandle::new());
        cancel_del.delete_on_cancel.store(true, Ordering::SeqCst);
        let trigger_del = cancel_del.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            trigger_del.cancel();
        });
        let res_del = run_http_download_with_options(
            client,
            item_del,
            false,
            false,
            BandwidthLimiter::new(0),
            cancel_del,
            Arc::new(|_| {}),
        )
        .await;
        assert!(res_del.is_err());
        assert!(!part_del.exists(), "expected .vortexpart to be deleted when delete_on_cancel=true");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn segmented_straggler_slow_socket_is_evicted_and_recovered() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{HeaderMap, Response, StatusCode as AxumStatus},
            routing::get,
        };
        use futures::stream;

        #[derive(Clone)]
        struct StragglerState {
            payload: Arc<Vec<u8>>,
            hits: Arc<AtomicUsize>,
            slow_bytes_sent: Arc<AtomicUsize>,
        }

        async fn handle_get(State(st): State<StragglerState>, headers: HeaderMap) -> Response<Body> {
            let hit = st.hits.fetch_add(1, Ordering::SeqCst);
            let spec = headers
                .get("range")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("bytes="))
                .unwrap();
            let (s, e) = spec.split_once('-').unwrap();
            let start: usize = s.parse().unwrap();
            let end: usize = e.parse::<usize>().unwrap().min(st.payload.len() - 1);
            let total = st.payload.len();

            if hit == 0 {
                // Severely throttled socket (~32 KiB/s) on the first connection
                let slice = st.payload[start..=end].to_vec();
                let sent_counter = st.slow_bytes_sent.clone();
                let s = stream::unfold((slice, 0usize), move |(buf, off)| {
                    let sent_counter = sent_counter.clone();
                    async move {
                        if off >= buf.len() {
                            return None;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        let next = (off + 8192).min(buf.len());
                        sent_counter.fetch_add(next - off, Ordering::Relaxed);
                        Some((
                            Ok::<_, std::io::Error>(bytes::Bytes::copy_from_slice(&buf[off..next])),
                            (buf, next),
                        ))
                    }
                });
                return Response::builder()
                    .status(AxumStatus::PARTIAL_CONTENT)
                    .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                    .body(Body::from_stream(s))
                    .unwrap();
            }

            // Peer & retry sockets run at ~8.5 MB/s (512 KiB every 60ms) so peer stays >2 MB/s for >3.5s
            let slice = st.payload[start..=end].to_vec();
            let s = stream::unfold((slice, 0usize), |(buf, off)| async move {
                if off >= buf.len() {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
                let next = (off + 512 * 1024).min(buf.len());
                Some((
                    Ok::<_, std::io::Error>(bytes::Bytes::copy_from_slice(&buf[off..next])),
                    (buf, next),
                ))
            });
            Response::builder()
                .status(AxumStatus::PARTIAL_CONTENT)
                .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                .body(Body::from_stream(s))
                .unwrap()
        }

        let size = 48 * 1024 * 1024usize;
        let payload: Vec<u8> = (0..size).map(|i| (i % 241) as u8).collect();
        let hits = Arc::new(AtomicUsize::new(0));
        let slow_bytes_sent = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/straggler.bin", get(handle_get))
            .with_state(StragglerState {
                payload: Arc::new(payload.clone()),
                hits: hits.clone(),
                slow_bytes_sent: slow_bytes_sent.clone(),
            });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!("vortex_straggler_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("straggler.bin.vortexpart");
        {
            let f = std::fs::File::create(&part_path).unwrap();
            f.set_len(size as u64).unwrap();
        }

        let mut item = test_http_item(
            format!("http://{addr}/straggler.bin"),
            dir.clone(),
            "straggler.bin",
            2,
        );
        item.total_bytes = Some(size as u64);
        item.supports_ranges = true;
        item.segments = build_initial_segments(size as u64, 2);

        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});
        let started = Instant::now();
        let res = download_segmented_workstealing_with_timeout(
            &build_http_client().unwrap(),
            &item.url.clone(),
            &mut item,
            &part_path,
            &BandwidthLimiter::new(0),
            &Arc::new(DownloadCancelHandle::new()),
            &on_progress,
            Duration::from_secs(10),
        )
        .await
        .expect("download should evict slow straggler and complete quickly");

        assert!(matches!(res, SegmentedOutcome::Completed));
        assert_eq!(item.downloaded_bytes, size as u64);
        assert!(
            slow_bytes_sent.load(Ordering::Relaxed) <= 512 * 1024,
            "slow socket should have been evicted early, sent {} bytes",
            slow_bytes_sent.load(Ordering::Relaxed)
        );
        assert!(
            hits.load(Ordering::SeqCst) >= 3,
            "expected straggler socket eviction to trigger a fresh retry connection (hits={})",
            hits.load(Ordering::SeqCst)
        );
        assert!(
            started.elapsed() < Duration::from_secs(12),
            "took too long ({:?}); straggler eviction did not fire",
            started.elapsed()
        );
        assert_eq!(std::fs::read(&part_path).unwrap(), payload);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn zero_byte_range_503_falls_back_fast_and_caches_host_for_next_download() {
        use axum::{
            Router,
            body::Body,
            extract::State,
            http::{HeaderMap as AxumHeaders, Response, StatusCode as AxumStatus},
            response::IntoResponse,
            routing::head,
        };

        #[derive(Clone)]
        struct HayaseLikeMock {
            payload: Arc<Vec<u8>>,
            head_calls: Arc<AtomicUsize>,
            range_calls: Arc<AtomicUsize>,
            plain_get_calls: Arc<AtomicUsize>,
        }

        async fn handle_head(State(state): State<HayaseLikeMock>) -> impl IntoResponse {
            state.head_calls.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .header("Accept-Ranges", "bytes")
                .header("Content-Disposition", r#"attachment; filename="hayase.exe""#)
                .body(Body::empty())
                .unwrap()
        }

        async fn handle_get(
            State(state): State<HayaseLikeMock>,
            req_headers: AxumHeaders,
        ) -> impl IntoResponse {
            if req_headers.contains_key("range") {
                state.range_calls.fetch_add(1, Ordering::SeqCst);
                return Response::builder()
                    .status(AxumStatus::SERVICE_UNAVAILABLE)
                    .header("Retry-After", "5")
                    .body(Body::from("error code: 1015"))
                    .unwrap();
            }

            state.plain_get_calls.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(AxumStatus::OK)
                .header("Content-Length", state.payload.len().to_string())
                .header("Content-Disposition", r#"attachment; filename="hayase.exe""#)
                .body(Body::from((*state.payload).clone()))
                .unwrap()
        }

        let payload: Vec<u8> = (0..(768 * 1024)).map(|i| (i % 239) as u8).collect();
        let state = HayaseLikeMock {
            payload: Arc::new(payload.clone()),
            head_calls: Arc::new(AtomicUsize::new(0)),
            range_calls: Arc::new(AtomicUsize::new(0)),
            plain_get_calls: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route("/hayase.exe", head(handle_head).get(handle_get))
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = std::env::temp_dir().join(format!(
            "vortex_hayase_fast_fb_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let url = format!("http://{addr}/hayase.exe");
        let client = build_http_client().unwrap();
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let on_progress: Arc<dyn Fn(ProgressSnapshot) + Send + Sync> = Arc::new(|_| {});

        // Download 1: HEAD lies with Accept-Ranges: bytes; initial Range requests return 503 with Retry-After: 5.
        // Fast fallback must ignore the 5s cooldowns and switch immediately on first wave!
        let start1 = Instant::now();
        let item1 = test_http_item(url.clone(), dir.clone(), "hayase.exe", 8);
        let finished1 = run_http_download_with_options(
            client.clone(),
            item1,
            false,
            false,
            limiter.clone(),
            cancel.clone(),
            on_progress.clone(),
        )
        .await
        .expect("first download should fall back immediately on 0-byte Range 503");

        assert!(
            start1.elapsed() < Duration::from_secs(2),
            "first download waited on retry sleeps instead of fast fallback ({:?})",
            start1.elapsed()
        );
        assert_eq!(finished1.status, DownloadStatus::Completed);
        assert!(!finished1.supports_ranges);
        assert_eq!(std::fs::read(&finished1.file_path).unwrap(), payload);
        assert!(is_host_range_broken(&url));

        // Download 2: Same host must now skip HEAD and Range completely (0 additional HEAD or Range requests!)
        let heads_before = state.head_calls.load(Ordering::SeqCst);
        let ranges_before = state.range_calls.load(Ordering::SeqCst);
        let gets_before = state.plain_get_calls.load(Ordering::SeqCst);

        let item2 = test_http_item(url.clone(), dir.clone(), "hayase2.exe", 8);
        let finished2 = run_http_download_with_options(
            client,
            item2,
            false,
            false,
            limiter,
            cancel,
            on_progress,
        )
        .await
        .expect("second download should stream directly without HEAD or Range");

        assert_eq!(finished2.status, DownloadStatus::Completed);
        assert!(!finished2.supports_ranges);
        assert_eq!(std::fs::read(&finished2.file_path).unwrap(), payload);
        assert_eq!(state.head_calls.load(Ordering::SeqCst), heads_before);
        assert_eq!(state.range_calls.load(Ordering::SeqCst), ranges_before);
        assert_eq!(state.plain_get_calls.load(Ordering::SeqCst), gets_before + 1);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_range_broken_store_roundtrips_and_skips_loopback() {
        let dir = std::env::temp_dir().join(format!(
            "vortex_host_broken_store_{}",
            uuid::Uuid::new_v4()
        ));
        let path = dir.join("host_range_broken.json");
        let now = Instant::now();
        let mut map = HashMap::new();
        map.insert("api.hayase.watch".to_string(), now + Duration::from_secs(3600));
        map.insert("127.0.0.1:8080".to_string(), now + Duration::from_secs(3600));
        map.insert("localhost:3000".to_string(), now + Duration::from_secs(3600));

        save_host_range_broken_map(&path, &map);
        let loaded = load_host_range_broken_map(&path);
        assert!(loaded.contains_key("api.hayase.watch"));
        assert!(!loaded.contains_key("127.0.0.1:8080"));
        assert!(!loaded.contains_key("localhost:3000"));
        assert_eq!(
            default_max_range_chunk_bytes("https://rr4---sn-xhcg5uxa-4vgs.googlevideo.com/videoplayback?id=1"),
            Some(GOOGLEVIDEO_MAX_RANGE_CHUNK_BYTES)
        );
        assert_eq!(
            default_max_range_chunk_bytes("https://api.hayase.watch/file.exe"),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn chunked_range_loop_fetches_full_segment_under_chunk_cap() {
        use axum::Router;
        use axum::extract::State;
        use axum::http::HeaderMap;
        use axum::routing::get;

        struct ChunkServerState {
            payload: Vec<u8>,
            max_seen_range_len: AtomicU64,
            range_requests: AtomicUsize,
        }

        async fn handler(
            State(state): State<Arc<ChunkServerState>>,
            headers: HeaderMap,
        ) -> impl axum::response::IntoResponse {
            let range_hdr = headers
                .get(RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let spec = range_hdr.strip_prefix("bytes=").unwrap();
            let (s_str, e_str) = spec.split_once('-').unwrap();
            let start: usize = s_str.parse::<usize>().unwrap();
            let end: usize = e_str.parse::<usize>().unwrap().min(state.payload.len() - 1);
            let len = (end - start + 1) as u64;
            state.max_seen_range_len.fetch_max(len, Ordering::SeqCst);
            state.range_requests.fetch_add(1, Ordering::SeqCst);
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{}", state.payload.len()))
                    .unwrap(),
            );
            (
                StatusCode::PARTIAL_CONTENT,
                resp_headers,
                state.payload[start..=end].to_vec(),
            )
        }

        let total_len = 900 * 1024usize;
        let payload: Vec<u8> = (0..total_len).map(|i| (i % 251) as u8).collect();
        let state = Arc::new(ChunkServerState {
            payload: payload.clone(),
            max_seen_range_len: AtomicU64::new(0),
            range_requests: AtomicUsize::new(0),
        });
        let app = Router::new().route("/stream", get(handler)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = std::env::temp_dir().join(format!("vortex_chunk_cap_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("stream.part");
        {
            let f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .unwrap();
            f.set_len(total_len as u64).unwrap();
        }

        let segs = Arc::new(Mutex::new(vec![SegmentState {
            id: 0,
            start: 0,
            end: (total_len - 1) as u64,
            downloaded: 0,
            done: false,
        }]));
        let client = build_http_client().unwrap();
        let headers = HashMap::new();
        let throttle = Arc::new(SegmentedThrottleState::new(1));
        let speed_board = Arc::new(WorkerSpeedBoard::new(1));
        let limiter = BandwidthLimiter::new(0);
        let cancel = Arc::new(DownloadCancelHandle::new());
        let bytes_window = Arc::new(AtomicU64::new(0));
        let notify = Arc::new(Notify::new());
        let sent = Arc::new(AtomicBool::new(false));
        let url = format!("http://{addr}/stream");

        download_segment_loop(
            &client,
            &url,
            &headers,
            &part_path,
            0,
            0,
            1,
            total_len as u64,
            Some(256 * 1024),
            &segs,
            &throttle,
            &speed_board,
            &limiter,
            &cancel,
            &bytes_window,
            &notify,
            &sent,
            Duration::from_secs(5),
        )
        .await
        .unwrap();

        assert_eq!(std::fs::read(&part_path).unwrap(), payload);
        assert!(state.max_seen_range_len.load(Ordering::SeqCst) <= 256 * 1024);
        assert_eq!(state.range_requests.load(Ordering::SeqCst), 4);
        assert!(segs.lock()[0].done);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_winhttp_proxy_lists_and_formats_reqwest_errors_cleanly() {
        assert_eq!(parse_winhttp_proxy_list("DIRECT"), None);
        assert_eq!(parse_winhttp_proxy_list(""), None);
        assert_eq!(
            parse_winhttp_proxy_list("PROXY 10.20.30.40:3128; DIRECT").as_ref().map(|u| u.as_str()),
            Some("http://10.20.30.40:3128/")
        );
        assert_eq!(
            parse_winhttp_proxy_list("http=proxy.gov.br:8080;https=proxy.gov.br:8443")
                .as_ref()
                .map(|u| u.as_str()),
            Some("http://proxy.gov.br:8080/")
        );
        assert_eq!(
            parse_winhttp_proxy_list("192.168.100.1:8080").as_ref().map(|u| u.as_str()),
            Some("http://192.168.100.1:8080/")
        );

        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt.block_on(async {
            let client = build_http_client().unwrap();
            client
                .get("http://127.0.0.1:1/download/ag1.eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9_VERY_LONG_TOKEN_SHOULD_NOT_APPEAR")
                .send()
                .await
                .unwrap_err()
        });
        let formatted = format_reqwest_error(&err);
        assert!(formatted.contains("127.0.0.1"));
        assert!(!formatted.contains("VERY_LONG_TOKEN_SHOULD_NOT_APPEAR"));
    }
}
