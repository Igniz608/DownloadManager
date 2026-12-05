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

pub struct DiagnosticSnapshot<'a> {
    pub app_version: &'a str,
    pub portable_mode: bool,
    pub app_data_dir: &'a Path,
    pub settings_path: &'a Path,
    pub settings_exists: bool,
    pub settings_bytes: Option<u64>,
    pub settings_dir_writable: bool,
    pub settings_io: &'a SettingsIoDiag,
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
        ("COMPUTERNAME", "<HOST>"),
        ("USERDOMAIN", "<DOMAIN>"),
    ] {
        if let Ok(val) = std::env::var(var) {
            if val.len() >= 2 {
                out = replace_case_insensitive(&out, &val, placeholder);
            }
        }
    }

    redact_windows_users_segments(&out)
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

fn redact_windows_users_segments(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if lower.len() != input.len() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let matched = ["\\users\\", "/users/"]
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
    let mut out = String::with_capacity(2048);
    out.push_str("### VortexDL Anonymous Diagnostic Report\n\n");

    out.push_str("#### 1. App & Persistence\n");
    out.push_str(&format!("- Version: `v{}`\n", s.app_version));
    out.push_str(&format!("- Portable mode: `{}`\n", s.portable_mode));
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
        "- Settings IO diag: dir_kind=`{}`, portable_detected=`{}`, portable_writable=`{:?}`, load=`{}`, save=`{}`\n\n",
        s.settings_io.resolved_dir_kind,
        s.settings_io.portable_detected,
        s.settings_io.portable_writable,
        s.settings_io.last_load_outcome,
        s.settings_io.last_save_outcome
    ));

    out.push_str("#### 2. Theme & UI Style State\n");
    out.push_str(&format!(
        "- Styles: boot=`{:?}`, settings=`{:?}`, active_ctx=`{:?}`, egui_theme=`{:?}`\n",
        s.boot_ui_style, s.settings_ui_style, s.active_ui_style, s.egui_theme
    ));
    out.push_str(&format!(
        "- Theme preset: `{}`, dark_mode=`{}`, corner_radius=`{:.1}`, font_scale=`{:.2}`, reapply_frames=`{}`\n",
        s.theme.preset_id, s.theme.dark_mode, s.theme.corner_radius, s.theme.font_scale, s.reapply_frames_remaining
    ));
    out.push_str(&format!(
        "- Palette sample: bg_primary=`{:?}`, bg_secondary=`{:?}`, accent=`{:?}`\n",
        s.theme.bg_primary, s.theme.bg_secondary, s.theme.accent
    ));
    out.push_str(&format!(
        "- Viewport: size=`{:.0}x{:.0}`, pixels_per_point=`{:.2}`\n\n",
        s.viewport_size[0], s.viewport_size[1], s.pixels_per_point
    ));

    out.push_str("#### 3. Windows & GPU Environment\n");
    out.push_str(&format!(
        "- OS: `{}` `{}` (build `{}`, UBR `{:?}`)\n",
        s.windows_env.product_name,
        s.windows_env.display_version,
        s.windows_env.build_number,
        s.windows_env.ubr
    ));
    out.push_str(&format!(
        "- Personalize: AppsUseLightTheme=`{:?}`, SystemUsesLightTheme=`{:?}`, EnableTransparency=`{:?}`, ColorPrevalence=`{:?}`, DWMColorPrevalence=`{:?}`\n",
        s.windows_env.apps_use_light_theme,
        s.windows_env.system_uses_light_theme,
        s.windows_env.enable_transparency,
        s.windows_env.personalize_color_prevalence,
        s.windows_env.dwm_color_prevalence
    ));
    out.push_str(&format!(
        "- DWM & Accessibility: DwmComposition=`{:?}`, HighContrast=`{:?}`\n",
        s.windows_env.dwm_composition_enabled, s.windows_env.high_contrast_enabled
    ));
    out.push_str(&format!(
        "- OpenGL: vendor=`{}`, renderer=`{}`, version=`{}`\n\n",
        s.gl.vendor, s.gl.renderer, s.gl.version
    ));

    out.push_str("#### 4. Win32 / DWM Window Telemetry\n");
    if let Some(wd) = s.window_diag {
        out.push_str(&format!(
            "- Apply #{}: hwnd_found=`{}`, lookup=`{}`, visible=`{}`, borderless_glass=`{}`, dark_mode=`{}`\n",
            wd.apply_count, wd.hwnd_found, wd.lookup_method, wd.is_visible, wd.borderless_glass, wd.dark_mode
        ));
        out.push_str(&format!(
            "- Window flags: GWL_STYLE=`0x{:08X}`, GWL_EXSTYLE=`0x{:08X}`\n",
            wd.gwl_style, wd.gwl_exstyle
        ));
        out.push_str(&format!(
            "- DWM HRESULTs: dark20=`0x{:08X}`, dark19=`{:?}`, corner=`0x{:08X}`, caption=`{:?}`, text=`{:?}`, border=`0x{:08X}`, swp_ok=`{}`, redraw_ok=`{}`\n\n",
            wd.hr_dark_mode_20 as u32,
            wd.hr_dark_mode_19.map(|h| format!("0x{:08X}", h as u32)),
            wd.hr_corner_pref as u32,
            wd.hr_caption_color.map(|h| format!("0x{:08X}", h as u32)),
            wd.hr_text_color.map(|h| format!("0x{:08X}", h as u32)),
            wd.hr_border_color as u32,
            wd.set_window_pos_ok,
            wd.redraw_window_ok
        ));
    } else {
        out.push_str("- No Win32 DWM telemetry captured yet.\n\n");
    }

    if !s.updater_log_tail.is_empty() {
        out.push_str("#### 5. Updater Log (tail)\n```text\n");
        for line in s.updater_log_tail {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n\n");
    }

    out.push_str("#### 6. Event Timeline\n```text\n");
    let start = s.events.len().saturating_sub(40);
    for ev in s.events.iter().skip(start) {
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

pub fn build_github_issue_url(version: &str, report: &str) -> String {
    let title = format!("[Diagnostico v{version}] Tema/Interface");
    let body = if report.len() > 3800 {
        let mut end = 3700;
        while end > 0 && !report.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n\n_(Relatorio resumido para caber na URL; o relatorio completo foi copiado para a area de transferencia.)_",
            &report[..end]
        )
    } else {
        report.to_string()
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
    fn anonymize_text_strips_windows_user_paths_and_usernames() {
        let sample = r"C:\Users\AliceSmith\AppData\Roaming\VortexDL\settings.json and D:/Users/Bob/Downloads/file.zip";
        let clean = anonymize_text(sample);
        assert!(!clean.contains("AliceSmith"), "cleaned: {clean}");
        assert!(!clean.contains("Bob"), "cleaned: {clean}");
        assert!(clean.contains("<USER>"), "cleaned: {clean}");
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
            app_version: "0.1.17",
            portable_mode: false,
            app_data_dir: Path::new(r"C:\Users\TestPerson\AppData\Roaming\VortexDL"),
            settings_path: Path::new(r"C:\Users\TestPerson\AppData\Roaming\VortexDL\settings.json"),
            settings_exists: true,
            settings_bytes: Some(123),
            settings_dir_writable: true,
            settings_io: &io,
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

        assert!(report.contains("1. App & Persistence"));
        assert!(report.contains("2. Theme & UI Style State"));
        assert!(report.contains("3. Windows & GPU Environment"));
        assert!(report.contains("4. Win32 / DWM Window Telemetry"));
        assert!(report.contains("6. Event Timeline"));
        assert!(!report.contains("TestPerson"), "report leaked user: {report}");
    }

    #[test]
    fn build_github_issue_url_is_valid_and_within_safe_length() {
        let huge = "x".repeat(6000);
        let url_str = build_github_issue_url("0.1.17", &huge);
        let parsed = url::Url::parse(&url_str).expect("valid GitHub issue URL");
        assert_eq!(parsed.host_str(), Some("github.com"));
        assert!(url_str.len() < 5500, "url too long: {}", url_str.len());
        assert!(url_str.contains("labels=diagnostic"));
    }
}
