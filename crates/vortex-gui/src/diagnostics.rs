use crate::taskbar::WindowThemeDiag;
use eframe::glow::HasContext as _;
use std::collections::VecDeque;
use std::path::Path;
use std::time::Instant;
use vortex_core::model::{ThemeConfig, UiStyle};
use vortex_core::state::SettingsIoDiag;

const MAX_TIMELINE_EVENTS: usize = 60;
const GITHUB_ISSUES_NEW_URL: &str = "https://github.com/Igniz608/DownloadManager/issues/new";

#[derive(Debug, Clone, Default)]
pub struct GlDiag {
    pub vendor: String,
    pub renderer: String,
    pub version: String,
}

#[derive(Debug, Clone, Default)]
pub struct WindowsEnvDiag {
    pub product_name: String,
    pub display_version: String,
    pub build_number: String,
    pub ubr: Option<u32>,
    pub apps_use_light_theme: Option<u32>,
    pub system_uses_light_theme: Option<u32>,
    pub enable_transparency: Option<u32>,
    pub personalize_color_prevalence: Option<u32>,
    pub dwm_color_prevalence: Option<u32>,
    pub dwm_composition_enabled: Option<bool>,
    pub high_contrast_enabled: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct DownloadsEngineDiag {
    pub total: usize,
    pub active: usize,
    pub queued: usize,
    pub paused: usize,
    pub completed: usize,
    pub failed: usize,
    pub http_count: usize,
    pub media_count: usize,
    pub torrent_count: usize,
    pub packages_count: usize,
    pub max_concurrent: usize,
    pub default_connections: usize,
    pub speed_limit_kbps: u64,
    pub download_dir_writable: bool,
    pub on_all_complete: String,
    pub recent_errors: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MediaAndExtractorDiag {
    pub yt_dlp_available: bool,
    pub ffmpeg_available: bool,
    pub ffprobe_available: bool,
    pub auto_extract: bool,
    pub extractors_detected: Vec<String>,
    pub recent_extraction_errors: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TorrentDiag {
    pub torrent_items: usize,
    pub seed_after_download: bool,
    pub max_seed_ratio: f32,
}

#[derive(Debug, Clone, Default)]
pub struct ExtensionIpcDiag {
    pub ipc_port: u16,
    pub bundled_extension_version: Option<String>,
    pub last_synced_extension_version: Option<String>,
    pub detected_browsers: Vec<String>,
    pub ext_log_tail: Vec<String>,
}

pub struct DiagnosticSnapshot<'a> {
    pub app_version: &'a str,
    pub language: &'a str,
    pub portable_mode: bool,
    pub app_data_dir: &'a Path,
    pub settings_path: &'a Path,
    pub settings_exists: bool,
    pub settings_bytes: Option<u64>,
    pub settings_dir_writable: bool,
    pub settings_io: &'a SettingsIoDiag,
    pub downloads: &'a DownloadsEngineDiag,
    pub media_extract: &'a MediaAndExtractorDiag,
    pub torrent: &'a TorrentDiag,
    pub extension_ipc: &'a ExtensionIpcDiag,
    pub boot_ui_style: UiStyle,
    pub settings_ui_style: UiStyle,
    pub active_ui_style: UiStyle,
    pub egui_theme: egui::Theme,
    pub theme: &'a ThemeConfig,
    pub reapply_frames_remaining: u8,
    pub pixels_per_point: f32,
    pub viewport_size: [f32; 2],
    pub window_diag: Option<&'a WindowThemeDiag>,
    pub windows_env: &'a WindowsEnvDiag,
    pub gl: &'a GlDiag,
    pub updater_log_tail: &'a [String],
    pub events: &'a VecDeque<String>,
}

pub struct DiagnosticsRecorder {
    started_at: Instant,
    pub gl: GlDiag,
    events: VecDeque<String>,
}

impl Default for DiagnosticsRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsRecorder {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            gl: GlDiag::default(),
            events: VecDeque::with_capacity(MAX_TIMELINE_EVENTS),
        }
    }

    pub fn record(&mut self, msg: impl AsRef<str>) {
        let elapsed = self.started_at.elapsed().as_secs_f32();
        let clean = anonymize_text(msg.as_ref());
        if self.events.len() >= MAX_TIMELINE_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(format!("[+{elapsed:06.2}s] {clean}"));
    }

    pub fn events(&self) -> &VecDeque<String> {
        &self.events
    }
}

pub fn collect_gl_info(gl: Option<&eframe::glow::Context>) -> GlDiag {
    let Some(gl) = gl else {
        return GlDiag {
            vendor: "unavailable".to_string(),
            renderer: "unavailable".to_string(),
            version: "unavailable".to_string(),
        };
    };
    unsafe {
        GlDiag {
            vendor: gl.get_parameter_string(eframe::glow::VENDOR),
            renderer: gl.get_parameter_string(eframe::glow::RENDERER),
            version: gl.get_parameter_string(eframe::glow::VERSION),
        }
    }
}

pub fn anonymize_text(input: &str) -> String {
    let mut out = input.to_string();

    let env_replacements = [
        ("APPDATA", "<APPDATA>"),
        ("LOCALAPPDATA", "<LOCALAPPDATA>"),
        ("USERPROFILE", "<USERPROFILE>"),
        ("HOME", "<HOME>"),
        ("TEMP", "<TEMP>"),
        ("TMP", "<TMP>"),
    ];
    for (var, placeholder) in env_replacements {
        if let Ok(val) = std::env::var(var) {
            if val.len() >= 3 {
                out = replace_case_insensitive(&out, &val, placeholder);
            }
        }
    }

    for (var, placeholder) in [
        ("USERNAME", "<USER>"),
        ("USER", "<USER>"),
        ("COMPUTERNAME", "<HOST>"),
        ("USERDOMAIN", "<DOMAIN>"),
    ] {
        if let Ok(val) = std::env::var(var) {
            if val.len() >= 2 {
                out = replace_case_insensitive(&out, &val, placeholder);
            }
        }
    }

    redact_user_home_segments(&out)
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let h_lower = haystack.to_ascii_lowercase();
    let n_lower = needle.to_ascii_lowercase();
    if h_lower.len() != haystack.len() || n_lower.len() != needle.len() {
        return haystack.replace(needle, replacement);
    }
    let mut result = String::with_capacity(haystack.len());
    let mut i = 0;
    while let Some(pos) = h_lower[i..].find(&n_lower) {
        let abs = i + pos;
        result.push_str(&haystack[i..abs]);
        result.push_str(replacement);
        i = abs + needle.len();
    }
    result.push_str(&haystack[i..]);
    result
}

fn redact_user_home_segments(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if lower.len() != input.len() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let matched = ["\\users\\", "/users/", "/home/"]
            .iter()
            .filter_map(|pat| lower[i..].find(pat).map(|p| (p, *pat)))
            .min_by_key(|(p, _)| *p);
        let Some((rel, pat)) = matched else {
            out.push_str(&input[i..]);
            break;
        };
        let pat_start = i + rel;
        let user_start = pat_start + pat.len();
        out.push_str(&input[i..user_start]);
        let rest = &input[user_start..];
        let seg_len = rest
            .find(['\\', '/', ' ', '"', '\'', '\r', '\n', ';', ')'])
            .unwrap_or(rest.len());
        if seg_len > 0 {
            out.push_str("<USER>");
            i = user_start + seg_len;
        } else {
            i = user_start;
        }
    }
    out
}

pub fn sanitize_diagnostic_error(raw: &str) -> String {
    let mut text = anonymize_text(raw);

    // Strip path/query/fragment from any http(s) URLs so tokens/filenames never leak
    for scheme in ["https://", "http://"] {
        let mut rebuilt = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(pos) = rest.to_ascii_lowercase().find(scheme) {
            rebuilt.push_str(&rest[..pos]);
            let after_scheme = &rest[pos + scheme.len()..];
            let url_end = after_scheme
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ']' | ','))
                .unwrap_or(after_scheme.len());
            let url_body = &after_scheme[..url_end];
            let host_end = url_body.find(['/', '?', '#']).unwrap_or(url_body.len());
            let host = &url_body[..host_end];
            rebuilt.push_str(scheme);
            rebuilt.push_str(host);
            if host_end < url_body.len() {
                rebuilt.push_str("/<redacted>");
            }
            rest = &after_scheme[url_end..];
        }
        rebuilt.push_str(rest);
        text = rebuilt;
    }

    // Redact Cookie / Authorization header values if present in error text
    for hdr in ["cookie:", "authorization:", "proxy-authorization:"] {
        if let Some(pos) = text.to_ascii_lowercase().find(hdr) {
            let prefix_end = pos + hdr.len();
            let tail = &text[prefix_end..];
            let end = tail.find(['\r', '\n', ';']).unwrap_or(tail.len());
            text = format!("{} <redacted>{}", &text[..prefix_end], &tail[end..]);
        }
    }

    let clean = text.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.len() > 220 {
        let mut end = 217;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &trimmed[..end])
    } else {
        trimmed.to_string()
    }
}

pub fn parse_extension_log_summary_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    max_events: usize,
) -> Vec<String> {
    let mut parsed = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let ts = v.get("ts").and_then(|x| x.as_str()).unwrap_or("?");
        let event = v.get("event").and_then(|x| x.as_str()).unwrap_or("?");
        let status = v
            .pointer("/res/status")
            .and_then(|x| x.as_u64())
            .map(|n| n.to_string())
            .or_else(|| {
                v.pointer("/res/ok")
                    .and_then(|x| x.as_bool())
                    .map(|b| if b { "ok".into() } else { "err".into() })
            });
        let delta_err = v
            .pointer("/delta/error/current")
            .and_then(|x| x.as_str())
            .map(sanitize_diagnostic_error);

        let mut summary = format!("{ts} {event}");
        if let Some(st) = status {
            summary.push_str(&format!(" status={st}"));
        }
        if let Some(err) = delta_err {
            summary.push_str(&format!(" err={err}"));
        }
        parsed.push(summary);
    }
    let start = parsed.len().saturating_sub(max_events);
    parsed[start..].to_vec()
}

pub fn read_extension_log_summary(max_events: usize) -> Vec<String> {
    let path = vortex_core::state::app_data_dir().join("extension-debug.log");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_extension_log_summary_lines(raw.lines(), max_events)
}

pub fn read_updater_log_tail(max_lines: usize) -> Vec<String> {
    let path = std::env::temp_dir().join("VortexDL-Update.log");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<String> = raw
        .lines()
        .map(anonymize_text)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].to_vec()
}

pub fn build_anonymous_report(s: &DiagnosticSnapshot<'_>) -> String {
    let mut out = String::with_capacity(3072);
    out.push_str("### VortexDL Anonymous Diagnostic Report\n\n");

    let proxy_http = std::env::var_os("HTTP_PROXY").is_some() || std::env::var_os("http_proxy").is_some();
    let proxy_https = std::env::var_os("HTTPS_PROXY").is_some() || std::env::var_os("https_proxy").is_some();

    out.push_str("#### 1. App, OS & Persistence\n");
    out.push_str(&format!(
        "- Version: `v{}` | OS: `{}/{}` | Portable: `{}` | Language: `{}`\n",
        s.app_version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        s.portable_mode,
        s.language
    ));
    out.push_str(&format!(
        "- App data dir: `{}` (writable: `{}`)\n",
        anonymize_text(&s.app_data_dir.to_string_lossy()),
        s.settings_dir_writable
    ));
    out.push_str(&format!(
        "- Settings file: `{}` (exists: `{}`, bytes: `{:?}`)\n",
        anonymize_text(&s.settings_path.to_string_lossy()),
        s.settings_exists,
        s.settings_bytes
    ));
    out.push_str(&format!(
        "- Settings IO: dir_kind=`{}`, portable_detected=`{}`, portable_writable=`{:?}`, load=`{}`, save=`{}`\n\n",
        s.settings_io.resolved_dir_kind,
        s.settings_io.portable_detected,
        s.settings_io.portable_writable,
        s.settings_io.last_load_outcome,
        s.settings_io.last_save_outcome
    ));

    out.push_str("#### 2. Downloads, Queue & Network\n");
    out.push_str(&format!(
        "- Queue: total=`{}`, active=`{}`, queued=`{}`, paused=`{}`, completed=`{}`, failed=`{}` (packages=`{}`)\n",
        s.downloads.total,
        s.downloads.active,
        s.downloads.queued,
        s.downloads.paused,
        s.downloads.completed,
        s.downloads.failed,
        s.downloads.packages_count
    ));
    out.push_str(&format!(
        "- Kinds: http=`{}`, media=`{}`, torrent=`{}` | Limits: max_concurrent=`{}`, connections=`{}`, speed_limit_kbps=`{}`\n",
        s.downloads.http_count,
        s.downloads.media_count,
        s.downloads.torrent_count,
        s.downloads.max_concurrent,
        s.downloads.default_connections,
        s.downloads.speed_limit_kbps
    ));
    out.push_str(&format!(
        "- Storage & Network: download_dir_writable=`{}`, on_all_complete=`{}`, env_proxy(http={}, https={})\n",
        s.downloads.download_dir_writable,
        s.downloads.on_all_complete,
        proxy_http,
        proxy_https
    ));
    if !s.downloads.recent_errors.is_empty() {
        out.push_str("- Recent download errors (sanitized):\n");
        for err in &s.downloads.recent_errors {
            out.push_str(&format!("  - `{err}`\n"));
        }
    }
    out.push('\n');

    out.push_str("#### 3. Media Tools, Extractors & Torrents\n");
    out.push_str(&format!(
        "- Media tools: yt-dlp=`{}`, ffmpeg=`{}`, ffprobe=`{}`\n",
        s.media_extract.yt_dlp_available,
        s.media_extract.ffmpeg_available,
        s.media_extract.ffprobe_available
    ));
    out.push_str(&format!(
        "- Extractors: auto_extract=`{}`, detected=`[{}]`\n",
        s.media_extract.auto_extract,
        s.media_extract.extractors_detected.join(", ")
    ));
    if !s.media_extract.recent_extraction_errors.is_empty() {
        out.push_str("- Recent extraction errors (sanitized):\n");
        for err in &s.media_extract.recent_extraction_errors {
            out.push_str(&format!("  - `{err}`\n"));
        }
    }
    out.push_str(&format!(
        "- Torrents: items=`{}`, seed_after_download=`{}`, max_seed_ratio=`{:.2}`\n\n",
        s.torrent.torrent_items, s.torrent.seed_after_download, s.torrent.max_seed_ratio
    ));

    out.push_str("#### 4. Browser Extension & IPC\n");
    out.push_str(&format!(
        "- IPC port: `{}` | Bundled ext: `{}` | Last synced ext: `{}`\n",
        s.extension_ipc.ipc_port,
        s.extension_ipc
            .bundled_extension_version
            .as_deref()
            .unwrap_or("unknown"),
        s.extension_ipc
            .last_synced_extension_version
            .as_deref()
            .unwrap_or("none")
    ));
    out.push_str(&format!(
        "- Browsers detected: `[{}]`\n",
        s.extension_ipc.detected_browsers.join(", ")
    ));
    if !s.extension_ipc.ext_log_tail.is_empty() {
        out.push_str("- Extension log summary (sanitized):\n```text\n");
        for line in &s.extension_ipc.ext_log_tail {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n");
    }
    out.push('\n');

    out.push_str("#### 5. Theme, UI Style & GPU/Window Telemetry\n");
    out.push_str(&format!(
        "- Styles: boot=`{:?}`, settings=`{:?}`, active_ctx=`{:?}`, egui_theme=`{:?}` | Preset: `{}`, dark=`{}`, radius=`{:.1}`, scale=`{:.2}`, reapply=`{}`\n",
        s.boot_ui_style,
        s.settings_ui_style,
        s.active_ui_style,
        s.egui_theme,
        s.theme.preset_id,
        s.theme.dark_mode,
        s.theme.corner_radius,
        s.theme.font_scale,
        s.reapply_frames_remaining
    ));
    out.push_str(&format!(
        "- Viewport: `{:.0}x{:.0}`, ppp=`{:.2}` | OpenGL: vendor=`{}`, renderer=`{}`, version=`{}`\n",
        s.viewport_size[0],
        s.viewport_size[1],
        s.pixels_per_point,
        s.gl.vendor,
        s.gl.renderer,
        s.gl.version
    ));
    if cfg!(windows) {
        out.push_str(&format!(
            "- Windows: `{}` `{}` (build `{}`, UBR `{:?}`), AppsLight=`{:?}`, Transparency=`{:?}`, DwmComp=`{:?}`, HighContrast=`{:?}`\n",
            s.windows_env.product_name,
            s.windows_env.display_version,
            s.windows_env.build_number,
            s.windows_env.ubr,
            s.windows_env.apps_use_light_theme,
            s.windows_env.enable_transparency,
            s.windows_env.dwm_composition_enabled,
            s.windows_env.high_contrast_enabled
        ));
    }
    if let Some(wd) = s.window_diag {
        out.push_str(&format!(
            "- Win32/DWM #{}: hwnd=`{}`, visible=`{}`, glass=`{}`, dark=`{}`, swp_ok=`{}`, redraw_ok=`{}`\n",
            wd.apply_count, wd.hwnd_found, wd.is_visible, wd.borderless_glass, wd.dark_mode, wd.set_window_pos_ok, wd.redraw_window_ok
        ));
    }
    out.push('\n');

    out.push_str("#### 6. Updater Log & Event Timeline\n");
    if !s.updater_log_tail.is_empty() {
        out.push_str("Updater log (tail):\n```text\n");
        for line in s.updater_log_tail {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n");
    }
    out.push_str("```text\n");
    let start = s.events.len().saturating_sub(35);
    for ev in s.events.iter().skip(start) {
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

pub fn build_github_issue_url(version: &str, report: &str) -> String {
    let title = format!("[Diagnostico v{version}] Relatorio de Bug");
    let full_body = format!(
        "**Área do problema:** (ex: Download / Rede / Extensão / Mídia / Extração / Torrent / Interface)\n**O que aconteceu:**\n<!-- Descreva brevemente o problema aqui -->\n\n---\n{report}"
    );
    let body = if full_body.len() > 3800 {
        let mut end = 3700;
        while end > 0 && !full_body.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n\n_(Relatorio resumido para caber na URL; o relatorio completo foi copiado para a area de transferencia.)_",
            &full_body[..end]
        )
    } else {
        full_body
    };

    url::Url::parse_with_params(
        GITHUB_ISSUES_NEW_URL,
        &[
            ("labels", "diagnostic"),
            ("title", title.as_str()),
            ("body", body.as_str()),
        ],
    )
    .map(|u| u.to_string())
    .unwrap_or_else(|_| GITHUB_ISSUES_NEW_URL.to_string())
}

#[cfg(windows)]
pub fn collect_windows_env_diag() -> WindowsEnvDiag {
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;

    #[repr(C)]
    struct HighContrastW {
        cb_size: u32,
        dw_flags: u32,
        lpsz_default_scheme: *mut u16,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hKey: isize,
            lpSubKey: *const u16,
            ulOptions: u32,
            samDesired: u32,
            phkResult: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hKey: isize,
            lpValueName: *const u16,
            lpReserved: *const u32,
            lpType: *mut u32,
            lpData: *mut u8,
            lpcbData: *mut u32,
        ) -> i32;
        fn RegCloseKey(hKey: isize) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            uiAction: u32,
            uiParam: u32,
            pvParam: *mut std::ffi::c_void,
            fWinIni: u32,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmIsCompositionEnabled(pfEnabled: *mut i32) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn reg_read_string(root: isize, subkey: &str, name: &str) -> Option<String> {
        let sk = to_wide(subkey);
        let vn = to_wide(name);
        let mut hkey = 0isize;
        unsafe {
            if RegOpenKeyExW(root, sk.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return None;
            }
            let mut ty = 0u32;
            let mut buf = [0u16; 256];
            let mut size = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr().cast(),
                &mut size,
            );
            let _ = RegCloseKey(hkey);
            if rc != 0 || ty != REG_SZ || size < 2 {
                return None;
            }
            let len = (size as usize / 2).min(buf.len());
            let slice = &buf[..len];
            let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            Some(String::from_utf16_lossy(&slice[..nul]))
        }
    }

    fn reg_read_dword(root: isize, subkey: &str, name: &str) -> Option<u32> {
        let sk = to_wide(subkey);
        let vn = to_wide(name);
        let mut hkey = 0isize;
        unsafe {
            if RegOpenKeyExW(root, sk.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return None;
            }
            let mut ty = 0u32;
            let mut val = 0u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            let rc = RegQueryValueExW(
                hkey,
                vn.as_ptr(),
                std::ptr::null(),
                &mut ty,
                (&mut val as *mut u32).cast(),
                &mut size,
            );
            let _ = RegCloseKey(hkey);
            if rc == 0 && ty == REG_DWORD {
                Some(val)
            } else {
                None
            }
        }
    }

    const NT_CV: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const PERSONALIZE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const DWM_KEY: &str = r"SOFTWARE\Microsoft\Windows\DWM";

    let mut dwm_enabled = 0i32;
    let dwm_composition_enabled =
        unsafe { (DwmIsCompositionEnabled(&mut dwm_enabled) == 0).then_some(dwm_enabled != 0) };

    let mut hc = HighContrastW {
        cb_size: std::mem::size_of::<HighContrastW>() as u32,
        dw_flags: 0,
        lpsz_default_scheme: std::ptr::null_mut(),
    };
    let high_contrast_enabled = unsafe {
        let ok = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cb_size,
            (&mut hc as *mut HighContrastW).cast(),
            0,
        );
        (ok != 0).then_some((hc.dw_flags & HCF_HIGHCONTRASTON) != 0)
    };

    WindowsEnvDiag {
        product_name: reg_read_string(HKEY_LOCAL_MACHINE, NT_CV, "ProductName")
            .unwrap_or_else(|| "Windows".to_string()),
        display_version: reg_read_string(HKEY_LOCAL_MACHINE, NT_CV, "DisplayVersion")
            .unwrap_or_default(),
        build_number: reg_read_string(HKEY_LOCAL_MACHINE, NT_CV, "CurrentBuildNumber")
            .unwrap_or_default(),
        ubr: reg_read_dword(HKEY_LOCAL_MACHINE, NT_CV, "UBR"),
        apps_use_light_theme: reg_read_dword(HKEY_CURRENT_USER, PERSONALIZE, "AppsUseLightTheme"),
        system_uses_light_theme: reg_read_dword(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            "SystemUsesLightTheme",
        ),
        enable_transparency: reg_read_dword(HKEY_CURRENT_USER, PERSONALIZE, "EnableTransparency"),
        personalize_color_prevalence: reg_read_dword(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            "ColorPrevalence",
        ),
        dwm_color_prevalence: reg_read_dword(HKEY_CURRENT_USER, DWM_KEY, "ColorPrevalence"),
        dwm_composition_enabled,
        high_contrast_enabled,
    }
}

#[cfg(not(windows))]
pub fn collect_windows_env_diag() -> WindowsEnvDiag {
    WindowsEnvDiag::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymize_text_strips_windows_and_linux_user_paths() {
        let sample = r"C:\Users\AliceSmith\AppData\Roaming\VortexDL\settings.json and /home/alice/Downloads/file.zip";
        let clean = anonymize_text(sample);
        assert!(!clean.contains("AliceSmith"), "cleaned: {clean}");
        assert!(!clean.contains("alice"), "cleaned: {clean}");
        assert!(clean.contains("<USER>"), "cleaned: {clean}");
    }

    #[test]
    fn sanitize_diagnostic_error_redacts_tokens_and_headers() {
        let raw = r"TLS error fetching https://secret.example.com/private/file.zip?jwt=TOPSECRET&sig=ABC Cookie: SID=12345; from C:\Users\Bob\Downloads";
        let clean = sanitize_diagnostic_error(raw);
        assert!(clean.contains("https://secret.example.com/<redacted>"), "clean: {clean}");
        assert!(!clean.contains("TOPSECRET"), "clean: {clean}");
        assert!(!clean.contains("12345"), "clean: {clean}");
        assert!(!clean.contains("Bob"), "clean: {clean}");
    }

    #[test]
    fn parse_extension_log_summary_lines_drops_urls_and_filenames() {
        let lines = [
            r#"{"event":"decide.sendToVortex","filename":"private_doc.pdf","finalUrl":"https://drive.google.com/secret?token=xyz","res":{"ok":true,"status":200},"ts":"2026-12-18T00:00:00Z"}"#,
            r#"{"event":"downloads.onChanged.cancelling","delta":{"error":{"current":"USER_CANCELED"}},"ts":"2026-12-18T00:00:01Z"}"#,
        ];
        let summary = parse_extension_log_summary_lines(lines.iter().copied(), 5);
        assert_eq!(summary.len(), 2);
        assert!(summary[0].contains("decide.sendToVortex status=200"));
        assert!(!summary[0].contains("private_doc.pdf"));
        assert!(!summary[0].contains("drive.google.com"));
        assert!(summary[1].contains("err=USER_CANCELED"));
    }

    #[test]
    fn build_anonymous_report_contains_required_sections_and_no_raw_user_path() {
        let theme = ThemeConfig::liquid_glass_dark();
        let io = SettingsIoDiag {
            last_load_outcome: "ok(bytes=123,attempt=1)".to_string(),
            last_save_outcome: "ok(bytes=123)".to_string(),
            portable_detected: false,
            portable_writable: None,
            resolved_dir_kind: "appdata".to_string(),
        };
        let downloads = DownloadsEngineDiag {
            total: 3,
            active: 1,
            failed: 1,
            http_count: 2,
            media_count: 1,
            max_concurrent: 4,
            default_connections: 8,
            download_dir_writable: true,
            on_all_complete: "None".to_string(),
            recent_errors: vec!["HTTP: 403 Forbidden".to_string()],
            ..DownloadsEngineDiag::default()
        };
        let media_extract = MediaAndExtractorDiag {
            yt_dlp_available: true,
            ffmpeg_available: true,
            ffprobe_available: true,
            auto_extract: true,
            extractors_detected: vec!["7-Zip".to_string()],
            recent_extraction_errors: Vec::new(),
        };
        let torrent = TorrentDiag {
            torrent_items: 0,
            seed_after_download: false,
            max_seed_ratio: 1.5,
        };
        let ext_ipc = ExtensionIpcDiag {
            ipc_port: 17654,
            bundled_extension_version: Some("1.0.2".to_string()),
            last_synced_extension_version: Some("1.0.2".to_string()),
            detected_browsers: vec!["Microsoft Edge".to_string()],
            ext_log_tail: vec!["2026-12-18T00:00:00Z decide.sendToVortex status=200".to_string()],
        };
        let env = WindowsEnvDiag {
            product_name: "Windows 11 Pro".to_string(),
            display_version: "24H2".to_string(),
            build_number: "26100".to_string(),
            ubr: Some(1234),
            apps_use_light_theme: Some(0),
            system_uses_light_theme: Some(0),
            enable_transparency: Some(1),
            personalize_color_prevalence: Some(0),
            dwm_color_prevalence: Some(0),
            dwm_composition_enabled: Some(true),
            high_contrast_enabled: Some(false),
        };
        let gl = GlDiag {
            vendor: "NVIDIA".to_string(),
            renderer: "RTX".to_string(),
            version: "4.6".to_string(),
        };
        let mut rec = DiagnosticsRecorder::new();
        rec.record(r"boot path C:\Users\TestPerson\AppData\Roaming\VortexDL");

        let report = build_anonymous_report(&DiagnosticSnapshot {
            app_version: "0.1.26",
            language: "pt-BR",
            portable_mode: false,
            app_data_dir: Path::new(r"C:\Users\TestPerson\AppData\Roaming\VortexDL"),
            settings_path: Path::new(r"C:\Users\TestPerson\AppData\Roaming\VortexDL\settings.json"),
            settings_exists: true,
            settings_bytes: Some(123),
            settings_dir_writable: true,
            settings_io: &io,
            downloads: &downloads,
            media_extract: &media_extract,
            torrent: &torrent,
            extension_ipc: &ext_ipc,
            boot_ui_style: UiStyle::LiquidGlass,
            settings_ui_style: UiStyle::LiquidGlass,
            active_ui_style: UiStyle::LiquidGlass,
            egui_theme: egui::Theme::Dark,
            theme: &theme,
            reapply_frames_remaining: 0,
            pixels_per_point: 1.0,
            viewport_size: [1200.0, 680.0],
            window_diag: None,
            windows_env: &env,
            gl: &gl,
            updater_log_tail: &[],
            events: rec.events(),
        });

        assert!(report.contains("1. App, OS & Persistence"));
        assert!(report.contains("2. Downloads, Queue & Network"));
        assert!(report.contains("3. Media Tools, Extractors & Torrents"));
        assert!(report.contains("4. Browser Extension & IPC"));
        assert!(report.contains("5. Theme, UI Style & GPU/Window Telemetry"));
        assert!(report.contains("6. Updater Log & Event Timeline"));
        assert!(!report.contains("TestPerson"), "report leaked user: {report}");
    }

    #[test]
    fn build_github_issue_url_is_valid_and_within_safe_length() {
        let huge = "x".repeat(6000);
        let url_str = build_github_issue_url("0.1.26", &huge);
        let parsed = url::Url::parse(&url_str).expect("valid GitHub issue URL");
        assert_eq!(parsed.host_str(), Some("github.com"));
        assert!(url_str.len() < 5500, "url too long: {}", url_str.len());
        assert!(url_str.contains("labels=diagnostic"));
        assert!(url_str.contains("Relatorio+de+Bug") || url_str.contains("Relatorio%20de%20Bug"));
    }
}
