#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod diagnostics;
mod format;
mod glass;
mod i18n;
mod silicone;
mod taskbar;
mod theme;
#[cfg(windows)]
mod webview_resolver;

pub use app::{NavTab, TrayBadgeStatus, TrayControls, VortexApp};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;
use tray_icon::menu::{Menu, MenuItem};
use tray_icon::{Icon, TrayIconBuilder};
use vortex_core::ipc_server::{
    BrowserKind, bundled_extension_version, is_edge_store_extension_suppressed,
    open_browser_extensions_page, open_edge_store_listing, open_firefox_xpi_installer,
    register_browser_native_host_for, register_magnet_protocol_handler, resolve_extension_dir,
    resolve_firefox_xpi_path, should_trigger_firefox_xpi_migration, spawn_ipc_server,
    sync_registered_browser_extensions, unregister_browser_integration,
};
use vortex_core::manager::{DownloadManager, is_torrent_request};
use vortex_core::model::NewDownloadRequest;
use vortex_core::state::load_settings;

pub fn render_tray_icon_rgba(badge: TrayBadgeStatus) -> Vec<u8> {
    let size = 32u32;
    let mut rgba = include_bytes!("../assets/icon32.rgba").to_vec();

    let badge_rgb = match badge {
        TrayBadgeStatus::Idle => None,
        TrayBadgeStatus::Active => Some([250u8, 204, 21]),
        TrayBadgeStatus::Completed => Some([34u8, 197, 94]),
        TrayBadgeStatus::Error => Some([239u8, 68, 68]),
    };

    if let Some([br, bg, bb]) = badge_rgb {
        let cx = 24.5f32;
        let cy = 24.5f32;
        let outer_r = 6.6f32;
        let inner_r = 4.7f32;
        for y in 16..size {
            for x in 16..size {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist <= outer_r {
                    let idx = ((y * size + x) * 4) as usize;
                    if dist <= inner_r {
                        rgba[idx] = br;
                        rgba[idx + 1] = bg;
                        rgba[idx + 2] = bb;
                        rgba[idx + 3] = 255;
                    } else {
                        rgba[idx] = 18;
                        rgba[idx + 1] = 18;
                        rgba[idx + 2] = 28;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
    }

    rgba
}

pub fn make_tray_icon(badge: TrayBadgeStatus) -> Option<Icon> {
    Icon::from_rgba(render_tray_icon_rgba(badge), 32, 32).ok()
}

fn build_tray_icon() -> Option<TrayControls> {
    #[cfg(not(windows))]
    {
        return None;
    }
    #[cfg(windows)]
    {
        let icon = make_tray_icon(TrayBadgeStatus::Idle)?;
        let menu = Menu::new();
        let show_item = MenuItem::new("Abrir VortexDL", true, None);
        let pause_item = MenuItem::new("Pausar Tudo", true, None);
        let resume_item = MenuItem::new("Retomar Tudo", true, None);
        let quit_item = MenuItem::new("Sair", true, None);

        let show_id = show_item.id().clone();
        let pause_all_id = pause_item.id().clone();
        let resume_all_id = resume_item.id().clone();
        let quit_id = quit_item.id().clone();

        let _ = menu.append_items(&[&show_item, &pause_item, &resume_item, &quit_item]);
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("VortexDL — Download Manager")
            .with_icon(icon)
            .build()
            .ok()?;

        Some(TrayControls {
            tray,
            show_id,
            pause_all_id,
            resume_all_id,
            quit_id,
        })
    }
}

fn forward_arg_to_running_instance(port: u16, arg: &str) -> bool {
    let addr: std::net::SocketAddr = match format!("127.0.0.1:{port}").parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));

    let (path, body) = if is_torrent_request(arg, None) {
        (
            "/api/torrent",
            serde_json::json!({ "source": arg }).to_string(),
        )
    } else if arg.starts_with("http://") || arg.starts_with("https://") {
        (
            "/api/downloads",
            serde_json::json!({ "url": arg, "start_immediately": true }).to_string(),
        )
    } else {
        return false;
    };

    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(req.as_bytes()).is_err() || stream.write_all(body.as_bytes()).is_err() {
        return false;
    }
    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    resp.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .is_some_and(|code| (200..300).contains(&code))
}

fn handle_setup_cli_flags(cli_args: &[String]) -> (bool, Option<NavTab>, Option<String>) {
    let mut no_gui = false;
    let mut initial_tab: Option<NavTab> = None;
    let mut ext_status: Option<String> = None;

    let gui_name = if cfg!(windows) { "vortex-gui.exe" } else { "vortex-gui" };
    let host_name = if cfg!(windows) { "vortex-native-host.exe" } else { "vortex-native-host" };
    let gui_exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from(gui_name));
    let host_exe = gui_exe
        .parent()
        .map(|d| d.join(host_name))
        .unwrap_or_else(|| std::path::PathBuf::from(host_name));

    let mut did_setup_action = false;
    let mut messages: Vec<String> = Vec::new();

    for arg in cli_args {
        if arg == "--no-gui" {
            no_gui = true;
        } else if arg == "--uninstall-integration" {
            unregister_browser_integration();
            did_setup_action = true;
        } else if arg == "--setup-magnet" {
            if let Err(e) = register_magnet_protocol_handler(&gui_exe) {
                tracing::warn!("Falha ao registrar magnet:// via CLI: {e}");
            } else {
                messages.push("Links magnet:// associados".to_string());
            }
            did_setup_action = true;
        } else if let Some(spec) = arg.strip_prefix("--setup-browsers=") {
            let browsers = BrowserKind::parse_list(spec);
            if !browsers.is_empty() {
                match register_browser_native_host_for(&host_exe, None, Some(&browsers)) {
                    Ok(names) if !names.is_empty() => {
                        messages.push(format!("Native Host registrado para: {}", names.join(", ")));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("Falha ao registrar navegadores via CLI: {e}");
                    }
                }
            }
            did_setup_action = true;
        } else if let Some(spec) = arg.strip_prefix("--open-extension-setup=") {
            let browsers = BrowserKind::parse_list(spec);
            let includes_edge = browsers.contains(&BrowserKind::Edge);
            let includes_firefox = browsers.contains(&BrowserKind::Firefox);
            let firefox_has_xpi =
                includes_firefox && resolve_firefox_xpi_path(Some(&gui_exe)).is_some();
            let manual_browsers: Vec<BrowserKind> = browsers
                .iter()
                .copied()
                .filter(|k| *k != BrowserKind::Edge && !(*k == BrowserKind::Firefox && firefox_has_xpi))
                .collect();

            if !manual_browsers.is_empty() {
                if let Some(ext_dir) = resolve_extension_dir(Some(&gui_exe)) {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(ext_dir.to_string_lossy().to_string());
                    }
                }
            }
            let mut opened = Vec::new();
            for kind in manual_browsers {
                if open_browser_extensions_page(kind).is_ok() {
                    opened.push(kind.display_name());
                }
            }
            if includes_edge {
                if is_edge_store_extension_suppressed() {
                    let _ = open_edge_store_listing();
                    messages.push(
                        "Microsoft Edge: extensão havia sido removida deste perfil; página da Edge Add-ons Store aberta para instalar em 1 clique ('Obter')".to_string(),
                    );
                } else {
                    messages.push(
                        "Microsoft Edge configurado via Edge Add-ons Store (reinicie o Edge se estiver aberto)".to_string(),
                    );
                }
            }
            if firefox_has_xpi && open_firefox_xpi_installer(Some(&gui_exe)).is_ok() {
                messages.push(
                    "Mozilla Firefox: instalador 1-clique (.xpi assinado) aberto — clique em 'Adicionar'".to_string(),
                );
            }
            if !opened.is_empty() {
                messages.push(format!(
                    "Página de extensões aberta em: {} (caminho da pasta extension/ copiado)",
                    opened.join(", ")
                ));
            }
            initial_tab = Some(NavTab::Extension);
            did_setup_action = true;
        } else if let Some(tab) = arg.strip_prefix("--tab=") {
            match tab.trim().to_ascii_lowercase().as_str() {
                "extension" | "extensao" => initial_tab = Some(NavTab::Extension),
                "grabber" | "links" => initial_tab = Some(NavTab::LinkGrabber),
                "settings" | "config" => initial_tab = Some(NavTab::Settings),
                "torrents" => initial_tab = Some(NavTab::Torrents),
                "media" => initial_tab = Some(NavTab::Media),
                _ => {}
            }
        }
    }

    if !messages.is_empty() {
        ext_status = Some(messages.join(" • "));
    }
    let exit_immediately = no_gui || (did_setup_action && no_gui);
    (exit_immediately, initial_tab, ext_status)
}

fn main() -> eframe::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let mut cli_args: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();

    if let Some(parent_pid) = parse_wait_pid_arg(&mut cli_args) {
        wait_for_parent_pid(parent_pid);
    }

    #[cfg(windows)]
    if cli_args.first().is_some_and(|a| a == "--webview-resolver") {
        if let (Some(port_str), Some(initial_url)) = (cli_args.get(1), cli_args.get(2)) {
            if let Ok(port) = port_str.parse::<u16>() {
                webview_resolver::run_resolver_window(port, initial_url.clone());
                return Ok(());
            }
        }
        return Ok(());
    }

    let (exit_immediately, initial_tab, initial_ext_status) = handle_setup_cli_flags(&cli_args);
    if exit_immediately {
        return Ok(());
    }

    #[cfg(windows)]
    let _running_mutex = create_running_instance_mutex();

    if !cli_args.is_empty() {
        let port = load_settings().ipc_port;
        let forwarded_any = cli_args
            .iter()
            .fold(false, |acc, arg| forward_arg_to_running_instance(port, arg) || acc);
        if forwarded_any {
            return Ok(());
        }
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to create Tokio runtime");

    let manager: Arc<DownloadManager> = {
        let _guard = runtime.enter();
        let mgr = DownloadManager::new(runtime.handle().clone());
        let port = mgr.settings.read().ipc_port;
        spawn_ipc_server(mgr.clone(), port);
        mgr
    };

    if let Ok(gui_exe) = std::env::current_exe() {
        if let Some(bundled_ver) = bundled_extension_version(Some(&gui_exe)) {
            let prev_ver = manager.settings.read().last_synced_extension_version.clone();
            if prev_ver.as_deref() != Some(bundled_ver.as_str()) {
                let synced = sync_registered_browser_extensions(&gui_exe).unwrap_or_default();
                manager.settings.write().last_synced_extension_version = Some(bundled_ver.clone());
                let _ = manager.save_current_settings();

                let firefox_synced = synced
                    .iter()
                    .any(|s| s.to_ascii_lowercase().contains("firefox"));
                let triggered_xpi = if firefox_synced
                    && should_trigger_firefox_xpi_migration(prev_ver.as_deref(), &bundled_ver)
                    && resolve_firefox_xpi_path(Some(&gui_exe)).is_some()
                {
                    open_firefox_xpi_installer(Some(&gui_exe)).is_ok()
                } else {
                    false
                };

                if prev_ver.is_some() && !synced.is_empty() {
                    if triggered_xpi {
                        manager.push_notice(format!(
                            "Extensão VortexDL v{bundled_ver} sincronizada ({}). Confirme 'Adicionar' no Firefox/Zen para ativar o auto-update.",
                            synced.join(", ")
                        ));
                    } else {
                        manager.push_notice(format!(
                            "Extensão VortexDL v{bundled_ver} sincronizada automaticamente ({}).",
                            synced.join(", ")
                        ));
                    }
                }
            }
        }
    }

    let mut opened_torrent = false;
    for arg in &cli_args {
        if is_torrent_request(arg, None) {
            let dir = manager.default_torrent_dir();
            let _ = manager.add_torrent_async(arg, dir);
            opened_torrent = true;
        } else if arg.starts_with("http://") || arg.starts_with("https://") {
            let _ = manager.add_http_download(NewDownloadRequest {
                url: arg.clone(),
                filename: None,
                save_dir: None,
                connections: None,
                headers: HashMap::new(),
                checksum: None,
                auto_extract: None,
                extractor_override: None,
                extract_password: None,
                start_immediately: Some(true),
            });
        }
    }

    let tray = build_tray_icon();
    let boot_ui_style = manager.settings.read().ui_style;

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 680.0])
            .with_min_inner_size([440.0, 340.0])
            .with_icon(egui::IconData {
                rgba: include_bytes!("../assets/icon64.rgba").to_vec(),
                width: 64,
                height: 64,
            })
            .with_decorations(!boot_ui_style.is_frameless())
            .with_title("VortexDL — Next-Gen Rust Download Manager"),
        ..Default::default()
    };

    let rt_handle = runtime.handle().clone();
    eframe::run_native(
        "VortexDL",
        native_options,
        Box::new(move |cc| {
            let mut app = VortexApp::new(cc, manager, rt_handle, tray, boot_ui_style);
            if let Some(tab) = initial_tab {
                app.set_active_tab(tab);
            } else if opened_torrent {
                app.set_active_tab(NavTab::Torrents);
            }
            if let Some(status) = initial_ext_status {
                app.set_ext_reg_status(status);
            }
            Ok(Box::new(app))
        }),
    )
}

fn parse_wait_pid_arg(args: &mut Vec<String>) -> Option<u32> {
    let idx = args.iter().position(|a| a.starts_with("--wait-pid="))?;
    let flag = args.remove(idx);
    flag.strip_prefix("--wait-pid=")?.parse::<u32>().ok()
}

#[cfg(windows)]
fn wait_for_parent_pid(pid: u32) {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe extern "system" {
        fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut std::ffi::c_void;
        fn WaitForSingleObject(hHandle: *mut std::ffi::c_void, dwMilliseconds: u32) -> u32;
        fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
    }
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let _ = WaitForSingleObject(handle, 8000);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn wait_for_parent_pid(_pid: u32) {}

#[cfg(windows)]
struct RunningInstanceMutex(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for RunningInstanceMutex {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe extern "system" {
                fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn create_running_instance_mutex() -> RunningInstanceMutex {
    unsafe extern "system" {
        fn CreateMutexW(
            lpMutexAttributes: *const std::ffi::c_void,
            bInitialOwner: i32,
            lpName: *const u16,
        ) -> *mut std::ffi::c_void;
    }
    let name: Vec<u16> = "Local\\VortexDLRunningMutex\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    RunningInstanceMutex(handle)
}

#[cfg(test)]
mod tests {
    use super::parse_wait_pid_arg;

    #[test]
    fn parse_wait_pid_arg_extracts_and_removes_flag() {
        let mut args = vec![
            "--tab=settings".to_string(),
            "--wait-pid=4242".to_string(),
            "https://example.com".to_string(),
        ];
        assert_eq!(parse_wait_pid_arg(&mut args), Some(4242));
        assert_eq!(args, vec!["--tab=settings", "https://example.com"]);
        assert_eq!(parse_wait_pid_arg(&mut args), None);
    }
}
