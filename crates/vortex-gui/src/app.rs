use crate::format::{format_bytes, format_duration, format_eta, format_speed};
use crate::i18n::{
    ResolvedLang, detect_system_language, language_option_label, language_short_code,
    resolve_language, tr, tr_category, tr_on_all_complete, tr_priority, tr_status,
};
use crate::theme::{apply_theme_with_style, from_c32, to_c32};
use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, Vec2,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{MenuEvent, MenuId};
use tray_icon::{MouseButton, TrayIcon, TrayIconEvent};
use uuid::Uuid;
use vortex_core::ipc_server::{
    BrowserKind, DEFAULT_CHROME_EXTENSION_ID, DetectedBrowser, EDGE_STORE_EXTENSION_ID,
    FIREFOX_EXTENSION_ID, detect_installed_browsers, is_edge_store_extension_registered,
    is_edge_store_extension_suppressed, is_magnet_protocol_registered,
    open_browser_extensions_page, open_edge_store_listing, open_firefox_xpi_installer,
    register_browser_native_host_for, register_magnet_protocol_handler, resolve_extension_dir,
    resolve_firefox_xpi_path,
};
use vortex_core::state::is_portable_mode;
use vortex_core::manager::{DownloadManager, ManagerSnapshot, default_torrent_dir_from_settings};
use vortex_core::media_engine::plan_video_compression;
use vortex_core::model::{
    AppLanguage, CloseToTrayMode, CompressionJobSnapshot, DownloadId, DownloadItem, DownloadKind,
    DownloadStatus, ExtractorKind, ExtractorProfile, FileCategory, MAX_DOWNLOAD_PRIORITY,
    MIN_DOWNLOAD_PRIORITY, MediaProbeResult, NewDownloadRequest, NewMediaRequest,
    OnAllCompleteAction, PackageId, ThemeConfig, UiStyle, VideoCompressionCodec,
    VideoCompressionLevel, VideoProbeInfo,
};
use vortex_core::package_grabber::extract_urls_from_text;
use vortex_core::updater::{
    ReleaseUpdateInfo, UpdateLaunchOutcome, check_for_updates, current_app_version,
    download_and_launch_update,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostActionPoll {
    Idle,
    StartedCountdown,
    CountingDown(u64),
    Execute(OnAllCompleteAction),
}

#[derive(Debug, Clone, Default)]
struct PostDownloadActionState {
    action: OnAllCompleteAction,
    seen_in_progress: bool,
    baseline_finished: usize,
    countdown_deadline: Option<Instant>,
}

impl PostDownloadActionState {
    fn set_action(&mut self, action: OnAllCompleteAction, in_progress: usize, finished: usize) {
        self.action = action;
        self.countdown_deadline = None;
        self.seen_in_progress = in_progress > 0;
        self.baseline_finished = finished;
    }

    fn cancel(&mut self) {
        self.action = OnAllCompleteAction::None;
        self.seen_in_progress = false;
        self.countdown_deadline = None;
    }

    fn poll(&mut self, in_progress: usize, finished: usize, now: Instant) -> PostActionPoll {
        if self.action == OnAllCompleteAction::None {
            return PostActionPoll::Idle;
        }
        if let Some(deadline) = self.countdown_deadline {
            if in_progress > 0 {
                self.countdown_deadline = None;
                self.seen_in_progress = true;
                self.baseline_finished = finished;
                return PostActionPoll::Idle;
            }
            if now >= deadline {
                let act = self.action;
                self.cancel();
                return PostActionPoll::Execute(act);
            }
            let remaining = deadline.saturating_duration_since(now).as_secs() + 1;
            return PostActionPoll::CountingDown(remaining);
        }
        if in_progress > 0 {
            self.seen_in_progress = true;
            return PostActionPoll::Idle;
        }
        if self.seen_in_progress && finished > self.baseline_finished {
            self.countdown_deadline = Some(now + Duration::from_secs(30));
            return PostActionPoll::StartedCountdown;
        }
        PostActionPoll::Idle
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    All,
    Active,
    Completed,
    Packages,
    Media,
    Torrents,
    LinkGrabber,
    Extractors,
    Extension,
    Themes,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayBadgeStatus {
    Idle,
    Active,
    Completed,
    Error,
}

pub struct TrayControls {
    pub tray: TrayIcon,
    pub show_id: MenuId,
    pub pause_all_id: MenuId,
    pub resume_all_id: MenuId,
    pub quit_id: MenuId,
}

#[derive(Debug, Clone)]
enum PasswordEditTarget {
    Download {
        id: DownloadId,
        name: String,
        is_finished: bool,
    },
    Package {
        id: PackageId,
        name: String,
        all_finished: bool,
    },
}

#[derive(Debug, Clone)]
struct DeleteDownloadEntry {
    id: DownloadId,
    filename: String,
    file_path: PathBuf,
    save_dir: PathBuf,
    is_torrent_dir: bool,
    torrent_file_count: usize,
    is_active: bool,
}

#[derive(Debug, Clone)]
struct DeletePackageEntry {
    id: PackageId,
    name: String,
    save_dir: PathBuf,
    part_count: usize,
}

#[derive(Debug, Clone)]
enum DeleteConfirmTarget {
    Download(DeleteDownloadEntry),
    Downloads(Vec<DeleteDownloadEntry>),
    Package(DeletePackageEntry),
    Packages(Vec<DeletePackageEntry>),
}

#[derive(Debug, Clone)]
enum AppUpdateStatus {
    Idle,
    Checking,
    UpToDate(ReleaseUpdateInfo),
    Available(ReleaseUpdateInfo),
    Downloading {
        info: ReleaseUpdateInfo,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    ReadyToRestart,
    Error(String),
}

struct PendingAutoDownload {
    save_dir: PathBuf,
    auto_extract: bool,
    extractor_id: String,
    password: Option<String>,
    delete_archives: bool,
    target_ids: HashSet<Uuid>,
}

pub struct VortexApp {
    manager: Arc<DownloadManager>,
    runtime: tokio::runtime::Handle,
    tray: Option<TrayControls>,
    active_tab: NavTab,
    search_query: String,
    category_filter: Option<FileCategory>,
    selected_id: Option<Uuid>,
    selected_downloads: HashSet<DownloadId>,
    selected_packages: HashSet<PackageId>,
    expanded_packages: HashSet<Uuid>,

    // Clipboard monitor
    last_clipboard: String,
    last_clipboard_check: Instant,
    clipboard_banner_url: Option<String>,

    // Add HTTP Download modal
    show_new_http_modal: bool,
    focus_new_http_url: bool,
    new_http_url: String,
    new_http_filename: String,
    new_http_dir: String,
    new_http_connections: usize,
    new_http_referer: String,
    new_http_cookie: String,
    new_http_checksum: String,
    new_http_auto_extract: bool,
    new_http_extractor_id: String,
    new_http_password: String,

    // Add Torrent modal
    show_new_torrent_modal: bool,
    new_torrent_source: String,
    new_torrent_dir: String,

    // LinkGrabber state
    grabber_input: String,
    grabber_save_dir: String,
    grabber_auto_extract: bool,
    grabber_extractor_id: String,
    grabber_password: String,
    grabber_delete_archives: bool,
    pending_auto_download: Option<PendingAutoDownload>,

    // Media / Video state
    media_url: String,
    media_save_dir: String,
    media_audio_only: bool,
    media_embed_subs: bool,
    media_probing: Arc<parking_lot::Mutex<bool>>,
    media_probe_result: Arc<parking_lot::Mutex<Option<Result<MediaProbeResult, String>>>>,

    // Video compression modal state
    show_video_compress_modal: bool,
    compress_source_path: String,
    compress_source_download_id: Option<DownloadId>,
    compress_probing: Arc<parking_lot::Mutex<bool>>,
    compress_probe_result: Arc<parking_lot::Mutex<Option<Result<VideoProbeInfo, String>>>>,
    compress_target_ratio: f32,
    compress_codec: VideoCompressionCodec,
    compress_auto_downscale: bool,
    compress_replace_original: bool,
    compress_error: Option<String>,

    // Custom Extractor plugin form
    new_ext_name: String,
    new_ext_exe: String,
    new_ext_args: String,
    new_ext_pw_arg: String,
    new_password_entry: String,

    // Native Messaging registration
    chrome_ext_id_input: String,
    ext_reg_status: Option<String>,
    detected_browsers: Vec<DetectedBrowser>,
    selected_browsers: HashSet<BrowserKind>,

    // Custom Theme save
    custom_theme_name: String,

    // Extraction password prompt & quick password setter
    pw_modal_id: Option<Uuid>,
    pw_modal_input: String,
    pw_modal_save_to_list: bool,
    pw_modal_focus: bool,
    pw_modal_show_chars: bool,
    pw_edit_target: Option<PasswordEditTarget>,
    pw_edit_input: String,
    pw_edit_focus: bool,
    pw_edit_show_chars: bool,
    delete_confirm_target: Option<DeleteConfirmTarget>,
    update_status: Arc<Mutex<AppUpdateStatus>>,
    show_update_modal: bool,

    last_applied_theme_hash: u64,
    last_applied_window_theme_hash: u64,
    window_theme_reapply_frames: u8,
    boot_ui_style: UiStyle,
    last_api_card_height: f32,
    did_initial_viewport_clamp: bool,
    webview_child: Option<std::process::Child>,
    quit_requested: bool,
    tray_menu_events: Arc<Mutex<Vec<MenuEvent>>>,
    tray_icon_events: Arc<Mutex<Vec<TrayIconEvent>>>,
    last_tray_badge: TrayBadgeStatus,
    last_tray_counts: Option<(usize, usize, usize)>,
    taskbar_progress: crate::taskbar::TaskbarProgressController,
    diagnostics: crate::diagnostics::DiagnosticsRecorder,
    diagnostic_preview_cache: String,
    sidebar_collapsed: bool,
    post_complete: PostDownloadActionState,
    active_context_menu: Option<DownloadContextMenuState>,
}

struct DownloadContextMenuState {
    id: DownloadId,
    pos: Pos2,
    entered: bool,
}

impl VortexApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        manager: Arc<DownloadManager>,
        runtime: tokio::runtime::Handle,
        tray: Option<TrayControls>,
        boot_ui_style: UiStyle,
    ) -> Self {
        let settings = manager.settings.read().clone();
        crate::silicone::register_icon_font(&cc.egui_ctx);
        apply_theme_with_style(&cc.egui_ctx, &settings.theme, settings.ui_style);

        let repaint_ctx = cc.egui_ctx.clone();
        manager.set_repaint_callback(move || {
            repaint_ctx.request_repaint();
        });

        let tray_menu_events = Arc::new(Mutex::new(Vec::new()));
        let tray_icon_events = Arc::new(Mutex::new(Vec::new()));
        if tray.is_some() {
            let menu_q = Arc::clone(&tray_menu_events);
            let menu_ctx = cc.egui_ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |ev| {
                menu_q.lock().push(ev);
                menu_ctx.request_repaint();
            })));
            let icon_q = Arc::clone(&tray_icon_events);
            let icon_ctx = cc.egui_ctx.clone();
            TrayIconEvent::set_event_handler(Some(move |ev| {
                icon_q.lock().push(ev);
                icon_ctx.request_repaint();
            }));
        }

        let detected_browsers = detect_installed_browsers();
        let selected_browsers: HashSet<BrowserKind> =
            detected_browsers.iter().map(|b| b.kind).collect();

        let mut diagnostics = crate::diagnostics::DiagnosticsRecorder::new();
        diagnostics.gl = crate::diagnostics::collect_gl_info(cc.gl.as_deref());
        diagnostics.record(format!(
            "boot style={:?} settings_style={:?} preset={} dark={} gl={}",
            boot_ui_style,
            settings.ui_style,
            settings.theme.preset_id,
            settings.theme.dark_mode,
            diagnostics.gl.renderer
        ));

        Self {
            manager,
            runtime,
            tray,
            active_tab: NavTab::All,
            search_query: String::new(),
            category_filter: None,
            selected_id: None,
            selected_downloads: HashSet::new(),
            selected_packages: HashSet::new(),
            expanded_packages: HashSet::new(),
            last_clipboard: String::new(),
            last_clipboard_check: Instant::now(),
            clipboard_banner_url: None,
            show_new_http_modal: false,
            focus_new_http_url: false,
            new_http_url: String::new(),
            new_http_filename: String::new(),
            new_http_dir: settings.default_download_dir.to_string_lossy().to_string(),
            new_http_connections: settings.default_connections,
            new_http_referer: String::new(),
            new_http_cookie: String::new(),
            new_http_checksum: String::new(),
            new_http_auto_extract: settings.auto_extract_archives,
            new_http_extractor_id: settings.default_extractor_id.clone(),
            new_http_password: String::new(),
            show_new_torrent_modal: false,
            new_torrent_source: String::new(),
            new_torrent_dir: default_torrent_dir_from_settings(&settings)
                .to_string_lossy()
                .to_string(),
            grabber_input: String::new(),
            grabber_save_dir: settings.default_download_dir.to_string_lossy().to_string(),
            grabber_auto_extract: true,
            grabber_extractor_id: settings.default_extractor_id.clone(),
            grabber_password: String::new(),
            grabber_delete_archives: settings.delete_archives_after_extract,
            pending_auto_download: None,
            media_url: String::new(),
            media_save_dir: settings.default_download_dir.to_string_lossy().to_string(),
            media_audio_only: false,
            media_embed_subs: false,
            media_probing: Arc::new(parking_lot::Mutex::new(false)),
            media_probe_result: Arc::new(parking_lot::Mutex::new(None)),
            show_video_compress_modal: false,
            compress_source_path: String::new(),
            compress_source_download_id: None,
            compress_probing: Arc::new(parking_lot::Mutex::new(false)),
            compress_probe_result: Arc::new(parking_lot::Mutex::new(None)),
            compress_target_ratio: VideoCompressionLevel::Level2Balanced.target_ratio(),
            compress_codec: VideoCompressionCodec::Hevc,
            compress_auto_downscale: true,
            compress_replace_original: false,
            compress_error: None,
            new_ext_name: String::new(),
            new_ext_exe: String::new(),
            new_ext_args: "x -y -o\"{dest}\" \"{archive}\"".into(),
            new_ext_pw_arg: "-p{password}".into(),
            new_password_entry: String::new(),
            chrome_ext_id_input: DEFAULT_CHROME_EXTENSION_ID.to_string(),
            ext_reg_status: None,
            detected_browsers,
            selected_browsers,
            custom_theme_name: "Meu Tema".into(),
            pw_modal_id: None,
            pw_modal_input: String::new(),
            pw_modal_save_to_list: false,
            pw_modal_focus: false,
            pw_modal_show_chars: false,
            pw_edit_target: None,
            pw_edit_input: String::new(),
            pw_edit_focus: false,
            pw_edit_show_chars: false,
            delete_confirm_target: None,
            update_status: Arc::new(Mutex::new(AppUpdateStatus::Idle)),
            show_update_modal: false,
            last_applied_theme_hash: 0,
            last_applied_window_theme_hash: 0,
            window_theme_reapply_frames: 5,
            boot_ui_style,
            last_api_card_height: 96.0,
            did_initial_viewport_clamp: false,
            sidebar_collapsed: false,
            webview_child: None,
            quit_requested: false,
            tray_menu_events,
            tray_icon_events,
            last_tray_badge: TrayBadgeStatus::Idle,
            last_tray_counts: None,
            taskbar_progress: crate::taskbar::TaskbarProgressController::new(),
            diagnostics,
            diagnostic_preview_cache: String::new(),
            post_complete: PostDownloadActionState::default(),
            active_context_menu: None,
        }
    }

    fn launch_browser_resolver(&mut self, urls: Vec<String>) {
        let Some(first_url) = self.manager.queue_browser_resolutions(urls) else {
            return;
        };
        #[cfg(windows)]
        {
            if self.manager.settings.read().use_embedded_webview {
                if let Some(ref mut child) = self.webview_child {
                    if let Ok(None) = child.try_wait() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    self.webview_child = None;
                }
                let port = self.manager.settings.read().ipc_port;
                if let Ok(exe) = std::env::current_exe() {
                    if let Ok(child) = std::process::Command::new(exe)
                        .arg("--webview-resolver")
                        .arg(port.to_string())
                        .arg(&first_url)
                        .spawn()
                    {
                        self.webview_child = Some(child);
                        return;
                    }
                }
            }
        }
        let _ = open::that(&first_url);
    }

    fn poll_pending_auto_download(&mut self) {
        #[cfg(windows)]
        {
            if let Some(ref mut child) = self.webview_child {
                if let Ok(Some(_)) = child.try_wait() {
                    self.webview_child = None;
                    if self.manager.is_browser_resolution_active() {
                        self.manager.cancel_browser_resolution_queue();
                        if self.pending_auto_download.take().is_some() {
                            self.manager.push_notice(
                                "Resolução cancelada — janela fechada antes de concluir.",
                            );
                        }
                        return;
                    }
                }
            }
        }

        let Some(ref pending) = self.pending_auto_download else {
            return;
        };
        if self.manager.is_browser_resolution_active() {
            return;
        }
        {
            let g = self.manager.grabbed_links.read();
            if g.iter()
                .any(|l| pending.target_ids.contains(&l.id) && l.probing)
            {
                return;
            }
        }

        let Some(pending) = self.pending_auto_download.take() else {
            return;
        };
        let remaining_selected = {
            let mut g = self.manager.grabbed_links.write();
            let mut count = 0usize;
            for link in g.iter_mut() {
                if !pending.target_ids.contains(&link.id) {
                    continue;
                }
                if link.online == Some(false) {
                    link.selected = false;
                } else if link.selected {
                    count += 1;
                }
            }
            count
        };

        if remaining_selected > 0 {
            self.manager.enqueue_selected_grabbed(
                Some(pending.save_dir),
                pending.auto_extract,
                Some(pending.extractor_id),
                pending.password,
                pending.delete_archives,
            );
            self.active_tab = NavTab::Packages;
        } else {
            self.manager
                .push_notice("Nenhum link foi resolvido para iniciar o download.");
        }
    }

    pub fn set_active_tab(&mut self, tab: NavTab) {
        self.active_tab = tab;
    }

    pub fn set_ext_reg_status(&mut self, status: String) {
        self.ext_reg_status = Some(status);
    }

    fn restore_main_window(ctx: &egui::Context) {
        tracing::debug!("restore_main_window triggered");
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(440.0, 340.0)));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
        #[cfg(windows)]
        bring_main_window_to_front();
    }

    fn enforce_viewport_min_size(&self, ctx: &egui::Context) {
        let (vp, any_down) = ctx.input(|i| (i.viewport().clone(), i.pointer.any_down()));
        if any_down {
            return;
        }
        if let Some(target) = compute_min_viewport_recovery(
            vp.inner_rect,
            vp.maximized == Some(true),
            vp.fullscreen == Some(true),
            vp.minimized == Some(true),
        ) {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(440.0, 340.0)));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
        }
    }

    fn tray_counts(&self) -> (usize, usize, usize) {
        let dls = self.manager.downloads.read();
        let active = dls
            .iter()
            .filter(|d| d.status.is_active() || d.status == DownloadStatus::Queued)
            .count();
        let completed = dls
            .iter()
            .filter(|d| matches!(d.status, DownloadStatus::Completed | DownloadStatus::Seeding))
            .count();
        let failed = dls
            .iter()
            .filter(|d| matches!(d.status, DownloadStatus::Failed(_)))
            .count();
        (active, completed, failed)
    }

    fn sync_tray_badge(&mut self) {
        let counts = self.tray_counts();
        if self.last_tray_counts == Some(counts) {
            return;
        }
        self.last_tray_counts = Some(counts);
        let (active, completed, failed) = counts;
        let badge = tray_badge_status_from_counts(active, completed, failed);
        let Some(ref tray) = self.tray else {
            return;
        };
        if badge != self.last_tray_badge {
            if let Some(icon) = crate::make_tray_icon(badge) {
                let _ = tray.tray.set_icon(Some(icon));
            }
            self.last_tray_badge = badge;
        }
        let tooltip = tray_tooltip_from_counts(active, completed, failed);
        let _ = tray.tray.set_tooltip(Some(tooltip));
    }

    fn sync_taskbar_progress(&mut self) {
        let progress = {
            let dls = self.manager.downloads.read();
            crate::taskbar::compute_taskbar_progress(&dls)
        };
        self.taskbar_progress.update(progress);
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        let Some(ref tray) = self.tray else {
            return;
        };
        let menu_events: Vec<MenuEvent> = self.tray_menu_events.lock().drain(..).collect();
        for event in menu_events {
            if event.id == tray.show_id {
                tracing::debug!("Tray menu Abrir VortexDL clicked");
                Self::restore_main_window(ctx);
            } else if event.id == tray.pause_all_id {
                self.manager.pause_all();
            } else if event.id == tray.resume_all_id {
                self.manager.resume_all();
            } else if event.id == tray.quit_id {
                self.quit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let icon_events: Vec<TrayIconEvent> = self.tray_icon_events.lock().drain(..).collect();
        for event in icon_events {
            if matches!(
                event,
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                tracing::debug!("Tray icon double-clicked");
                Self::restore_main_window(ctx);
            }
        }
    }

    fn check_clipboard(&mut self) {
        if !self.manager.settings.read().clipboard_monitor {
            return;
        }
        if self.last_clipboard_check.elapsed() < Duration::from_millis(900) {
            return;
        }
        self.last_clipboard_check = Instant::now();
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(text) = cb.get_text() {
                if text != self.last_clipboard {
                    let is_initial = self.last_clipboard.is_empty();
                    self.last_clipboard = text.clone();
                    if !is_initial {
                        let urls = extract_urls_from_text(&text);
                        if urls.len() == 1 && text.trim().len() < 512 {
                            self.clipboard_banner_url = Some(urls[0].clone());
                        } else if urls.len() > 1 {
                            self.clipboard_banner_url = Some(format!("BATCH:{} links", urls.len()));
                        }
                    }
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path();
            let s = path.to_string_lossy().to_string();
            if s.to_lowercase().ends_with(".torrent") {
                let dir = self.manager.default_torrent_dir();
                let _ = self.manager.add_torrent_async(&s, dir);
                self.active_tab = NavTab::Torrents;
            } else if let Ok(content) = std::fs::read_to_string(path) {
                let urls = extract_urls_from_text(&content);
                if !urls.is_empty() {
                    self.manager.probe_urls_into_grabber(urls, HashMap::new());
                    self.active_tab = NavTab::LinkGrabber;
                }
            }
        }
    }

    fn clamp_initial_viewport_if_needed(&mut self, ctx: &egui::Context) {
        if self.did_initial_viewport_clamp {
            return;
        }
        let vp = ctx.input(|i| i.viewport().clone());
        let maximized = vp.maximized == Some(true);
        let fullscreen = vp.fullscreen == Some(true);
        let minimized = vp.minimized == Some(true);
        if maximized || fullscreen {
            self.did_initial_viewport_clamp = true;
            return;
        }
        let (Some(monitor_size), Some(inner_rect)) = (vp.monitor_size, vp.inner_rect) else {
            return;
        };
        if inner_rect.width() <= 1.0 || inner_rect.height() <= 1.0 {
            return;
        }
        self.did_initial_viewport_clamp = true;
        let action = compute_initial_viewport_clamp(
            monitor_size,
            inner_rect,
            vp.outer_rect,
            maximized,
            fullscreen,
            minimized,
        );
        if let Some(size) = action.inner_size {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        if let Some(pos) = action.outer_position {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
    }

    fn lang(&self) -> ResolvedLang {
        resolve_language(self.manager.settings.read().language)
    }

    fn persist_settings_or_notify(&mut self) {
        if let Err(e) = self.manager.save_current_settings() {
            tracing::error!("Falha ao salvar configurações: {e}");
            self.diagnostics.record(format!("save_settings error: {e}"));
            self.manager.push_notice(format!(
                "Aviso: não foi possível salvar configurações ({e})."
            ));
        } else {
            let io = vortex_core::state::last_settings_io_diag();
            self.diagnostics
                .record(format!("save_settings ok: {}", io.last_save_outcome));
        }
    }

    fn switch_ui_style(&mut self, ctx: &egui::Context, new_style: UiStyle) {
        let prev_style = self.manager.settings.read().ui_style;
        let active_preset = {
            let mut s = self.manager.settings.write();
            s.ui_style = new_style;
            s.theme.preset_id.clone()
        };
        self.diagnostics.record(format!(
            "switch_ui_style {:?} -> {:?} preset={}",
            prev_style, new_style, active_preset
        ));
        self.persist_settings_or_notify();
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(
            !new_style.is_frameless(),
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(440.0, 340.0)));
        self.boot_ui_style = new_style;
        self.last_applied_theme_hash = 0;
        self.last_applied_window_theme_hash = 0;
        self.window_theme_reapply_frames = 6;
        self.sync_theme(ctx);
        ctx.request_repaint();
    }

    fn apply_theme_preset(&mut self, ctx: &egui::Context, preset: ThemeConfig) {
        let cur_style = self.manager.settings.read().ui_style;
        self.diagnostics.record(format!(
            "preset_selected id={} dark={} style={:?}",
            preset.preset_id, preset.dark_mode, cur_style
        ));
        self.manager.settings.write().theme = preset;
        self.persist_settings_or_notify();
        self.window_theme_reapply_frames = self.window_theme_reapply_frames.max(4);
        self.sync_theme(ctx);
        ctx.request_repaint();
    }

    fn restart_application(&mut self, ctx: &egui::Context) {
        self.diagnostics.record("restart_application requested");
        self.persist_settings_or_notify();
        self.manager.persist_on_exit();
        if let Ok(exe) = std::env::current_exe() {
            let pid = std::process::id();
            let _ = std::process::Command::new(exe)
                .arg(format!("--wait-pid={pid}"))
                .spawn();
        }
        self.quit_requested = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let (theme, ui_style) = {
            let s = self.manager.settings.read();
            (s.theme.clone(), s.ui_style)
        };
        let bytes = serde_json::to_vec(&theme).unwrap_or_default();
        let mut h = 14695981039346656037u64;
        for b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        h ^= match ui_style {
            UiStyle::Classic => 1u64,
            UiStyle::LiquidGlass => 2u64,
            UiStyle::SoftSilicone => 3u64,
            UiStyle::SoftSilicone2 => 4u64,
        };
        h = h.wrapping_mul(1099511628211);
        let expected_egui_theme = if theme.dark_mode {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        let drifted = ctx.theme() != expected_egui_theme
            || crate::glass::active_ui_style(ctx) != ui_style;
        if h != self.last_applied_theme_hash || drifted {
            self.diagnostics.record(format!(
                "apply_theme_with_style style={:?} preset={} dark={} drifted={}",
                ui_style, theme.preset_id, theme.dark_mode, drifted
            ));
            apply_theme_with_style(ctx, &theme, ui_style);
            self.last_applied_theme_hash = h;
            self.window_theme_reapply_frames = self.window_theme_reapply_frames.max(4);
        }
        let borderless_glass = self.boot_ui_style.is_frameless();
        if h != self.last_applied_window_theme_hash || self.window_theme_reapply_frames > 0 {
            let applied = crate::taskbar::apply_main_window_theme(&theme, borderless_glass);
            if h != self.last_applied_window_theme_hash {
                if let Some(wd) = crate::taskbar::last_window_theme_diag() {
                    self.diagnostics.record(format!(
                        "dwm_apply visible={} method={} hr20=0x{:08X} cap={:?} swp={} redraw={}",
                        wd.is_visible,
                        wd.lookup_method,
                        wd.hr_dark_mode_20 as u32,
                        wd.hr_caption_color.map(|x| format!("0x{:08X}", x as u32)),
                        wd.set_window_pos_ok,
                        wd.redraw_window_ok
                    ));
                }
            }
            if applied {
                self.last_applied_window_theme_hash = h;
                self.window_theme_reapply_frames =
                    self.window_theme_reapply_frames.saturating_sub(1);
            }
        }
    }

    fn build_diagnostic_report(&self, ctx: &egui::Context) -> String {
        let settings = self.manager.settings.read().clone();
        let snap = self.manager.snapshot();
        let data_dir = vortex_core::state::app_data_dir();
        let settings_file = vortex_core::state::settings_path();
        let settings_meta = std::fs::metadata(&settings_file).ok();
        let settings_io = vortex_core::state::last_settings_io_diag();
        let window_diag = crate::taskbar::last_window_theme_diag();
        let windows_env = crate::diagnostics::collect_windows_env_diag();
        let updater_tail = crate::diagnostics::read_updater_log_tail(10);
        let vp = ctx.content_rect();

        let mut downloads_diag = crate::diagnostics::DownloadsEngineDiag {
            total: snap.downloads.len(),
            packages_count: snap.packages.len(),
            max_concurrent: settings.max_concurrent_downloads,
            default_connections: settings.default_connections,
            speed_limit_kbps: settings.speed_limit_kbps,
            download_dir_writable: vortex_core::state::is_dir_writable(&settings.default_download_dir),
            on_all_complete: format!("{:?}", self.post_complete.action),
            ..Default::default()
        };
        let mut recent_extraction_errors = Vec::new();
        for item in &snap.downloads {
            match item.kind {
                vortex_core::model::DownloadKind::Http => downloads_diag.http_count += 1,
                vortex_core::model::DownloadKind::Media => downloads_diag.media_count += 1,
                vortex_core::model::DownloadKind::Torrent => downloads_diag.torrent_count += 1,
            }
            match &item.status {
                DownloadStatus::Probing
                | DownloadStatus::Downloading
                | DownloadStatus::Merging
                | DownloadStatus::Extracting
                | DownloadStatus::Seeding => downloads_diag.active += 1,
                DownloadStatus::Queued => downloads_diag.queued += 1,
                DownloadStatus::Paused => downloads_diag.paused += 1,
                DownloadStatus::Completed => downloads_diag.completed += 1,
                DownloadStatus::Failed(err_msg) => {
                    downloads_diag.failed += 1;
                    if downloads_diag.recent_errors.len() < 6 {
                        let kind_lbl = match item.kind {
                            vortex_core::model::DownloadKind::Http => "HTTP",
                            vortex_core::model::DownloadKind::Media => "Media",
                            vortex_core::model::DownloadKind::Torrent => "Torrent",
                        };
                        let raw = item.error.as_deref().unwrap_or(err_msg);
                        downloads_diag.recent_errors.push(format!(
                            "{kind_lbl}: {}",
                            crate::diagnostics::sanitize_diagnostic_error(raw)
                        ));
                    }
                }
            }
            if let Some(ref ext_st) = item.extraction_status {
                let low = ext_st.to_ascii_lowercase();
                if (low.contains("erro") || low.contains("falh") || low.contains("bloqueado"))
                    && recent_extraction_errors.len() < 4
                {
                    recent_extraction_errors.push(crate::diagnostics::sanitize_diagnostic_error(ext_st));
                }
            }
        }

        let ffprobe_available = snap.media_tools.ffmpeg_path.as_ref().is_some_and(|p| {
            let probe_name = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };
            std::path::Path::new(p).with_file_name(probe_name).is_file()
        });
        let media_extract = crate::diagnostics::MediaAndExtractorDiag {
            yt_dlp_available: snap.media_tools.yt_dlp_path.is_some(),
            ffmpeg_available: snap.media_tools.ffmpeg_path.is_some(),
            ffprobe_available,
            auto_extract: settings.auto_extract_archives,
            extractors_detected: settings
                .extractors
                .iter()
                .filter(|e| e.detected && e.enabled)
                .map(|e| e.name.clone())
                .collect(),
            recent_extraction_errors,
        };

        let torrent_diag = crate::diagnostics::TorrentDiag {
            torrent_items: downloads_diag.torrent_count,
            seed_after_download: settings.torrent_seed_after_complete,
            max_seed_ratio: settings.torrent_max_ratio,
        };

        let exe_hint = std::env::current_exe().ok();
        let ext_ipc = crate::diagnostics::ExtensionIpcDiag {
            ipc_port: settings.ipc_port,
            bundled_extension_version: vortex_core::ipc_server::bundled_extension_version(
                exe_hint.as_deref(),
            ),
            last_synced_extension_version: settings.last_synced_extension_version.clone(),
            detected_browsers: vortex_core::ipc_server::detect_installed_browsers()
                .into_iter()
                .map(|b| b.kind.display_name().to_string())
                .collect(),
            ext_log_tail: crate::diagnostics::read_extension_log_summary(8),
        };

        let lang_str = format!("{:?}", settings.language);

        crate::diagnostics::build_anonymous_report(&crate::diagnostics::DiagnosticSnapshot {
            app_version: current_app_version(),
            language: &lang_str,
            portable_mode: is_portable_mode(),
            app_data_dir: &data_dir,
            settings_path: &settings_file,
            settings_exists: settings_meta.is_some(),
            settings_bytes: settings_meta.map(|m| m.len()),
            settings_dir_writable: vortex_core::state::is_dir_writable(&data_dir),
            settings_io: &settings_io,
            downloads: &downloads_diag,
            media_extract: &media_extract,
            torrent: &torrent_diag,
            extension_ipc: &ext_ipc,
            boot_ui_style: self.boot_ui_style,
            settings_ui_style: settings.ui_style,
            active_ui_style: crate::glass::active_ui_style(ctx),
            egui_theme: ctx.theme(),
            theme: &settings.theme,
            reapply_frames_remaining: self.window_theme_reapply_frames,
            pixels_per_point: ctx.pixels_per_point(),
            viewport_size: [vp.width(), vp.height()],
            window_diag: window_diag.as_ref(),
            windows_env: &windows_env,
            gl: &self.diagnostics.gl,
            updater_log_tail: &updater_tail,
            events: self.diagnostics.events(),
        })
    }

    fn copy_diagnostic_report(&mut self, ctx: &egui::Context) {
        let report = self.build_diagnostic_report(ctx);
        self.diagnostic_preview_cache = report.clone();
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(report);
            self.manager
                .push_notice("Relatório de diagnóstico anônimo copiado para a área de transferência.");
        } else {
            self.manager
                .push_notice("Não foi possível acessar a área de transferência — use 'Salvar Log (.txt)'.");
        }
    }

    fn save_diagnostic_report(&mut self, ctx: &egui::Context) {
        let report = self.build_diagnostic_report(ctx);
        self.diagnostic_preview_cache = report.clone();
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&format!("vortexdl-diagnostico-v{}.txt", current_app_version()))
            .add_filter("Texto / Markdown", &["txt", "md"])
            .save_file()
        {
            match std::fs::write(&path, report) {
                Ok(()) => self
                    .manager
                    .push_notice("Relatório de diagnóstico anônimo salvo com sucesso."),
                Err(e) => self
                    .manager
                    .push_notice(format!("Falha ao salvar diagnóstico: {e}")),
            }
        }
    }

    fn send_diagnostic_to_github(&mut self, ctx: &egui::Context) {
        let report = self.build_diagnostic_report(ctx);
        self.diagnostic_preview_cache = report.clone();
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(&report);
        }
        let issue_url =
            crate::diagnostics::build_github_issue_url(current_app_version(), &report);
        match open::that(&issue_url) {
            Ok(()) => self.manager.push_notice(
                "Issue anônima aberta no GitHub (relatório completo também copiado para a área de transferência).",
            ),
            Err(e) => self.manager.push_notice(format!(
                "Não foi possível abrir o navegador ({e}); relatório copiado para a área de transferência."
            )),
        }
    }
}

impl Drop for VortexApp {
    fn drop(&mut self) {
        if let Some(ref mut child) = self.webview_child {
            if let Ok(None) = child.try_wait() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl eframe::App for VortexApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_theme(ctx);
        self.handle_tray_events(ctx);
        self.poll_pending_auto_download();
        self.sync_tray_badge();
        self.sync_taskbar_progress();
        self.poll_post_download_action(ctx);

        if matches!(*self.update_status.lock(), AppUpdateStatus::ReadyToRestart) && !self.quit_requested {
            self.quit_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.manager.take_focus_grabber_request() {
            self.active_tab = NavTab::LinkGrabber;
            Self::restore_main_window(ctx);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_requested && self.tray.is_some()
        {
            let close_mode = self.manager.settings.read().close_to_tray;
            let (active_count, _, _) = self.tray_counts();
            if should_minimize_to_tray(close_mode, active_count > 0) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }

        let (active_count, _, _) = self.tray_counts();
        let repaint_ms = if active_count > 0
            || self.pending_auto_download.is_some()
            || self.manager.is_browser_resolution_active()
            || self.post_complete.countdown_deadline.is_some()
        {
            100
        } else {
            500
        };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.clamp_initial_viewport_if_needed(&ctx);
        self.enforce_viewport_min_size(&ctx);
        self.sync_theme(&ctx);
        self.check_clipboard();
        self.handle_dropped_files(&ctx);

        let snap = self.manager.snapshot();
        let (theme, ui_style) = {
            let s = self.manager.settings.read();
            (s.theme.clone(), s.ui_style)
        };
        let on_resize_edge = if self.boot_ui_style.is_frameless() {
            crate::glass::handle_frameless_window_resize(&ctx)
        } else {
            false
        };
        let _ = on_resize_edge;
        if ui_style == UiStyle::LiquidGlass {
            crate::glass::paint_ambient_backdrop(
                &ctx.layer_painter(egui::LayerId::background()),
                ctx.content_rect(),
                &theme,
            );
        }

        let top_bar_h = self.render_top_bar(ui, &snap, &theme, ui_style);
        self.render_sidebar(ui, &snap, &theme, ui_style, top_bar_h);

        let central_fill = match ui_style {
            UiStyle::LiquidGlass => Color32::TRANSPARENT,
            UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
                crate::silicone::SiliconePalette::from_theme_and_style(&theme, ui_style).bg
            }
            UiStyle::Classic => to_c32(theme.bg_primary),
        };
        let central_margin = if ui_style.is_modern() {
            Margin::symmetric(12, 10)
        } else {
            Margin::same(16)
        };

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(central_fill)
                    .inner_margin(central_margin),
            )
            .show(ui, |ui| {
                crate::silicone::paint_theme_texture(ui.ctx(), ui.painter(), ui.max_rect(), &theme);
                self.render_clipboard_banner(ui, &theme);
                self.render_notices_bar(ui, &snap, &theme);

                match self.active_tab {
                    NavTab::All
                    | NavTab::Active
                    | NavTab::Completed
                    | NavTab::Torrents => {
                        self.render_downloads_view(ui, &snap, &theme);
                    }
                    NavTab::Packages => self.render_packages_view(ui, &snap, &theme),
                    NavTab::Media => self.render_media_view(ui, &snap, &theme),
                    NavTab::LinkGrabber => self.render_link_grabber_view(ui, &snap, &theme),
                    NavTab::Extractors => self.render_extractors_view(ui, &theme),
                    NavTab::Extension => self.render_extension_view(ui, &theme),
                    NavTab::Themes => self.render_themes_view(ui, &theme),
                    NavTab::Settings => self.render_settings_view(ui, &theme),
                }
            });

        self.render_new_http_modal(&ctx, &theme);
        self.render_new_torrent_modal(&ctx, &theme);
        self.render_password_prompt_modal(&ctx, &snap, &theme);
        self.render_set_password_modal(&ctx, &theme);
        self.render_delete_confirm_modal(&ctx, &theme);
        self.render_video_compress_modal(&ctx, &snap, &theme);
        self.render_update_modal(&ctx, &theme);
        self.render_post_complete_modal(&ctx, &theme);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.manager.persist_on_exit();
    }
}

impl VortexApp {
    fn open_video_compress_modal(
        &mut self,
        path: Option<PathBuf>,
        download_id: Option<DownloadId>,
    ) {
        self.show_video_compress_modal = true;
        self.compress_source_download_id = download_id;
        self.compress_error = None;
        self.compress_replace_original = false;
        if let Some(p) = path {
            self.compress_source_path = p.to_string_lossy().to_string();
            self.trigger_video_probe(p);
        } else {
            self.compress_source_path.clear();
            *self.compress_probe_result.lock() = None;
            *self.compress_probing.lock() = false;
        }
    }

    fn trigger_video_probe(&mut self, path: PathBuf) {
        *self.compress_probing.lock() = true;
        *self.compress_probe_result.lock() = None;
        self.compress_error = None;
        let mgr = self.manager.clone();
        let probing = self.compress_probing.clone();
        let res_slot = self.compress_probe_result.clone();
        self.runtime.spawn(async move {
            let res = mgr
                .probe_video_for_compression(&path)
                .await
                .map_err(|e| e.to_string());
            *res_slot.lock() = Some(res);
            *probing.lock() = false;
            mgr.request_ui_repaint();
        });
    }

    fn render_top_bar(
        &mut self,
        ui: &mut egui::Ui,
        snap: &ManagerSnapshot,
        theme: &ThemeConfig,
        ui_style: UiStyle,
    ) -> f32 {
        let lang = self.lang();
        let is_glass = ui_style == UiStyle::LiquidGlass;
        let is_silicone = ui_style.is_silicone();
        let is_modern = ui_style.is_modern();
        let outer_frame = if is_modern {
            Frame::new()
                .fill(if is_silicone {
                    crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style).bg
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(Stroke::NONE)
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 10,
                    bottom: 4,
                })
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .inner_margin(Margin::symmetric(14, 9))
        };

        let top_resp = egui::Panel::top("top_bar")
            .frame(outer_frame)
            .show(ui, |ui| {
                crate::silicone::paint_theme_texture(ui.ctx(), ui.painter(), ui.max_rect(), theme);
                if is_modern {
                    crate::glass::floating_panel_frame_for_style(
                        theme,
                        ui_style,
                        Margin::symmetric(14, if is_silicone { 8 } else { 9 }),
                        18,
                    )
                    .show(
                        ui,
                        |ui| {
                            let mut do_restart = false;
                            let needs_restart = ui_style != self.boot_ui_style;
                            let frameless = self.boot_ui_style.is_frameless();
                            let avail_w = ui.available_width();
                            let viewport_h = ui.ctx().content_rect().height();
                            let inline_dropdowns = avail_w >= 1420.0 && !is_glass;
                            let show_second_row =
                                !inline_dropdowns && !(viewport_h > 1.0 && viewport_h < 420.0);

                            // Row 1: actions on the left (wrapped within bounded width),
                            // restart + vector window controls pinned top-right
                            let right_w = crate::glass::glass_header_right_width(
                                frameless,
                                needs_restart,
                                ui.spacing().item_spacing.x,
                                theme.font_scale,
                            );
                            let (_, _, _, drag_resp) = crate::glass::glass_header_row(
                                ui,
                                right_w,
                                frameless,
                                |ui| {
                                    self.render_top_bar_left(ui, theme, ui_style);
                                    if inline_dropdowns {
                                        ui.add_space(6.0);
                                        self.render_top_bar_dropdowns(ui, theme);
                                    }
                                },
                                |ui| {
                                    if frameless {
                                        let is_max = ui
                                            .ctx()
                                            .input(|i| i.viewport().maximized.unwrap_or(false));
                                        let close_hover = to_c32(theme.error);
                                        let neutral_hover = to_c32(theme.bg_hover);
                                        let neutral_fg = to_c32(theme.text_primary);
                                        let max_kind = if is_max {
                                            crate::glass::WindowControlKind::Restore
                                        } else {
                                            crate::glass::WindowControlKind::Maximize
                                        };
                                        if is_silicone {
                                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                                            if crate::silicone::silicone_window_control_btn(
                                                ui,
                                                &pal,
                                                crate::glass::WindowControlKind::Close,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                            }
                                            if crate::silicone::silicone_window_control_btn(
                                                ui,
                                                &pal,
                                                max_kind,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(
                                                    egui::ViewportCommand::Maximized(!is_max),
                                                );
                                            }
                                            if crate::silicone::silicone_window_control_btn(
                                                ui,
                                                &pal,
                                                crate::glass::WindowControlKind::Minimize,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(
                                                    egui::ViewportCommand::Minimized(true),
                                                );
                                            }
                                        } else {
                                            if crate::glass::glass_window_control_btn(
                                                ui,
                                                crate::glass::WindowControlKind::Close,
                                                close_hover,
                                                Color32::WHITE,
                                                theme,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                            }
                                            if crate::glass::glass_window_control_btn(
                                                ui,
                                                max_kind,
                                                neutral_hover,
                                                neutral_fg,
                                                theme,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(
                                                    egui::ViewportCommand::Maximized(!is_max),
                                                );
                                            }
                                            if crate::glass::glass_window_control_btn(
                                                ui,
                                                crate::glass::WindowControlKind::Minimize,
                                                neutral_hover,
                                                neutral_fg,
                                                theme,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().send_viewport_cmd(
                                                    egui::ViewportCommand::Minimized(true),
                                                );
                                            }
                                        }
                                        ui.add_space(4.0);
                                    }
                                    if needs_restart
                                        && accent_button(ui, tr(lang, "Reiniciar"), theme)
                                            .on_hover_text("Reinicia o VortexDL para aplicar a moldura da janela")
                                            .clicked()
                                    {
                                        do_restart = true;
                                    }
                                },
                            );

                            if let Some(drag_resp) = drag_resp {
                                let on_edge = ui
                                    .ctx()
                                    .input(|i| i.pointer.hover_pos())
                                    .is_some_and(|p| {
                                        let r = ui.ctx().content_rect();
                                        p.x <= r.left() + 7.0
                                            || p.x >= r.right() - 7.0
                                            || p.y <= r.top() + 7.0
                                            || p.y >= r.bottom() - 7.0
                                    });
                                if !on_edge && drag_resp.drag_started_by(egui::PointerButton::Primary) {
                                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                                }
                                if drag_resp.double_clicked() {
                                    let is_max = ui
                                        .ctx()
                                        .input(|i| i.viewport().maximized.unwrap_or(false));
                                    ui.ctx().send_viewport_cmd(
                                        egui::ViewportCommand::Maximized(!is_max),
                                    );
                                }
                            }

                            if show_second_row {
                                ui.add_space(if is_silicone { 4.0 } else { 5.0 });
                                // Row 2: left-to-right utility bar (speed + non-shifting dropdowns)
                                ui.horizontal_wrapped(|ui| {
                                    if is_glass {
                                        draw_speed_monitor_pill(
                                            ui,
                                            snap.total_download_bps,
                                            snap.total_upload_bps,
                                            theme,
                                        );
                                    }
                                    self.render_top_bar_dropdowns(ui, theme);
                                });
                            }

                            if do_restart {
                                self.restart_application(ui.ctx());
                            }
                        },
                    );
                } else {
                    let avail_w = ui.available_width();
                    let scale = theme.font_scale.clamp(0.8, 1.4);
                    let single_row_needed = 1380.0 * scale;

                    if avail_w >= single_row_needed {
                        ui.horizontal(|ui| {
                            self.render_top_bar_left(ui, theme, ui_style);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                self.render_top_bar_right(ui, snap, theme, ui_style, true);
                            });
                        });
                    } else {
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                self.render_top_bar_left(ui, theme, ui_style);
                            });
                            ui.horizontal_wrapped(|ui| {
                                self.render_top_bar_right(ui, snap, theme, ui_style, false);
                            });
                        });
                    }
                }
            });
        top_resp.response.rect.height()
    }

    fn render_top_bar_left(&mut self, ui: &mut egui::Ui, theme: &ThemeConfig, ui_style: UiStyle) {
        let lang = self.lang();
        let is_glass = ui_style == UiStyle::LiquidGlass;
        let is_silicone = ui_style.is_silicone();
        let nav_btn = |ui: &mut Ui, label: &str| {
            if is_glass {
                crate::glass::glass_secondary_button(ui, label, theme)
            } else {
                ui.button(label)
            }
        };

        let compact_brand = is_silicone && ui.available_width() < 420.0;
        if compact_brand {
            ui.spacing_mut().item_spacing.x = 4.0;
        }
        ui.label(
            RichText::new(if compact_brand { "VORTEX" } else { "VORTEX DL" })
                .strong()
                .size(16.5)
                .color(if is_silicone {
                    crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style).accent_ink
                } else {
                    crate::silicone::ensure_readable_on(to_c32(theme.accent), to_c32(theme.bg_card), 4.5)
                }),
        );
        ui.add_space(if is_silicone { 6.0 } else { 8.0 });

        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            if crate::silicone::silicone_pill_button(
                ui,
                &pal,
                tr(lang, "+ URL"),
                None,
                true,
                None,
            )
            .on_hover_text(tr(lang, "Adicionar novo download HTTP/HTTPS ou Magnet"))
            .clicked()
            {
                self.show_new_http_modal = true;
                self.focus_new_http_url = true;
            }
            if crate::silicone::silicone_pill_button(
                ui,
                &pal,
                tr(lang, "+ Torrent"),
                None,
                false,
                None,
            )
            .on_hover_text(tr(lang, "Adicionar Torrent ou Magnet"))
            .clicked()
            {
                self.new_torrent_dir = self
                    .manager
                    .default_torrent_dir()
                    .to_string_lossy()
                    .to_string();
                self.show_new_torrent_modal = true;
            }
            ui.add_space(4.0);
            if crate::silicone::silicone_icon_button(
                ui,
                &pal,
                crate::silicone::SiliconeIcon::Compress,
                28.0,
                false,
                None,
                tr(lang, "Comprimir Vídeo"),
            )
            .clicked()
            {
                self.open_video_compress_modal(None, None);
            }
            ui.add_space(4.0);
            if crate::silicone::silicone_icon_button(
                ui,
                &pal,
                crate::silicone::SiliconeIcon::Pause,
                28.0,
                false,
                None,
                tr(lang, "Pausar todos os downloads"),
            )
            .clicked()
            {
                self.manager.pause_all();
            }
            if crate::silicone::silicone_icon_button(
                ui,
                &pal,
                crate::silicone::SiliconeIcon::Play,
                28.0,
                false,
                None,
                tr(lang, "Retomar todos os downloads"),
            )
            .clicked()
            {
                self.manager.resume_all();
            }
            return;
        }

        let new_dl_label = if is_glass {
            tr(lang, "+ Download")
        } else {
            tr(lang, "+ Novo Download")
        };
        if accent_button(ui, new_dl_label, theme)
            .on_hover_text(tr(lang, "Adicionar novo download HTTP/HTTPS ou Magnet"))
            .clicked()
        {
            self.show_new_http_modal = true;
            self.focus_new_http_url = true;
        }
        let compress_label = if is_glass {
            tr(lang, "Comprimir")
        } else {
            tr(lang, "Comprimir Vídeo")
        };
        if nav_btn(ui, compress_label)
            .on_hover_text(tr(lang, "Comprimir vídeo"))
            .clicked()
        {
            self.open_video_compress_modal(None, None);
        }
        if nav_btn(ui, tr(lang, "+ Torrent"))
            .on_hover_text(tr(lang, "Adicionar Torrent ou Magnet"))
            .clicked()
        {
            self.new_torrent_dir = self
                .manager
                .default_torrent_dir()
                .to_string_lossy()
                .to_string();
            self.show_new_torrent_modal = true;
        }

        if is_glass {
            ui.add_space(6.0);
        } else {
            ui.separator();
        }
        if nav_btn(ui, tr(lang, "Pausar"))
            .on_hover_text(tr(lang, "Pausar todos os downloads"))
            .clicked()
        {
            self.manager.pause_all();
        }
        if nav_btn(ui, tr(lang, "Retomar"))
            .on_hover_text(tr(lang, "Retomar todos os downloads"))
            .clicked()
        {
            self.manager.resume_all();
        }
    }

    fn render_top_bar_dropdowns(&mut self, ui: &mut egui::Ui, theme: &ThemeConfig) {
        let lang = self.lang();
        let cur_style = self.manager.settings.read().ui_style;
        let is_silicone = cur_style.is_silicone();
        let mut limit_kbps = self.manager.settings.read().speed_limit_kbps;
        let limit_label = if limit_kbps == 0 {
            tr(lang, "Limite: Ilimitado").to_string()
        } else {
            format!("{}: {} KB/s", tr(lang, "Limite"), limit_kbps)
        };
        let limits = [
            (tr(lang, "Ilimitado"), 0u64),
            ("512 KB/s", 512),
            ("2 MB/s", 2048),
            ("5 MB/s", 5120),
            ("10 MB/s", 10240),
            ("25 MB/s", 25600),
        ];
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, cur_style);
            crate::silicone::silicone_dropdown(ui, "quick_limit", theme, &limit_label, 146.0, |ui| {
                for (lbl, val) in limits {
                    if crate::silicone::silicone_dropdown_item(ui, &pal, lbl, limit_kbps == val)
                        .clicked()
                    {
                        self.manager.settings.write().speed_limit_kbps = val;
                        let _ = self.manager.save_current_settings();
                    }
                }
            });
        } else {
            egui::ComboBox::from_id_salt("quick_limit")
                .selected_text(limit_label)
                .width(140.0)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for (lbl, val) in limits {
                        if ui.selectable_value(&mut limit_kbps, val, lbl).clicked() {
                            self.manager.settings.write().speed_limit_kbps = limit_kbps;
                            let _ = self.manager.save_current_settings();
                        }
                    }
                });
        }

        let current_theme_name = theme.name.clone();
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, cur_style);
            crate::silicone::silicone_dropdown(
                ui,
                "quick_theme",
                theme,
                &format!("{}: {current_theme_name}", tr(lang, "Tema")),
                176.0,
                |ui| {
                    for preset in ThemeConfig::presets() {
                        if crate::silicone::silicone_dropdown_item(
                            ui,
                            &pal,
                            &preset.name,
                            preset.preset_id == theme.preset_id,
                        )
                        .clicked()
                        {
                            self.apply_theme_preset(ui.ctx(), preset);
                        }
                    }
                    let custom = self.manager.settings.read().custom_themes.clone();
                    for ct in custom {
                        if crate::silicone::silicone_dropdown_item(
                            ui,
                            &pal,
                            &format!("* {}", ct.name),
                            ct.name == theme.name,
                        )
                        .clicked()
                        {
                            self.manager.settings.write().theme = ct;
                            self.persist_settings_or_notify();
                        }
                    }
                },
            );
        } else {
            egui::ComboBox::from_id_salt("quick_theme")
                .selected_text(format!("{}: {current_theme_name}", tr(lang, "Tema")))
                .width(176.0)
                .height(340.0)
                .show_ui(ui, |ui| {
                    for preset in ThemeConfig::presets() {
                        if ui
                            .selectable_label(preset.preset_id == theme.preset_id, &preset.name)
                            .clicked()
                        {
                            self.apply_theme_preset(ui.ctx(), preset);
                        }
                    }
                    let custom = self.manager.settings.read().custom_themes.clone();
                    for ct in custom {
                        if ui
                            .selectable_label(ct.name == theme.name, format!("* {}", ct.name))
                            .clicked()
                        {
                            self.manager.settings.write().theme = ct;
                            self.persist_settings_or_notify();
                        }
                    }
                });
        }

        let mut style_switch_to: Option<UiStyle> = None;
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, cur_style);
            crate::silicone::silicone_dropdown(
                ui,
                "quick_ui_style",
                theme,
                &format!("{}: {}", tr(lang, "Estilo"), crate::glass::ui_style_label(cur_style)),
                160.0,
                |ui| {
                    for st in UiStyle::ALL {
                        if crate::silicone::silicone_dropdown_item(
                            ui,
                            &pal,
                            crate::glass::ui_style_label(st),
                            st == cur_style,
                        )
                        .clicked()
                            && st != cur_style
                        {
                            style_switch_to = Some(st);
                        }
                    }
                },
            );
        } else {
            egui::ComboBox::from_id_salt("quick_ui_style")
                .selected_text(format!("{}: {}", tr(lang, "Estilo"), crate::glass::ui_style_label(cur_style)))
                .width(152.0)
                .height(220.0)
                .show_ui(ui, |ui| {
                    for st in UiStyle::ALL {
                        if ui
                            .selectable_label(st == cur_style, crate::glass::ui_style_label(st))
                            .clicked()
                            && st != cur_style
                        {
                            style_switch_to = Some(st);
                        }
                    }
                });
        }
        if let Some(st) = style_switch_to {
            self.switch_ui_style(ui.ctx(), st);
        }

        let cur_lang_pref = self.manager.settings.read().language;
        let resolved = resolve_language(cur_lang_pref);
        let sys_lang = detect_system_language();
        let lang_btn_text = format!(
            "{}: {}",
            tr(resolved, "Idioma"),
            language_short_code(cur_lang_pref, resolved)
        );
        let mut lang_switch_to: Option<AppLanguage> = None;
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, cur_style);
            crate::silicone::silicone_dropdown(
                ui,
                "quick_language",
                theme,
                &lang_btn_text,
                126.0,
                |ui| {
                    for l in AppLanguage::ALL {
                        let lbl = language_option_label(l, sys_lang);
                        if crate::silicone::silicone_dropdown_item(
                            ui,
                            &pal,
                            &lbl,
                            l == cur_lang_pref,
                        )
                        .clicked()
                            && l != cur_lang_pref
                        {
                            lang_switch_to = Some(l);
                        }
                    }
                },
            );
        } else {
            egui::ComboBox::from_id_salt("quick_language")
                .selected_text(lang_btn_text)
                .width(126.0)
                .height(220.0)
                .show_ui(ui, |ui| {
                    for l in AppLanguage::ALL {
                        let lbl = language_option_label(l, sys_lang);
                        if ui.selectable_label(l == cur_lang_pref, lbl).clicked()
                            && l != cur_lang_pref
                        {
                            lang_switch_to = Some(l);
                        }
                    }
                });
        }
        if let Some(l) = lang_switch_to {
            self.manager.settings.write().language = l;
            self.persist_settings_or_notify();
        }

        let cur_action = self.post_complete.action;
        let action_btn_text = format!(
            "{}: {}",
            tr(lang, "Ao concluir"),
            tr_on_all_complete(lang, cur_action)
        );
        let mut action_switch_to: Option<OnAllCompleteAction> = None;
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, cur_style);
            crate::silicone::silicone_dropdown(
                ui,
                "quick_on_complete",
                theme,
                &action_btn_text,
                164.0,
                |ui| {
                    for act in OnAllCompleteAction::ALL {
                        let lbl = tr_on_all_complete(lang, act);
                        if crate::silicone::silicone_dropdown_item(
                            ui,
                            &pal,
                            lbl,
                            act == cur_action,
                        )
                        .clicked()
                            && act != cur_action
                        {
                            action_switch_to = Some(act);
                        }
                    }
                },
            );
        } else {
            egui::ComboBox::from_id_salt("quick_on_complete")
                .selected_text(action_btn_text)
                .width(164.0)
                .height(220.0)
                .show_ui(ui, |ui| {
                    for act in OnAllCompleteAction::ALL {
                        let lbl = tr_on_all_complete(lang, act);
                        if ui.selectable_label(act == cur_action, lbl).clicked()
                            && act != cur_action
                        {
                            action_switch_to = Some(act);
                        }
                    }
                });
        }
        if let Some(act) = action_switch_to {
            let (in_progress, finished) = self.in_progress_and_finished_counts();
            self.post_complete.set_action(act, in_progress, finished);
        }
    }

    fn render_top_bar_right(
        &mut self,
        ui: &mut egui::Ui,
        snap: &ManagerSnapshot,
        theme: &ThemeConfig,
        ui_style: UiStyle,
        rtl: bool,
    ) {
        let lang = self.lang();
        let mut do_restart = false;
        let needs_restart = ui_style != self.boot_ui_style;
        let frameless = self.boot_ui_style.is_frameless();

        let draw_window_controls = |ui: &mut egui::Ui| {
            if !frameless {
                return;
            }
            let close_hover = to_c32(theme.error);
            let neutral_hover = to_c32(theme.bg_hover);
            let neutral_fg = to_c32(theme.text_primary);
            let is_max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            let max_kind = if is_max {
                crate::glass::WindowControlKind::Restore
            } else {
                crate::glass::WindowControlKind::Maximize
            };
            if rtl {
                if crate::glass::glass_window_control_btn(
                    ui,
                    crate::glass::WindowControlKind::Close,
                    close_hover,
                    Color32::WHITE,
                    theme,
                )
                .clicked()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if crate::glass::glass_window_control_btn(
                    ui,
                    max_kind,
                    neutral_hover,
                    neutral_fg,
                    theme,
                )
                .clicked()
                {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                if crate::glass::glass_window_control_btn(
                    ui,
                    crate::glass::WindowControlKind::Minimize,
                    neutral_hover,
                    neutral_fg,
                    theme,
                )
                .clicked()
                {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            } else {
                if crate::glass::glass_window_control_btn(
                    ui,
                    crate::glass::WindowControlKind::Minimize,
                    neutral_hover,
                    neutral_fg,
                    theme,
                )
                .clicked()
                {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                if crate::glass::glass_window_control_btn(
                    ui,
                    max_kind,
                    neutral_hover,
                    neutral_fg,
                    theme,
                )
                .clicked()
                {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                if crate::glass::glass_window_control_btn(
                    ui,
                    crate::glass::WindowControlKind::Close,
                    close_hover,
                    Color32::WHITE,
                    theme,
                )
                .clicked()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ui.add_space(4.0);
        };

        let draw_restart_btn = |ui: &mut egui::Ui, out_restart: &mut bool| {
            if needs_restart
                && accent_button(ui, tr(lang, "Reiniciar"), theme)
                    .on_hover_text("Reinicia o VortexDL para aplicar o modo de moldura da janela")
                    .clicked()
            {
                *out_restart = true;
            }
        };

        let draw_speed_pill = |ui: &mut egui::Ui| {
            draw_speed_monitor_pill(ui, snap.total_download_bps, snap.total_upload_bps, theme);
        };

        if rtl {
            draw_window_controls(ui);
            draw_restart_btn(ui, &mut do_restart);
            self.render_top_bar_dropdowns(ui, theme);
            draw_speed_pill(ui);
        } else {
            draw_speed_pill(ui);
            self.render_top_bar_dropdowns(ui, theme);
            draw_restart_btn(ui, &mut do_restart);
            draw_window_controls(ui);
        }

        if do_restart {
            self.restart_application(ui.ctx());
        }
    }

    fn render_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        snap: &ManagerSnapshot,
        theme: &ThemeConfig,
        ui_style: UiStyle,
        top_bar_h: f32,
    ) {
        let lang = self.lang();
        let is_glass = ui_style == UiStyle::LiquidGlass;
        let is_silicone = ui_style.is_silicone();
        let is_modern = ui_style.is_modern();
        let total = snap.downloads.len();
        let active = snap.active_count;
        let completed = snap
            .downloads
            .iter()
            .filter(|d| d.status.is_finished())
            .count();
        let pkg_count = snap.packages.len();
        let media_count = snap
            .downloads
            .iter()
            .filter(|d| d.kind == DownloadKind::Media || d.category == FileCategory::Video)
            .count();
        let torrent_count = snap
            .downloads
            .iter()
            .filter(|d| d.kind == DownloadKind::Torrent)
            .count();
        let grabbed_count = snap.grabbed_links.len();

        let ctx = ui.ctx().clone();
        let viewport_rect = ctx.content_rect();
        let max_sidebar_w = if viewport_rect.width() > 0.0 && viewport_rect.width() < 760.0 {
            (viewport_rect.width() * 0.30).clamp(140.0, 220.0)
        } else if viewport_rect.width() > 0.0 && viewport_rect.width() < 860.0 {
            (viewport_rect.width() * 0.28).clamp(170.0, 220.0)
        } else {
            320.0
        };
        let min_sidebar_w = 170.0_f32.min(max_sidebar_w);
        let auto_collapse = is_silicone && viewport_rect.width() > 0.0 && viewport_rect.width() < 740.0;
        let silicone_collapsed = is_silicone && (self.sidebar_collapsed || auto_collapse);
        let sidebar_w = if is_silicone {
            if silicone_collapsed {
                56.0
            } else {
                176.0
            }
        } else {
            theme.sidebar_width.clamp(min_sidebar_w, max_sidebar_w)
        };
        let est_sidebar_h = (viewport_rect.height() - top_bar_h).max(0.0);
        let flat_sidebar = est_sidebar_h > 0.0 && est_sidebar_h < 500.0;
        let compact_sidebar = theme.compact_mode || (est_sidebar_h > 0.0 && est_sidebar_h < 650.0);
        let frame_vmargin: i8 = if compact_sidebar { 8 } else { 12 };

        let sidebar_outer_frame = if is_modern {
            Frame::new()
                .fill(if is_silicone {
                    crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style).bg
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(Stroke::NONE)
                .inner_margin(Margin {
                    left: 12,
                    right: 4,
                    top: 6,
                    bottom: 12,
                })
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .inner_margin(Margin::symmetric(12, frame_vmargin))
        };

        let sidebar_collapsed_margin: i8 = if silicone_collapsed {
            6
        } else {
            10
        };
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(if is_modern { sidebar_w + 16.0 } else { sidebar_w })
            .frame(sidebar_outer_frame)
            .show(ui, |ui| {
                crate::silicone::paint_theme_texture(ui.ctx(), ui.painter(), ui.max_rect(), theme);
                let mut draw_sidebar_body = |ui: &mut Ui| {
                    if is_silicone {
                        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                        let collapsed = silicone_collapsed;
                        let panel_avail_h = ui.available_height();
                        ScrollArea::vertical()
                            .id_salt("sidebar_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                Frame::new()
                                    .inner_margin(Margin::symmetric(6, 8))
                                    .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = if flat_sidebar { 2.0 } else { 4.0 };
                                let content_top = ui.cursor().min.y;
                                if collapsed {
                                    ui.horizontal(|ui| {
                                        ui.add_space(((ui.available_width() - 26.0) * 0.5).max(0.0));
                                        if crate::silicone::silicone_icon_button(
                                            ui,
                                            &pal,
                                            crate::silicone::SiliconeIcon::ExpandRight,
                                            26.0,
                                            false,
                                            None,
                                            tr(lang, "Expandir barra lateral"),
                                        )
                                        .clicked()
                                        {
                                            self.sidebar_collapsed = false;
                                        }
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(tr(lang, "BIBLIOTECA"))
                                                .small()
                                                .strong()
                                                .color(pal.text_muted),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if crate::silicone::silicone_icon_button(
                                                ui,
                                                &pal,
                                                crate::silicone::SiliconeIcon::CollapseLeft,
                                                22.0,
                                                false,
                                                None,
                                                tr(lang, "Recolher barra lateral"),
                                            )
                                            .clicked()
                                            {
                                                self.sidebar_collapsed = true;
                                            }
                                        });
                                    });
                                }
                                ui.add_space(2.0);

                                let lib_items = [
                                    (NavTab::All, tr(lang, "Todos"), tr(lang, "Todos os Downloads"), crate::silicone::SiliconeIcon::All, Some(total)),
                                    (NavTab::Active, tr(lang, "Ativos"), tr(lang, "Ativos"), crate::silicone::SiliconeIcon::Active, Some(active)),
                                    (NavTab::Completed, tr(lang, "Concluídos"), tr(lang, "Concluídos"), crate::silicone::SiliconeIcon::Completed, Some(completed)),
                                    (NavTab::Packages, tr(lang, "Multi-Parte"), tr(lang, "Pacotes Multi-Parte"), crate::silicone::SiliconeIcon::MultiPart, Some(pkg_count)),
                                    (NavTab::Media, tr(lang, "Mídia"), tr(lang, "Vídeos & Mídias"), crate::silicone::SiliconeIcon::Media, Some(media_count)),
                                    (NavTab::Torrents, tr(lang, "Torrents"), tr(lang, "Torrents"), crate::silicone::SiliconeIcon::Torrent, Some(torrent_count)),
                                    (NavTab::LinkGrabber, tr(lang, "Grabber"), "LinkGrabber", crate::silicone::SiliconeIcon::Grabber, Some(grabbed_count)),
                                ];
                                for (tab, label, tip, icon, cnt) in lib_items {
                                    silicone_nav_item(ui, &mut self.active_tab, tab, label, tip, icon, cnt, collapsed, &pal);
                                }

                                ui.add_space(6.0);
                                if !collapsed {
                                    ui.label(
                                        RichText::new(tr(lang, "SISTEMA"))
                                            .small()
                                            .strong()
                                            .color(pal.text_muted),
                                    );
                                    ui.add_space(2.0);
                                }
                                let sys_items = [
                                    (NavTab::Extractors, tr(lang, "Extratores"), tr(lang, "Extratores & Plugins"), crate::silicone::SiliconeIcon::Plugins),
                                    (NavTab::Extension, tr(lang, "Extensão"), tr(lang, "Extensão Navegador"), crate::silicone::SiliconeIcon::Browser),
                                    (NavTab::Themes, tr(lang, "Temas"), tr(lang, "Personalizar Tema"), crate::silicone::SiliconeIcon::Theme),
                                    (NavTab::Settings, tr(lang, "Ajustes"), tr(lang, "Configurações"), crate::silicone::SiliconeIcon::Settings),
                                ];
                                for (tab, label, tip, icon) in sys_items {
                                    silicone_nav_item(ui, &mut self.active_tab, tab, label, tip, icon, None, collapsed, &pal);
                                }

                                let nav_used_h = (ui.cursor().min.y - content_top).max(0.0);
                                let footer_h = 34.0 * 2.0 + 8.0;
                                let spacer = (panel_avail_h - nav_used_h - footer_h - 22.0)
                                    .max(if flat_sidebar { 6.0 } else { 8.0 });
                                ui.add_space(spacer);

                                if collapsed {
                                    ui.horizontal(|ui| {
                                        ui.add_space(((ui.available_width() - 34.0) * 0.5).max(0.0));
                                        if crate::silicone::silicone_icon_button(
                                            ui,
                                            &pal,
                                            crate::silicone::SiliconeIcon::Bug,
                                            34.0,
                                            false,
                                            None,
                                            tr(lang, "Enviar Diagnóstico (GitHub Issue anônimo)"),
                                        )
                                        .clicked()
                                        {
                                            self.send_diagnostic_to_github(ui.ctx());
                                        }
                                    });
                                } else if crate::silicone::silicone_pill_button(
                                    ui,
                                    &pal,
                                    tr(lang, "Diagnóstico"),
                                    Some(crate::silicone::SiliconeIcon::Bug),
                                    false,
                                    None,
                                )
                                .on_hover_text(tr(lang, "Enviar relatório técnico 100% anônimo via GitHub Issue"))
                                .clicked()
                                {
                                    self.send_diagnostic_to_github(ui.ctx());
                                }
                                ui.add_space(6.0);

                                let upd_snapshot = self.update_status.lock().clone();
                                let ver = current_app_version();
                                match &upd_snapshot {
                                    AppUpdateStatus::Available(info) => {
                                        if collapsed {
                                            ui.horizontal(|ui| {
                                                ui.add_space(((ui.available_width() - 34.0) * 0.5).max(0.0));
                                                if crate::silicone::silicone_icon_button(
                                                    ui,
                                                    &pal,
                                                    crate::silicone::SiliconeIcon::Update,
                                                    34.0,
                                                    true,
                                                    None,
                                                    &format!("Atualizar para v{}", info.latest_version),
                                                )
                                                .clicked()
                                                {
                                                    self.show_update_modal = true;
                                                }
                                            });
                                        } else if crate::silicone::silicone_pill_button(
                                            ui,
                                            &pal,
                                            &format!("Atualizar v{}", info.latest_version),
                                            Some(crate::silicone::SiliconeIcon::Update),
                                            true,
                                            None,
                                        )
                                        .clicked()
                                        {
                                            self.show_update_modal = true;
                                        }
                                    }
                                    _ => {
                                        if collapsed {
                                            ui.horizontal(|ui| {
                                                ui.add_space(((ui.available_width() - 34.0) * 0.5).max(0.0));
                                                if crate::silicone::silicone_icon_button(
                                                    ui,
                                                    &pal,
                                                    crate::silicone::SiliconeIcon::Update,
                                                    34.0,
                                                    false,
                                                    None,
                                                    &format!("VortexDL v{ver} — {}", tr(lang, "Verificar atualização")),
                                                )
                                                .clicked()
                                                {
                                                    self.trigger_update_check(true);
                                                }
                                            });
                                        } else if crate::silicone::silicone_pill_button(
                                            ui,
                                            &pal,
                                            &format!("v{ver}"),
                                            Some(crate::silicone::SiliconeIcon::Update),
                                            false,
                                            None,
                                        )
                                        .on_hover_text(tr(lang, "Verificar atualização"))
                                        .clicked()
                                        {
                                            self.trigger_update_check(true);
                                        }
                                    }
                                }
                                    });
                            });
                        return;
                    }

                    let panel_avail_h = ui.available_height();
                    ScrollArea::vertical()
                        .id_salt("sidebar_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if flat_sidebar {
                                ui.spacing_mut().item_spacing.y = 2.0;
                            } else if compact_sidebar {
                                ui.spacing_mut().item_spacing.y = 4.0;
                            }
                            let content_top = ui.cursor().min.y;
                            ui.label(
                                RichText::new(tr(lang, "BIBLIOTECA"))
                                    .small()
                                    .strong()
                                    .color(to_c32(theme.text_muted)),
                            );
                            ui.add_space(if compact_sidebar { 2.0 } else { 4.0 });

                            nav_item(ui, &mut self.active_tab, NavTab::All, tr(lang, "Todos os Downloads"), Some(total), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Active, tr(lang, "Ativos"), Some(active), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Completed, tr(lang, "Concluídos"), Some(completed), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Packages, tr(lang, "Pacotes Multi-Parte"), Some(pkg_count), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Media, tr(lang, "Vídeos & Mídias"), Some(media_count), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Torrents, tr(lang, "Torrents"), Some(torrent_count), theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::LinkGrabber, "LinkGrabber", Some(grabbed_count), theme, compact_sidebar);

                            ui.add_space(if compact_sidebar { 6.0 } else { 12.0 });
                            if !is_glass {
                                ui.separator();
                            }
                            ui.add_space(if compact_sidebar { 4.0 } else { 8.0 });
                            ui.label(
                                RichText::new(tr(lang, "SISTEMA"))
                                    .small()
                                    .strong()
                                    .color(to_c32(theme.text_muted)),
                            );
                            ui.add_space(if compact_sidebar { 2.0 } else { 4.0 });

                            nav_item(ui, &mut self.active_tab, NavTab::Extractors, tr(lang, "Extratores & Plugins"), None, theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Extension, tr(lang, "Extensão Navegador"), None, theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Themes, tr(lang, "Personalizar Tema"), None, theme, compact_sidebar);
                            nav_item(ui, &mut self.active_tab, NavTab::Settings, tr(lang, "Configurações"), None, theme, compact_sidebar);

                            let nav_used_h = (ui.cursor().min.y - content_top).max(0.0);
                            let min_gap = if flat_sidebar {
                                6.0
                            } else if compact_sidebar {
                                8.0
                            } else {
                                10.0
                            };
                            let spacer = (panel_avail_h - nav_used_h - self.last_api_card_height - 2.0)
                                .max(min_gap);
                            ui.add_space(spacer);

                            let ext_count = self
                                .manager
                                .settings
                                .read()
                                .extractors
                                .iter()
                                .filter(|e| e.detected)
                                .count();
                            let yt_ok = snap.media_tools.yt_dlp_path.is_some();
                            let ff_ok = snap.media_tools.ffmpeg_path.is_some();
                            let card_resp = crate::glass::card_frame(
                                theme,
                                ui_style,
                                Margin::same(if compact_sidebar { 8 } else { 10 }),
                            )
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                if !is_glass {
                                    ui.label(
                                        RichText::new(format!(
                                            "API Local: :{}",
                                            self.manager.settings.read().ipc_port
                                        ))
                                        .small()
                                        .color(to_c32(theme.accent)),
                                    );
                                    ui.label(
                                        RichText::new(format!("Extratores detectados: {ext_count}"))
                                            .small()
                                            .color(to_c32(theme.text_muted)),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "yt-dlp: {}  |  FFmpeg: {}",
                                            if yt_ok { "OK" } else { "Ausente" },
                                            if ff_ok { "OK" } else { "Ausente" }
                                        ))
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                    );
                                }
                                ui.label(
                                    RichText::new(format!("VortexDL v{}", current_app_version()))
                                        .small()
                                        .strong()
                                        .color(to_c32(theme.text_primary)),
                                );
                                ui.add_space(4.0);
                                let upd_snapshot = self.update_status.lock().clone();
                                match &upd_snapshot {
                                    AppUpdateStatus::Checking => {
                                        ui.add_enabled(
                                            false,
                                            egui::Button::new(RichText::new(tr(lang, "Verificando...")).small()),
                                        );
                                    }
                                    AppUpdateStatus::Available(info) => {
                                        if accent_button(
                                            ui,
                                            format!("Atualizar -> v{}", info.latest_version),
                                            theme,
                                        )
                                        .clicked()
                                        {
                                            self.show_update_modal = true;
                                        }
                                    }
                                    AppUpdateStatus::Downloading { .. } | AppUpdateStatus::ReadyToRestart => {
                                        if ui
                                            .button(RichText::new(tr(lang, "Atualizando...")).small())
                                            .clicked()
                                        {
                                            self.show_update_modal = true;
                                        }
                                    }
                                    _ => {
                                        if ui
                                            .button(RichText::new(tr(lang, "Verificar Atualização")).small())
                                            .clicked()
                                        {
                                            self.trigger_update_check(true);
                                        }
                                    }
                                }
                            });

                            let card_h = card_resp.response.rect.height();
                            if card_h > 1.0 {
                                self.last_api_card_height = card_h;
                            }
                        });
                };

                if is_modern {
                    crate::glass::floating_panel_frame_for_style(
                        theme,
                        ui_style,
                        Margin::symmetric(sidebar_collapsed_margin, frame_vmargin),
                        18,
                    )
                    .show(ui, |ui| draw_sidebar_body(ui));
                } else {
                    draw_sidebar_body(ui);
                }
            });
    }

    fn render_clipboard_banner(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let Some(url_or_batch) = self.clipboard_banner_url.clone() else {
            return;
        };
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let mut frame = crate::glass::card_frame(theme, ui_style, Margin::symmetric(12, 8));
        if ui_style == UiStyle::Classic {
            frame = frame.stroke(Stroke::new(1.0, to_c32(theme.accent)));
        }
        frame.show(ui, |ui| {
                let avail_w = ui.available_width();
                let scale = theme.font_scale.clamp(0.8, 1.4);
                let preview = if url_or_batch.len() > 70 {
                    format!("{}...", &url_or_batch[..70])
                } else {
                    url_or_batch.clone()
                };
                if avail_w >= 820.0 * scale {
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            ui.label(
                                RichText::new("Link detectado na área de transferência:")
                                    .strong()
                                    .color(to_c32(theme.accent)),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&preview).color(to_c32(theme.text_primary)),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&url_or_batch);
                        },
                        |ui| {
                            if styled_button(ui, "Ignorar", theme).clicked() {
                                self.clipboard_banner_url = None;
                            }
                            if let Some(count_str) = url_or_batch.strip_prefix("BATCH:") {
                                if accent_button(
                                    ui,
                                    format!("Enviar {count_str} ao LinkGrabber"),
                                    theme,
                                )
                                .clicked()
                                {
                                    self.manager.probe_text_into_grabber(
                                        self.last_clipboard.clone(),
                                        HashMap::new(),
                                    );
                                    self.active_tab = NavTab::LinkGrabber;
                                    self.clipboard_banner_url = None;
                                }
                            } else {
                                if styled_button(ui, "Analisar Mídia", theme).clicked() {
                                    self.media_url = url_or_batch.clone();
                                    self.active_tab = NavTab::Media;
                                    self.clipboard_banner_url = None;
                                }
                                if accent_button(ui, "Baixar Agora", theme).clicked() {
                                    let _ = self.manager.add_http_download(NewDownloadRequest {
                                        url: url_or_batch.clone(),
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
                                    self.clipboard_banner_url = None;
                                }
                            }
                        },
                    );
                } else {
                    ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("Link detectado na área de transferência:")
                                    .strong()
                                    .color(to_c32(theme.accent)),
                            );
                            ui.label(RichText::new(&preview).color(to_c32(theme.text_primary)))
                                .on_hover_text(&url_or_batch);
                        });
                        ui.horizontal_wrapped(|ui| {
                            if let Some(count_str) = url_or_batch.strip_prefix("BATCH:") {
                                if accent_button(
                                    ui,
                                    format!("Enviar {count_str} ao LinkGrabber"),
                                    theme,
                                )
                                .clicked()
                                {
                                    self.manager.probe_text_into_grabber(
                                        self.last_clipboard.clone(),
                                        HashMap::new(),
                                    );
                                    self.active_tab = NavTab::LinkGrabber;
                                    self.clipboard_banner_url = None;
                                }
                            } else {
                                if accent_button(ui, "Baixar Agora", theme).clicked() {
                                    let _ = self.manager.add_http_download(NewDownloadRequest {
                                        url: url_or_batch.clone(),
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
                                    self.clipboard_banner_url = None;
                                }
                                if styled_button(ui, "Analisar Mídia", theme).clicked() {
                                    self.media_url = url_or_batch.clone();
                                    self.active_tab = NavTab::Media;
                                    self.clipboard_banner_url = None;
                                }
                            }
                            if styled_button(ui, "Ignorar", theme).clicked() {
                                self.clipboard_banner_url = None;
                            }
                        });
                    });
                }
            });
        ui.add_space(8.0);
    }

    fn render_notices_bar(&mut self, ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
        let lang = self.lang();
        if self.post_complete.action != OnAllCompleteAction::None
            && self.post_complete.countdown_deadline.is_none()
        {
            let act_lbl = tr_on_all_complete(lang, self.post_complete.action);
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    ui.label(RichText::new("•").color(to_c32(theme.warning)));
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} {}",
                                tr(lang, "Ação agendada ao finalizar todos os downloads:"),
                                act_lbl
                            ))
                            .small()
                            .color(to_c32(theme.text_primary)),
                        )
                        .truncate(),
                    );
                },
                |ui| {
                    if styled_small_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                        self.post_complete.cancel();
                    }
                },
            );
            ui.add_space(4.0);
        }

        if let Some(latest) = snap.notifications.last() {
            let dot_color = if latest.is_error {
                to_c32(theme.error)
            } else {
                to_c32(theme.accent)
            };
            let text_color = if latest.is_error {
                to_c32(theme.error)
            } else {
                to_c32(theme.text_muted)
            };
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    ui.label(RichText::new("•").color(dot_color));
                    ui.add(
                        egui::Label::new(RichText::new(&latest.message).small().color(text_color))
                            .truncate(),
                    )
                    .on_hover_text(&latest.message);
                },
                |ui| {
                    if snap.notifications.len() > 1 && styled_small_button(ui, "Limpar", theme).clicked() {
                        self.manager.clear_notices();
                    }
                    if styled_small_button(ui, "X", theme)
                        .on_hover_text("Fechar aviso")
                        .clicked()
                    {
                        self.manager.dismiss_notice(latest.id);
                    }
                },
            );
            ui.add_space(4.0);
        }
    }

    fn render_downloads_view(&mut self, ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
        let lang = self.lang();
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_silicone = ui_style.is_silicone();

        let text_edit_focused = ui
            .ctx()
            .memory(|m| m.focused())
            .is_some_and(|fid| egui::TextEdit::load_state(ui.ctx(), fid).is_some());
        if !text_edit_focused {
            let (copy_pressed, cut_pressed) = ui.input(|i| {
                let ev_copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
                let ev_cut = i.events.iter().any(|e| matches!(e, egui::Event::Cut));
                (
                    ev_copy || (i.modifiers.command && i.key_pressed(egui::Key::C)),
                    ev_cut || (i.modifiers.command && i.key_pressed(egui::Key::X)),
                )
            });
            if copy_pressed || cut_pressed {
                let selected_items: Vec<&DownloadItem> = if !self.selected_downloads.is_empty() {
                    snap.downloads
                        .iter()
                        .filter(|d| self.selected_downloads.contains(&d.id))
                        .collect()
                } else if let Some(sel_id) = self.selected_id {
                    snap.downloads
                        .iter()
                        .filter(|d| d.id == sel_id)
                        .collect()
                } else {
                    Vec::new()
                };
                if !selected_items.is_empty() {
                    let mut paths: Vec<PathBuf> = selected_items
                        .iter()
                        .filter(|d| d.file_path.exists())
                        .map(|d| d.file_path.clone())
                        .collect();
                    paths.dedup();
                    if paths.is_empty() {
                        self.manager
                            .push_notice("Arquivo selecionado não encontrado no disco.");
                    } else if crate::taskbar::copy_files_to_clipboard(&paths, cut_pressed) {
                        let count = paths.len();
                        let msg = if cut_pressed {
                            if count == 1 {
                                "1 arquivo recortado — cole no Explorador para mover.".to_string()
                            } else {
                                format!("{count} arquivos recortados — cole no Explorador para mover.")
                            }
                        } else if count == 1 {
                            "1 arquivo copiado para a área de transferência.".to_string()
                        } else {
                            format!("{count} arquivos copiados para a área de transferência.")
                        };
                        self.manager.push_notice(msg);
                    }
                }
            }
        }
        if theme.show_speed_graph && !is_silicone {
            render_speed_sparkline(ui, snap, theme);
            ui.add_space(10.0);
        }

        // Filter bar
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            let avail_w = ui.available_width();
            let draw_category_tray = |ui: &mut Ui, category_filter: &mut Option<FileCategory>| {
                // Debossed category chip tray (zero 1px stroke)
                let tray_frame = crate::silicone::silicone_tabs_tray_frame(&pal);
                tray_frame.show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if crate::silicone::silicone_segmented_tab(
                            ui,
                            &pal,
                            tr(lang, "Todas"),
                            category_filter.is_none(),
                        )
                        .clicked()
                        {
                            *category_filter = None;
                        }
                        for cat in [
                            FileCategory::Video,
                            FileCategory::Audio,
                            FileCategory::Archive,
                            FileCategory::Program,
                            FileCategory::Document,
                            FileCategory::Torrent,
                        ] {
                            if crate::silicone::silicone_segmented_tab(
                                ui,
                                &pal,
                                tr_category(lang, cat),
                                *category_filter == Some(cat),
                            )
                            .clicked()
                            {
                                *category_filter = Some(cat);
                            }
                        }
                    });
                });
            };

            if avail_w >= 880.0 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    crate::silicone::silicone_mini_traffic_pill(
                        ui,
                        &pal,
                        snap.total_download_bps,
                        snap.total_upload_bps,
                        &snap.speed_history,
                    );
                    crate::silicone::silicone_text_input(
                        ui,
                        "dl_search_silicone",
                        &pal,
                        &mut self.search_query,
                        tr(lang, "Buscar..."),
                        196.0,
                        false,
                        true,
                    );
                    draw_category_tray(ui, &mut self.category_filter);
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    crate::silicone::silicone_mini_traffic_pill(
                        ui,
                        &pal,
                        snap.total_download_bps,
                        snap.total_upload_bps,
                        &snap.speed_history,
                    );
                    let search_w = (avail_w - 210.0).clamp(130.0, 260.0);
                    crate::silicone::silicone_text_input(
                        ui,
                        "dl_search_silicone",
                        &pal,
                        &mut self.search_query,
                        tr(lang, "Buscar..."),
                        search_w,
                        false,
                        true,
                    );
                });
                ui.add_space(6.0);
                draw_category_tray(ui, &mut self.category_filter);
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text(tr(lang, "Filtrar por nome ou URL..."))
                        .desired_width(260.0),
                );
                if ui_style == UiStyle::LiquidGlass {
                    crate::glass::floating_panel_frame(theme, Margin::symmetric(4, 3), 18).show(
                        ui,
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if crate::glass::glass_segmented_tab(
                                ui,
                                self.category_filter.is_none(),
                                tr(lang, "Todas"),
                                theme,
                            )
                            .clicked()
                            {
                                self.category_filter = None;
                            }
                            for cat in [
                                FileCategory::Video,
                                FileCategory::Audio,
                                FileCategory::Archive,
                                FileCategory::Program,
                                FileCategory::Document,
                                FileCategory::Torrent,
                            ] {
                                if crate::glass::glass_segmented_tab(
                                    ui,
                                    self.category_filter == Some(cat),
                                    tr_category(lang, cat),
                                    theme,
                                )
                                .clicked()
                                {
                                    self.category_filter = Some(cat);
                                }
                            }
                        },
                    );
                } else {
                    if ui
                        .selectable_label(self.category_filter.is_none(), tr(lang, "Todas"))
                        .clicked()
                    {
                        self.category_filter = None;
                    }
                    for cat in [
                        FileCategory::Video,
                        FileCategory::Audio,
                        FileCategory::Archive,
                        FileCategory::Program,
                        FileCategory::Document,
                        FileCategory::Torrent,
                    ] {
                        if ui
                            .selectable_label(self.category_filter == Some(cat), tr_category(lang, cat))
                            .clicked()
                        {
                            self.category_filter = Some(cat);
                        }
                    }
                }
            });
        }
        ui.add_space(8.0);

        let q = self.search_query.to_lowercase();
        let mut items: Vec<&DownloadItem> = snap
            .downloads
            .iter()
            .filter(|d| match self.active_tab {
                NavTab::Active => d.status.is_active() || d.status == DownloadStatus::Queued,
                NavTab::Completed => d.status.is_finished(),
                NavTab::Torrents => d.kind == DownloadKind::Torrent,
                _ => true,
            })
            .filter(|d| self.category_filter.map_or(true, |c| d.category == c))
            .filter(|d| {
                q.is_empty()
                    || d.filename.to_lowercase().contains(&q)
                    || d.url.to_lowercase().contains(&q)
            })
            .collect();
        sort_items_for_display(&mut items);

        let valid_ids: HashSet<DownloadId> = snap.downloads.iter().map(|d| d.id).collect();
        self.selected_downloads.retain(|id| valid_ids.contains(id));

        if items.is_empty() {
            render_empty_state(
                ui,
                tr(lang, "Nenhum download"),
                tr(
                    lang,
                    "Clique em '+ Novo Download', arraste um .torrent para a janela ou use o LinkGrabber para pacotes em várias partes.",
                ),
                theme,
            );
            return;
        }

        let visible_ids: Vec<DownloadId> = items.iter().map(|d| d.id).collect();
        let selected_visible: Vec<&DownloadItem> = items
            .iter()
            .copied()
            .filter(|d| self.selected_downloads.contains(&d.id))
            .collect();
        let selected_count = selected_visible.len();
        let total_visible = items.len();
        let mut all_visible_selected = total_visible > 0 && selected_count == total_visible;
        let partial_visible_selected = selected_count > 0 && selected_count < total_visible;

        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let pkg_bulk_frame = if ui_style.is_modern() {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::symmetric(12, 6), 14)
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 6))
        };
        pkg_bulk_frame.show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let master_changed = if ui_style.is_silicone() {
                        styled_toggle(ui, &mut all_visible_selected, "", theme)
                            .on_hover_text("Selecionar ou desmarcar todos os downloads visíveis")
                            .changed()
                    } else {
                        let master_cb = egui::Checkbox::new(&mut all_visible_selected, "")
                            .indeterminate(partial_visible_selected);
                        ui.add(master_cb)
                            .on_hover_text("Selecionar ou desmarcar todos os downloads visíveis")
                            .changed()
                    };
                    if master_changed {
                        toggle_visible_selection(
                            &mut self.selected_downloads,
                            &visible_ids,
                            all_visible_selected,
                        );
                    }

                    let summary = if selected_count == 0 {
                        format!("Selecionar todos ({total_visible})")
                    } else {
                        let sel_bytes: u64 =
                            selected_visible.iter().filter_map(|d| d.total_bytes).sum();
                        if sel_bytes > 0 {
                            format!(
                                "{selected_count} de {total_visible} selecionado(s) • {}",
                                format_bytes(sel_bytes)
                            )
                        } else {
                            format!("{selected_count} de {total_visible} selecionado(s)")
                        }
                    };
                    ui.label(
                        RichText::new(summary)
                            .small()
                            .color(if selected_count > 0 {
                                to_c32(theme.text_primary)
                            } else {
                                to_c32(theme.text_muted)
                            }),
                    );

                    if selected_count > 0 {
                        let pausable_ids: Vec<DownloadId> = selected_visible
                            .iter()
                            .filter(|d| d.status.is_active() || d.status == DownloadStatus::Queued)
                            .map(|d| d.id)
                            .collect();
                        let resumable_ids: Vec<DownloadId> = selected_visible
                            .iter()
                            .filter(|d| {
                                matches!(
                                    d.status,
                                    DownloadStatus::Paused | DownloadStatus::Failed(_)
                                )
                            })
                            .map(|d| d.id)
                            .collect();

                        if !pausable_ids.is_empty()
                            && styled_button(ui, format!("{} ({})", tr(lang, "Pausar"), pausable_ids.len()), theme)
                                .on_hover_text("Pausar todos os downloads selecionados ativos/na fila")
                                .clicked()
                        {
                            for id in pausable_ids {
                                self.manager.pause_download(id);
                            }
                        }
                        if !resumable_ids.is_empty()
                            && accent_button(
                                ui,
                                format!("{} ({})", tr(lang, "Retomar"), resumable_ids.len()),
                                theme,
                            )
                            .on_hover_text("Retomar todos os downloads selecionados pausados/com falha")
                            .clicked()
                        {
                            for id in resumable_ids {
                                self.manager.resume_download(id);
                            }
                        }
                        if styled_button(ui, format!("{} ({selected_count})", tr(lang, "Remover")), theme)
                            .on_hover_text("Remover selecionados da lista (mantém os arquivos no disco)")
                            .clicked()
                        {
                            for d in &selected_visible {
                                self.manager.remove_download(d.id, false);
                                self.selected_downloads.remove(&d.id);
                                if self.selected_id == Some(d.id) {
                                    self.selected_id = None;
                                }
                            }
                        }
                        if danger_outline_button(
                            ui,
                            format!("{} ({selected_count})", tr(lang, "Excluir")),
                            theme,
                        )
                        .on_hover_text("Remover selecionados da lista e excluir arquivos do disco")
                        .clicked()
                        {
                            let entries: Vec<DeleteDownloadEntry> = selected_visible
                                .iter()
                                .map(|d| make_delete_download_entry(d))
                                .collect();
                            self.delete_confirm_target = if entries.len() == 1 {
                                Some(DeleteConfirmTarget::Download(entries.into_iter().next().unwrap()))
                            } else {
                                Some(DeleteConfirmTarget::Downloads(entries))
                            };
                        }
                        if styled_button(ui, tr(lang, "Limpar"), theme)
                            .on_hover_text("Desmarcar seleção")
                            .clicked()
                        {
                            self.selected_downloads.clear();
                        }
                    } else if !self.selected_downloads.is_empty() {
                        if styled_button(
                            ui,
                            format!("Limpar seleção ({})", self.selected_downloads.len()),
                            theme,
                        )
                        .on_hover_text("Limpar seleção de itens fora do filtro atual")
                        .clicked()
                        {
                            self.selected_downloads.clear();
                        }
                    }
                });
            });
        ui.add_space(6.0);

        ScrollArea::vertical()
            .id_salt("downloads_list_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                for item in items {
                    self.render_download_card(ui, item, theme);
                    ui.add_space(6.0);
                }
            });
    }

    fn render_download_card(&mut self, ui: &mut Ui, item: &DownloadItem, theme: &ThemeConfig) {
        let lang = self.lang();
        let is_selected = self.selected_id == Some(item.id);
        let mut is_checked = self.selected_downloads.contains(&item.id);
        let accent = to_c32(theme.accent);
        let stroke = if is_selected {
            Stroke::new(1.5, accent)
        } else if is_checked {
            Stroke::new(
                1.25,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 170),
            )
        } else {
            Stroke::new(1.0, to_c32(theme.border))
        };

        let (default_ext_id, extractors) = {
            let s = self.manager.settings.read();
            (s.default_extractor_id.clone(), s.extractors.clone())
        };
        let (eff_auto_extract, eff_extractor) = if let Some(pkg_id) = item.package_id {
            self.manager
                .packages
                .read()
                .iter()
                .find(|p| p.id == pkg_id)
                .map(|p| (p.auto_extract, p.extractor_id.clone()))
                .unwrap_or((item.auto_extract, item.extractor_override.clone()))
        } else {
            (item.auto_extract, item.extractor_override.clone())
        };
        let margin_y = if theme.compact_mode { 7 } else { 11 };
        let is_archive = (item.category == FileCategory::Archive
            || vortex_core::extractor::is_extractable_archive(&item.file_path))
            && (!item.status.is_finished() || item.file_path.exists());
        let is_compressible_video = item.category == FileCategory::Video
            && item.status.is_finished()
            && item.file_path.exists();
        let status_color = match &item.status {
            DownloadStatus::Completed | DownloadStatus::Seeding => to_c32(theme.success),
            DownloadStatus::Failed(_) => to_c32(theme.error),
            DownloadStatus::Paused => to_c32(theme.warning),
            _ => to_c32(theme.accent),
        };

        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_silicone = ui_style.is_silicone();
        let card_margin_y = if is_silicone { 12 } else { margin_y };
        let card_margin_x = if is_silicone { 16 } else { 14 };
        let mut dl_frame =
            crate::glass::card_frame(theme, ui_style, Margin::symmetric(card_margin_x, card_margin_y));
        if ui_style == UiStyle::Classic {
            dl_frame = dl_frame.stroke(stroke);
        } else if is_silicone && (is_selected || is_checked) {
            dl_frame = dl_frame.fill(crate::silicone::silicone_selected_card_fill(theme));
        } else if is_selected || is_checked {
            let t = if is_selected { 0.20 } else { 0.12 };
            dl_frame = dl_frame.fill(crate::glass::glass_selected_card_fill(theme, t));
        }
        let card_resp = dl_frame
            .show(ui, |ui| {
                if is_silicone {
                    let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                    let frac = item.progress_fraction();
                    let bar_color = if matches!(item.status, DownloadStatus::Failed(_)) {
                        pal.danger
                    } else if item.status.is_finished() {
                        pal.success
                    } else {
                        pal.accent
                    };
                    let cat_icon = match item.category {
                        FileCategory::Video => crate::silicone::SiliconeIcon::FileVideo,
                        FileCategory::Audio => crate::silicone::SiliconeIcon::FileAudio,
                        FileCategory::Archive => crate::silicone::SiliconeIcon::FileArchive,
                        FileCategory::Program => crate::silicone::SiliconeIcon::FileApp,
                        FileCategory::Document => crate::silicone::SiliconeIcon::FileDoc,
                        FileCategory::Torrent => crate::silicone::SiliconeIcon::Torrent,
                        FileCategory::Image => crate::silicone::SiliconeIcon::Media,
                        FileCategory::Other => crate::silicone::SiliconeIcon::FileGeneric,
                    };
                    let mut toggle_select = false;
                    let mut check_changed = false;
                    let card_w = ui.available_width();
                    let mut draw_left = |ui: &mut Ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if styled_toggle(ui, &mut is_checked, "", theme)
                            .on_hover_text(tr(lang, "Selecionar para ações em lote"))
                            .changed()
                        {
                            check_changed = true;
                        }
                        let badge_sense = if item.status == DownloadStatus::Completed
                            && item.file_path.exists()
                        {
                            Sense::drag()
                        } else {
                            Sense::hover()
                        };
                        let (badge_rect, badge_resp) =
                            ui.allocate_exact_size(Vec2::splat(26.0), badge_sense);
                        attach_file_drag(badge_resp, item, lang, false);
                        let badge_bg = if item.status.is_finished() {
                            pal.recessed
                        } else {
                            crate::silicone::mix(pal.recessed, status_color, 0.28)
                        };
                        crate::silicone::paint_silicone_piece(
                            ui.painter(),
                            badge_rect,
                            CornerRadius::same(9),
                            badge_bg,
                            &pal,
                            false,
                            false,
                            false,
                        );
                        let icon_ink = pal.contrast_ink(badge_bg);
                        crate::silicone::paint_icon(
                            ui.painter(),
                            Pos2::new(badge_rect.center().x, badge_rect.center().y - 1.0),
                            13.5,
                            cat_icon,
                            icon_ink,
                        );
                        if let (Some(idx), Some(total)) = (item.part_index, item.part_total) {
                            pill(ui, &format!("{idx}/{total}"), pal.warning, theme);
                        }
                        if !item.status.is_finished() && item.priority != 0 {
                            let prio_color = if item.priority > 0 {
                                pal.success
                            } else {
                                pal.text_muted
                            };
                            pill(
                                ui,
                                tr_priority(lang, item.priority),
                                prio_color,
                                theme,
                            );
                        }
                        let name_resp = ui.add(
                            egui::Label::new(
                                RichText::new(&item.filename)
                                    .strong()
                                    .color(pal.text_primary),
                            )
                            .truncate()
                            .sense(Sense::click_and_drag()),
                        );
                        if attach_file_drag(name_resp, item, lang, true).clicked() {
                            toggle_select = true;
                        }
                    };

                    #[derive(Clone, Copy)]
                    enum CardBtn {
                        Trash,
                        Remove,
                        Folder,
                        Compress,
                        Extract,
                        Key,
                        Open,
                        PlayPause,
                        PrioUp,
                        PrioDown,
                    }

                    let mut draw_card_btn = |ui: &mut Ui, btn: CardBtn| match btn {
                        CardBtn::Trash => {
                            if crate::silicone::silicone_icon_button(
                                ui,
                                &pal,
                                crate::silicone::SiliconeIcon::Trash,
                                28.0,
                                false,
                                Some(pal.danger),
                                tr(lang, "Excluir da lista e do disco"),
                            )
                            .clicked()
                            {
                                self.delete_confirm_target =
                                    Some(DeleteConfirmTarget::Download(make_delete_download_entry(item)));
                            }
                        }
                        CardBtn::Remove => {
                            if crate::silicone::silicone_icon_button(
                                ui,
                                &pal,
                                crate::silicone::SiliconeIcon::Remove,
                                28.0,
                                false,
                                None,
                                tr(lang, "Remover da lista (mantém arquivo)"),
                            )
                            .clicked()
                            {
                                self.manager.remove_download(item.id, false);
                                self.selected_downloads.remove(&item.id);
                                if self.selected_id == Some(item.id) {
                                    self.selected_id = None;
                                }
                            }
                        }
                        CardBtn::Folder => {
                            if crate::silicone::silicone_icon_button(
                                ui,
                                &pal,
                                crate::silicone::SiliconeIcon::Folder,
                                28.0,
                                false,
                                None,
                                tr(lang, "Abrir pasta"),
                            )
                            .clicked()
                            {
                                let _ = open::that(&item.save_dir);
                            }
                        }
                        CardBtn::Compress => {
                            if is_compressible_video
                                && crate::silicone::silicone_icon_button(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeIcon::Compress,
                                    28.0,
                                    false,
                                    None,
                                    tr(lang, "Comprimir vídeo"),
                                )
                                .clicked()
                            {
                                self.open_video_compress_modal(
                                    Some(item.file_path.clone()),
                                    Some(item.id),
                                );
                            }
                        }
                        CardBtn::Extract => {
                            if is_archive {
                                if !item.status.is_finished() {
                                    let auto_tip = if eff_auto_extract {
                                        tr(lang, "Extrair após finalizar: Ativado (clique para desativar)")
                                    } else {
                                        tr(lang, "Extrair após finalizar: Desativado (clique para ativar)")
                                    };
                                    if crate::silicone::silicone_icon_button(
                                        ui,
                                        &pal,
                                        crate::silicone::SiliconeIcon::Extract,
                                        28.0,
                                        eff_auto_extract,
                                        None,
                                        auto_tip,
                                    )
                                    .clicked()
                                    {
                                        self.manager.set_extractor_override(
                                            item.id,
                                            eff_extractor.clone(),
                                            !eff_auto_extract,
                                        );
                                    }
                                } else if item.file_path.exists()
                                    && item.status != DownloadStatus::Extracting
                                    && crate::silicone::silicone_icon_button(
                                        ui,
                                        &pal,
                                        crate::silicone::SiliconeIcon::Extract,
                                        28.0,
                                        false,
                                        None,
                                        tr(lang, "Extrair arquivo"),
                                    )
                                    .clicked()
                                {
                                    self.manager.trigger_manual_extract(item.id, None);
                                }
                            }
                        }
                        CardBtn::Key => {
                            if is_archive
                                && crate::silicone::silicone_icon_button(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeIcon::Key,
                                    28.0,
                                    item.extract_password.is_some(),
                                    None,
                                    tr(lang, "Definir ou alterar senha de extração"),
                                )
                                .clicked()
                            {
                                self.pw_edit_input =
                                    item.extract_password.clone().unwrap_or_default();
                                self.pw_edit_focus = true;
                                self.pw_edit_show_chars = false;
                                self.pw_edit_target = Some(PasswordEditTarget::Download {
                                    id: item.id,
                                    name: item.filename.clone(),
                                    is_finished: item.status.is_finished(),
                                });
                            }
                        }
                        CardBtn::Open => {
                            if item.status.is_finished()
                                && item.file_path.exists()
                                && crate::silicone::silicone_icon_button(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeIcon::Open,
                                    28.0,
                                    false,
                                    None,
                                    tr(lang, "Abrir arquivo"),
                                )
                                .clicked()
                            {
                                let _ = open::that(&item.file_path);
                            }
                        }
                        CardBtn::PlayPause => {
                            if item.status.is_active() || item.status == DownloadStatus::Queued {
                                if crate::silicone::silicone_icon_button(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeIcon::Pause,
                                    28.0,
                                    false,
                                    None,
                                    tr(lang, "Pausar"),
                                )
                                .clicked()
                                {
                                    self.manager.pause_download(item.id);
                                }
                            } else if matches!(
                                item.status,
                                DownloadStatus::Paused | DownloadStatus::Failed(_)
                            ) && crate::silicone::silicone_icon_button(
                                ui,
                                &pal,
                                crate::silicone::SiliconeIcon::Play,
                                28.0,
                                true,
                                None,
                                tr(lang, "Retomar"),
                            )
                            .clicked()
                            {
                                self.manager.resume_download(item.id);
                            }
                        }
                        CardBtn::PrioUp => {
                            if !item.status.is_finished() {
                                let can_up = item.priority < MAX_DOWNLOAD_PRIORITY;
                                let cur_label = tr_priority(lang, item.priority);
                                ui.add_enabled_ui(can_up, |ui| {
                                    if crate::silicone::silicone_icon_button(
                                        ui,
                                        &pal,
                                        crate::silicone::SiliconeIcon::ArrowUp,
                                        28.0,
                                        false,
                                        None,
                                        &format!("Aumentar prioridade (Atual: {cur_label})"),
                                    )
                                    .clicked()
                                    {
                                        self.manager.adjust_download_priority(item.id, 1);
                                    }
                                });
                            }
                        }
                        CardBtn::PrioDown => {
                            if !item.status.is_finished() {
                                let can_down = item.priority > MIN_DOWNLOAD_PRIORITY;
                                let cur_label = tr_priority(lang, item.priority);
                                ui.add_enabled_ui(can_down, |ui| {
                                    if crate::silicone::silicone_icon_button(
                                        ui,
                                        &pal,
                                        crate::silicone::SiliconeIcon::ArrowDown,
                                        28.0,
                                        false,
                                        None,
                                        &format!("Diminuir prioridade (Atual: {cur_label})"),
                                    )
                                    .clicked()
                                    {
                                        self.manager.adjust_download_priority(item.id, -1);
                                    }
                                });
                            }
                        }
                    };

                    if card_w >= 540.0 {
                        egui::Sides::new().shrink_left().truncate().show(
                            ui,
                            |ui| draw_left(ui),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                for btn in [
                                    CardBtn::Trash,
                                    CardBtn::Remove,
                                    CardBtn::Folder,
                                    CardBtn::Compress,
                                    CardBtn::Extract,
                                    CardBtn::Key,
                                    CardBtn::Open,
                                    CardBtn::PlayPause,
                                    CardBtn::PrioUp,
                                    CardBtn::PrioDown,
                                ] {
                                    draw_card_btn(ui, btn);
                                }
                            },
                        );
                    } else {
                        ui.horizontal(|ui| draw_left(ui));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            for btn in [
                                CardBtn::PlayPause,
                                CardBtn::PrioUp,
                                CardBtn::PrioDown,
                                CardBtn::Open,
                                CardBtn::Key,
                                CardBtn::Extract,
                                CardBtn::Compress,
                                CardBtn::Folder,
                                CardBtn::Remove,
                                CardBtn::Trash,
                            ] {
                                draw_card_btn(ui, btn);
                            }
                        });
                    }
                    if check_changed {
                        if is_checked {
                            self.selected_downloads.insert(item.id);
                        } else {
                            self.selected_downloads.remove(&item.id);
                        }
                    }
                    if toggle_select {
                        self.selected_id = if is_selected { None } else { Some(item.id) };
                    }
                    ui.add_space(6.0);
                    crate::silicone::silicone_progress_bar(ui, &pal, frac, bar_color, 11.0);
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        let size_str = match item.total_bytes {
                            Some(tot) => format!("{} / {}", format_bytes(item.downloaded_bytes), format_bytes(tot)),
                            None => format_bytes(item.downloaded_bytes),
                        };
                        let status_tail = if item.eta_seconds.is_some() && !item.status.is_finished() {
                            format!("ETA {}", format_eta(item.eta_seconds))
                        } else {
                            tr_status(lang, &item.status).to_string()
                        };
                        ui.label(
                            RichText::new(format!(
                                "{size_str}  •  {}  •  {status_tail}",
                                format_speed(item.speed_bps)
                            ))
                            .small()
                            .color(pal.text_secondary),
                        );
                        if let Some(ref ex_status) = item.extraction_status {
                            let ex_color = if ex_status.starts_with("Erro")
                                || ex_status.starts_with("Senha")
                            {
                                pal.danger
                            } else if item.status == DownloadStatus::Extracting {
                                pal.accent
                            } else {
                                pal.success
                            };
                            ui.label(RichText::new("•").small().color(pal.text_muted));
                            ui.label(RichText::new(ex_status).small().color(ex_color));
                            if ex_status.starts_with("Senha")
                                && crate::silicone::silicone_small_pill_button(
                                    ui,
                                    &pal,
                                    tr(lang, "Informar Senha"),
                                )
                                .clicked()
                            {
                                self.pw_edit_input =
                                    item.extract_password.clone().unwrap_or_default();
                                self.pw_edit_focus = true;
                                self.pw_edit_show_chars = false;
                                self.pw_edit_target = Some(PasswordEditTarget::Download {
                                    id: item.id,
                                    name: item.filename.clone(),
                                    is_finished: item.status.is_finished(),
                                });
                            }
                        }
                        if item.status == DownloadStatus::Extracting {
                            ui.add_space(4.0);
                            if let Some(ex_frac) = item.extraction_progress {
                                let frac = ex_frac.clamp(0.0, 1.0);
                                crate::silicone::silicone_progress_bar_width(
                                    ui,
                                    &pal,
                                    frac,
                                    pal.accent,
                                    110.0,
                                    7.0,
                                );
                                ui.label(
                                    RichText::new(format!("{:.0}%", frac * 100.0))
                                        .small()
                                        .color(pal.text_muted),
                                );
                            } else {
                                let pulse =
                                    ((ui.input(|i| i.time) * 1.6).sin() * 0.5 + 0.5) as f32;
                                crate::silicone::silicone_progress_bar_width(
                                    ui,
                                    &pal,
                                    0.15 + pulse * 0.7,
                                    pal.accent,
                                    110.0,
                                    7.0,
                                );
                                ui.ctx().request_repaint();
                            }
                        }
                    });
                    if let Some(ref err) = item.error {
                        ui.add_space(3.0);
                        ui.add(
                            egui::Label::new(RichText::new(err).small().color(pal.danger))
                                .wrap(),
                        );
                    }
                    return;
                }
                let avail_w = ui.available_width();
                let scale = theme.font_scale.clamp(0.8, 1.4);
                let prio_extra = if !item.status.is_finished() { 64.0 } else { 0.0 };
                let single_row_needed = (if is_archive {
                    856.0
                } else if is_compressible_video {
                    756.0
                } else {
                    656.0
                } + prio_extra)
                    * scale;

                let render_action = |app: &mut Self, ui: &mut Ui, action: u8| match action {
                    0 => {
                        if item.status.is_active() || item.status == DownloadStatus::Queued {
                            if ui.button(tr(lang, "Pausar")).clicked() {
                                app.manager.pause_download(item.id);
                            }
                        } else if matches!(
                            item.status,
                            DownloadStatus::Paused | DownloadStatus::Failed(_)
                        ) {
                            if accent_button(ui, tr(lang, "Retomar"), theme).clicked() {
                                app.manager.resume_download(item.id);
                            }
                        }
                    }
                    1 if is_archive => {
                        let combo_label = if !item.status.is_finished() {
                            if !eff_auto_extract {
                                "Não extrair".to_string()
                            } else {
                                extractor_combo_label(
                                    eff_extractor.as_deref(),
                                    &default_ext_id,
                                    &extractors,
                                )
                            }
                        } else {
                            "Extrair com...".to_string()
                        };
                        let can_interact = item.status != DownloadStatus::Extracting;
                        ui.add_enabled_ui(can_interact, |ui| {
                            egui::ComboBox::from_id_salt(("ext_now", item.id))
                                .selected_text(combo_label)
                                .width(128.0)
                                .show_ui(ui, |ui| {
                                    let auto_selected =
                                        eff_auto_extract && eff_extractor.is_none();
                                    if ui
                                        .selectable_label(auto_selected, "Padrão (Auto)")
                                        .clicked()
                                    {
                                        app.manager.set_extractor_override(item.id, None, true);
                                        if item.status.is_finished() && item.file_path.exists() {
                                            app.manager.trigger_manual_extract(item.id, None);
                                        }
                                    }
                                    for prof in &extractors {
                                        if prof.detected && prof.enabled {
                                            let prof_selected = eff_auto_extract
                                                && eff_extractor.as_deref()
                                                    == Some(prof.id.as_str());
                                            if ui
                                                .selectable_label(prof_selected, &prof.name)
                                                .clicked()
                                            {
                                                app.manager.set_extractor_override(
                                                    item.id,
                                                    Some(prof.id.clone()),
                                                    true,
                                                );
                                                if item.status.is_finished()
                                                    && item.file_path.exists()
                                                {
                                                    app.manager.trigger_manual_extract(
                                                        item.id,
                                                        Some(prof.id.clone()),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    if !item.status.is_finished() {
                                        if ui
                                            .selectable_label(!eff_auto_extract, "Não extrair")
                                            .clicked()
                                        {
                                            app.manager
                                                .set_extractor_override(item.id, None, false);
                                        }
                                    }
                                });
                        });
                    }
                    2 if is_archive => {
                        let has_pw = item.extract_password.is_some();
                        let pw_btn_label = if has_pw { "Senha (OK)" } else { "Senha" };
                        if ui
                            .button(pw_btn_label)
                            .on_hover_text(tr(lang, "Definir ou alterar senha de extração"))
                            .clicked()
                        {
                            app.pw_edit_input = item.extract_password.clone().unwrap_or_default();
                            app.pw_edit_focus = true;
                            app.pw_edit_show_chars = false;
                            app.pw_edit_target = Some(PasswordEditTarget::Download {
                                id: item.id,
                                name: item.filename.clone(),
                                is_finished: item.status.is_finished(),
                            });
                        }
                    }
                    3 => {
                        if item.status.is_finished() && item.file_path.exists() {
                            if ui.button(tr(lang, "Abrir")).clicked() {
                                let _ = open::that(&item.file_path);
                            }
                        }
                    }
                    7 if is_compressible_video => {
                        if ui
                            .button(tr(lang, "Comprimir"))
                            .on_hover_text(tr(lang, "Comprimir vídeo"))
                            .clicked()
                        {
                            app.open_video_compress_modal(
                                Some(item.file_path.clone()),
                                Some(item.id),
                            );
                        }
                    }
                    4 => {
                        if ui.button(tr(lang, "Pasta")).clicked() {
                            let _ = open::that(&item.save_dir);
                        }
                    }
                    5 => {
                        if ui
                            .button(tr(lang, "Remover"))
                            .on_hover_text(tr(lang, "Remover da lista (mantém arquivo)"))
                            .clicked()
                        {
                            app.manager.remove_download(item.id, false);
                            app.selected_downloads.remove(&item.id);
                            if app.selected_id == Some(item.id) {
                                app.selected_id = None;
                            }
                        }
                    }
                    6 => {
                        if danger_outline_button(ui, tr(lang, "Excluir"), theme)
                            .on_hover_text(tr(lang, "Excluir da lista e do disco"))
                            .clicked()
                        {
                            app.delete_confirm_target =
                                Some(DeleteConfirmTarget::Download(make_delete_download_entry(item)));
                        }
                    }
                    _ => {}
                };
                let render_priority_controls = |app: &mut Self, ui: &mut Ui| {
                    if item.status.is_finished() {
                        return;
                    }
                    let cur_label = tr_priority(lang, item.priority);
                    let can_up = item.priority < MAX_DOWNLOAD_PRIORITY;
                    let can_down = item.priority > MIN_DOWNLOAD_PRIORITY;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        if priority_arrow_button(
                            ui,
                            false,
                            can_down,
                            &format!("Diminuir prioridade (Atual: {cur_label})"),
                            theme,
                        ) {
                            app.manager.adjust_download_priority(item.id, -1);
                        }
                        if priority_arrow_button(
                            ui,
                            true,
                            can_up,
                            &format!("Aumentar prioridade (Atual: {cur_label})"),
                            theme,
                        ) {
                            app.manager.adjust_download_priority(item.id, 1);
                        }
                    });
                };

                if avail_w >= single_row_needed {
                    let mut toggle_select = false;
                    let mut check_changed = false;
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            if styled_toggle(ui, &mut is_checked, "", theme)
                                .on_hover_text(tr(lang, "Selecionar para ações em lote"))
                                .changed()
                            {
                                check_changed = true;
                            }
                            pill(ui, tr_category(lang, item.category), to_c32(theme.accent), theme);
                            if let (Some(idx), Some(total)) = (item.part_index, item.part_total) {
                                pill(
                                    ui,
                                    &format!("Parte {idx}/{total}"),
                                    to_c32(theme.warning),
                                    theme,
                                );
                            }
                            pill(ui, tr_status(lang, &item.status), status_color, theme);
                            if !item.status.is_finished() && item.priority != 0 {
                                let prio_color = if item.priority > 0 {
                                    to_c32(theme.success)
                                } else {
                                    to_c32(theme.text_muted)
                                };
                                pill(
                                    ui,
                                    tr_priority(lang, item.priority),
                                    prio_color,
                                    theme,
                                );
                            }
                            let name_resp = ui.add(
                                egui::Label::new(
                                    RichText::new(&item.filename)
                                        .strong()
                                        .color(to_c32(theme.text_primary)),
                                )
                                .truncate()
                                .sense(Sense::click_and_drag()),
                            );
                            if attach_file_drag(name_resp, item, lang, true).clicked() {
                                toggle_select = true;
                            }
                        },
                        |ui| {
                            for action in [6, 5, 4, 7, 3, 2, 1, 0] {
                                render_action(self, ui, action);
                            }
                            render_priority_controls(self, ui);
                        },
                    );
                    if check_changed {
                        if is_checked {
                            self.selected_downloads.insert(item.id);
                        } else {
                            self.selected_downloads.remove(&item.id);
                        }
                    }
                    if toggle_select {
                        self.selected_id = if is_selected { None } else { Some(item.id) };
                    }
                } else {
                    ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .checkbox(&mut is_checked, "")
                                .on_hover_text(tr(lang, "Selecionar para ações em lote"))
                                .changed()
                            {
                                if is_checked {
                                    self.selected_downloads.insert(item.id);
                                } else {
                                    self.selected_downloads.remove(&item.id);
                                }
                            }
                            pill(ui, tr_category(lang, item.category), to_c32(theme.accent), theme);
                            let name_resp = ui.add(
                                egui::Label::new(
                                    RichText::new(&item.filename)
                                        .strong()
                                        .color(to_c32(theme.text_primary)),
                                )
                                .sense(Sense::click_and_drag()),
                            );
                            if attach_file_drag(name_resp, item, lang, true).clicked() {
                                self.selected_id = if is_selected { None } else { Some(item.id) };
                            }
                            if let (Some(idx), Some(total)) = (item.part_index, item.part_total) {
                                pill(
                                    ui,
                                    &format!("Parte {idx}/{total}"),
                                    to_c32(theme.warning),
                                    theme,
                                );
                            }
                            pill(ui, tr_status(lang, &item.status), status_color, theme);
                            if !item.status.is_finished() && item.priority != 0 {
                                let prio_color = if item.priority > 0 {
                                    to_c32(theme.success)
                                } else {
                                    to_c32(theme.text_muted)
                                };
                                pill(
                                    ui,
                                    tr_priority(lang, item.priority),
                                    prio_color,
                                    theme,
                                );
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            render_priority_controls(self, ui);
                            for action in [0, 1, 2, 3, 7, 4, 5, 6] {
                                render_action(self, ui, action);
                            }
                        });
                    });
                }

                ui.add_space(4.0);
                // Progress bar + live segmented chunks visualization
                let frac = item.progress_fraction();
                let bar = egui::ProgressBar::new(frac)
                    .desired_height(if theme.compact_mode { 5.0 } else { 7.0 })
                    .fill(if matches!(item.status, DownloadStatus::Failed(_)) {
                        to_c32(theme.error)
                    } else if item.status.is_finished() {
                        to_c32(theme.success)
                    } else {
                        to_c32(theme.accent)
                    });
                ui.add(bar);

                if theme.show_segment_bars && !item.segments.is_empty() && !item.status.is_finished() {
                    ui.add_space(3.0);
                    render_segments_strip(ui, item, theme);
                }

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let size_str = match item.total_bytes {
                        Some(tot) => format!(
                            "{} / {} ({:.1}%)",
                            format_bytes(item.downloaded_bytes),
                            format_bytes(tot),
                            frac * 100.0
                        ),
                        None => format_bytes(item.downloaded_bytes),
                    };
                    ui.label(RichText::new(size_str).small().color(to_c32(theme.text_muted)));
                    ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                    ui.label(
                        RichText::new(format_speed(item.speed_bps))
                            .small()
                            .strong()
                            .color(to_c32(theme.success)),
                    );
                    if item.eta_seconds.is_some() && !item.status.is_finished() {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(format!("ETA {}", format_eta(item.eta_seconds)))
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                    }
                    if item.kind == DownloadKind::Http && item.segments.len() > 1 {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(format!("{} conexões", item.segments.len()))
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                    }
                    if let Some(ref ti) = item.torrent_info {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(format!(
                                "Peers: {} ({} vistos)  UL {}  Ratio: {:.2}",
                                ti.peers_connected,
                                ti.peers_seen,
                                format_speed(item.upload_speed_bps),
                                ti.ratio
                            ))
                            .small()
                            .color(to_c32(theme.accent)),
                        );
                    }
                    if let Some(ref ex_status) = item.extraction_status {
                        let ex_is_err = ex_status.starts_with("Erro")
                            || ex_status.starts_with("Senha");
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(ex_status).small().color(if ex_is_err {
                                to_c32(theme.error)
                            } else {
                                to_c32(theme.success)
                            }),
                        );
                        if ex_status.starts_with("Senha") {
                            if ui.small_button(tr(lang, "Informar Senha")).clicked() {
                                self.pw_edit_input =
                                    item.extract_password.clone().unwrap_or_default();
                                self.pw_edit_focus = true;
                                self.pw_edit_show_chars = false;
                                self.pw_edit_target = Some(PasswordEditTarget::Download {
                                    id: item.id,
                                    name: item.filename.clone(),
                                    is_finished: item.status.is_finished(),
                                });
                            }
                        }
                        if item.status == DownloadStatus::Extracting {
                            ui.add_space(4.0);
                            if let Some(ex_frac) = item.extraction_progress {
                                let frac = ex_frac.clamp(0.0, 1.0);
                                ui.add(
                                    egui::ProgressBar::new(frac)
                                        .desired_width(96.0)
                                        .desired_height(6.0)
                                        .fill(to_c32(theme.accent)),
                                );
                                ui.label(
                                    RichText::new(format!("{:.0}%", frac * 100.0))
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                );
                            } else {
                                let pulse =
                                    ((ui.input(|i| i.time) * 1.6).sin() * 0.5 + 0.5) as f32;
                                ui.add(
                                    egui::ProgressBar::new(0.15 + pulse * 0.7)
                                        .desired_width(96.0)
                                        .desired_height(6.0)
                                        .fill(to_c32(theme.accent)),
                                );
                            }
                        }
                    }
                });
                if let Some(ref err) = item.error {
                    ui.add_space(3.0);
                    ui.add(
                        egui::Label::new(RichText::new(err).small().color(to_c32(theme.error)))
                            .wrap(),
                    );
                }

                if is_selected {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        RichText::new(format!("URL: {}", item.url))
                            .small()
                            .color(to_c32(theme.text_muted)),
                    );
                    ui.label(
                        RichText::new(format!("Destino: {}", item.file_path.display()))
                            .small()
                            .color(to_c32(theme.text_muted)),
                    );
                    if let Some(ref ti) = item.torrent_info {
                        if !ti.files.is_empty() {
                            ui.add_space(4.0);
                            ui.label(RichText::new("Arquivos do Torrent:").small().strong());
                            let mut changed = false;
                            let mut included_set: HashSet<usize> = ti
                                .files
                                .iter()
                                .filter(|f| f.included)
                                .map(|f| f.index)
                                .collect();
                            for f in ti.files.iter().take(12) {
                                let mut inc = f.included;
                                let pct = if f.size_bytes > 0 {
                                    (f.downloaded_bytes as f64 / f.size_bytes as f64) * 100.0
                                } else {
                                    0.0
                                };
                                if ui
                                    .checkbox(
                                        &mut inc,
                                        format!("{} ({}, {:.0}%)", f.path, format_bytes(f.size_bytes), pct),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                    if inc {
                                        included_set.insert(f.index);
                                    } else {
                                        included_set.remove(&f.index);
                                    }
                                }
                            }
                            if changed {
                                self.manager.set_torrent_files(item.id, included_set);
                            }
                        }
                    }
                }
            })
            .response;

        self.show_download_context_menu(
            ui,
            &card_resp,
            item,
            is_archive,
            is_compressible_video,
            theme,
            ui_style,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_download_context_menu(
        &mut self,
        ui: &mut Ui,
        card_resp: &egui::Response,
        item: &DownloadItem,
        is_archive: bool,
        is_compressible_video: bool,
        theme: &ThemeConfig,
        ui_style: UiStyle,
    ) {
        let secondary_click =
            card_resp.contains_pointer() && ui.input(|i| i.pointer.secondary_clicked());
        if secondary_click {
            let pos = ui
                .input(|i| i.pointer.interact_pos())
                .unwrap_or_else(|| card_resp.rect.center());
            self.active_context_menu = Some(DownloadContextMenuState {
                id: item.id,
                pos,
                entered: false,
            });
        }

        let Some(menu_state) = self.active_context_menu.as_ref().filter(|m| m.id == item.id) else {
            return;
        };
        let open_pos = menu_state.pos;
        let already_entered = menu_state.entered;

        let ctx_id = ui.make_persistent_id(("dl_ctx_menu_area", item.id));
        let frame = if ui_style.is_silicone() {
            crate::silicone::silicone_panel_frame_for_style(theme, ui_style, Margin::same(8))
        } else {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::same(8), 10)
        };

        let lang = self.lang();
        let file_exists = item.file_path.exists();
        let is_printable = file_exists && crate::taskbar::is_printable_file(&item.file_path);
        let mut action_taken = false;

        let area_resp = egui::Area::new(ctx_id)
            .order(egui::Order::Foreground)
            .fixed_pos(open_pos)
            .constrain(true)
            .show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.set_width(214.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let pal = if ui_style.is_silicone() {
                        Some(crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style))
                    } else {
                        None
                    };

                    let mut ctx_item = |ui: &mut Ui, label: &str, danger: bool| -> bool {
                        let clicked = if let Some(ref p) = pal {
                            let w = ui.available_width().max(160.0);
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if ui.is_rect_visible(rect) {
                                let hovered = resp.hovered();
                                let pressed = resp.is_pointer_button_down_on();
                                let cr = CornerRadius::same(14);
                                if hovered || pressed {
                                    let fill = if danger {
                                        crate::silicone::mix(p.surface_elevated, p.danger, 0.16)
                                    } else {
                                        p.surface_elevated
                                    };
                                    crate::silicone::paint_silicone_piece(
                                        ui.painter(),
                                        rect,
                                        cr,
                                        fill,
                                        p,
                                        hovered,
                                        pressed,
                                        false,
                                    );
                                }
                                let y_shift = if pressed {
                                    1.5
                                } else if hovered {
                                    -1.0
                                } else {
                                    0.0
                                };
                                let ink = if danger { p.danger } else { p.text_primary };
                                ui.painter().text(
                                    Pos2::new(rect.min.x + 12.0, rect.center().y + y_shift - 0.5),
                                    egui::Align2::LEFT_CENTER,
                                    label,
                                    egui::FontId::proportional(12.5),
                                    ink,
                                );
                            }
                            resp.clicked()
                        } else {
                            let rich = if danger {
                                RichText::new(label).color(to_c32(theme.error))
                            } else {
                                RichText::new(label).color(to_c32(theme.text_primary))
                            };
                            ui.add_sized([ui.available_width(), 26.0], egui::Button::new(rich))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                        };
                        if clicked {
                            action_taken = true;
                        }
                        clicked
                    };

                    // Block 1: File & Type-specific actions
                    if file_exists {
                        if ctx_item(ui, tr(lang, "Abrir"), false) {
                            let _ = open::that(&item.file_path);
                        }
                        if ctx_item(ui, tr(lang, "Abrir com..."), false) {
                            crate::taskbar::open_file_with(&item.file_path);
                        }
                        if is_archive {
                            if item.status != DownloadStatus::Extracting
                                && ctx_item(ui, tr(lang, "Extrair"), false)
                            {
                                self.manager.trigger_manual_extract(item.id, None);
                            }
                            if ctx_item(ui, tr(lang, "Definir ou alterar senha de extração"), false) {
                                self.pw_edit_input = item.extract_password.clone().unwrap_or_default();
                                self.pw_edit_focus = true;
                                self.pw_edit_show_chars = false;
                                self.pw_edit_target = Some(PasswordEditTarget::Download {
                                    id: item.id,
                                    name: item.filename.clone(),
                                    is_finished: item.status.is_finished(),
                                });
                            }
                        }
                        if is_printable && ctx_item(ui, tr(lang, "Imprimir"), false) {
                            if !crate::taskbar::print_file(&item.file_path) {
                                self.manager
                                    .push_notice("Nenhum aplicativo padrão configurado para imprimir este tipo de arquivo.");
                            }
                        }
                        if is_compressible_video && ctx_item(ui, tr(lang, "Comprimir vídeo"), false) {
                            self.open_video_compress_modal(Some(item.file_path.clone()), Some(item.id));
                        }
                        if ctx_item(ui, tr(lang, "Mostrar na pasta"), false) {
                            #[cfg(windows)]
                            {
                                let norm = item.file_path.to_string_lossy().to_string();
                                if std::process::Command::new("explorer.exe")
                                    .arg(format!("/select,{norm}"))
                                    .spawn()
                                    .is_err()
                                {
                                    let _ = open::that(&item.save_dir);
                                }
                            }
                            #[cfg(not(windows))]
                            {
                                let _ = open::that(&item.save_dir);
                            }
                        }
                        ui.separator();
                    }

                    // Block 2: Transfer & Clipboard
                    if item.status.is_active() || item.status == DownloadStatus::Queued {
                        if ctx_item(ui, tr(lang, "Pausar"), false) {
                            self.manager.pause_download(item.id);
                        }
                    } else if matches!(item.status, DownloadStatus::Paused | DownloadStatus::Failed(_))
                        && ctx_item(ui, tr(lang, "Retomar"), false)
                    {
                        self.manager.resume_download(item.id);
                    }
                    if file_exists && ctx_item(ui, tr(lang, "Copiar arquivo (Ctrl+C)"), false) {
                        if crate::taskbar::copy_files_to_clipboard(&[item.file_path.clone()], false) {
                            self.manager
                                .push_notice("1 arquivo copiado para a área de transferência.");
                        }
                    }
                    if file_exists && ctx_item(ui, tr(lang, "Recortar arquivo (Ctrl+X)"), false) {
                        if crate::taskbar::copy_files_to_clipboard(&[item.file_path.clone()], true) {
                            self.manager
                                .push_notice("1 arquivo recortado — cole no Explorador para mover.");
                        }
                    }
                    if file_exists && ctx_item(ui, tr(lang, "Copiar caminho"), false) {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(item.file_path.to_string_lossy().to_string());
                        }
                    }
                    if ctx_item(ui, tr(lang, "Copiar URL"), false) {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(item.url.clone());
                        }
                    }

                    ui.separator();

                    // Block 3: Properties & Removal
                    if file_exists && ctx_item(ui, tr(lang, "Propriedades"), false) {
                        crate::taskbar::show_file_properties(&item.file_path);
                    }
                    if ctx_item(ui, tr(lang, "Remover só da lista"), false) {
                        self.manager.remove_download(item.id, false);
                        self.selected_downloads.remove(&item.id);
                        if self.selected_id == Some(item.id) {
                            self.selected_id = None;
                        }
                    }
                    if ctx_item(ui, tr(lang, "Excluir do disco"), true) {
                        self.delete_confirm_target =
                            Some(DeleteConfirmTarget::Download(make_delete_download_entry(item)));
                    }
                });
            });

        let menu_rect = area_resp.response.rect;
        let (esc_pressed, pointer_pos, primary_pressed, any_clicked_outside) = ui.input(|i| {
            let pos = i.pointer.hover_pos().or_else(|| i.pointer.interact_pos());
            let inside_rect = pos.is_some_and(|p| menu_rect.contains(p));
            let clicked_outside = !secondary_click
                && (i.pointer.primary_clicked() || i.pointer.secondary_clicked())
                && !inside_rect;
            (
                i.key_pressed(egui::Key::Escape),
                pos,
                i.pointer.primary_pressed(),
                clicked_outside,
            )
        });

        let pointer_inside_relaxed =
            pointer_pos.is_some_and(|p| menu_rect.expand(16.0).contains(p));
        let new_entered = already_entered || pointer_pos.is_some_and(|p| menu_rect.expand(4.0).contains(p));
        let left_after_enter = new_entered && !pointer_inside_relaxed && !primary_pressed;
        let drifted_away = !new_entered
            && pointer_pos.is_some_and(|p| p.distance(open_pos) > 72.0)
            && !primary_pressed;

        if action_taken || esc_pressed || any_clicked_outside || left_after_enter || drifted_away {
            self.active_context_menu = None;
        } else if let Some(ref mut st) = self.active_context_menu {
            st.entered = new_entered;
        }
    }

    fn render_packages_view(&mut self, ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
        let is_glass = crate::glass::active_ui_style(ui.ctx()) == UiStyle::LiquidGlass;
        ui.heading(if is_glass {
            "Pacotes Multi-Parte"
        } else {
            "Pacotes Multi-Parte (Estilo JDownloader 2)"
        });
        if !is_glass {
            ui.label(
                RichText::new(
                    "Arquivos divididos (.part1.rar, .7z.001, .zip.001, .z01/.zip) são agrupados em pacotes e extraídos automaticamente apenas quando todas as partes terminam.",
                )
                .small()
                .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(10.0);

        let valid_pkg_ids: HashSet<PackageId> = snap.packages.iter().map(|p| p.id).collect();
        self.selected_packages.retain(|id| valid_pkg_ids.contains(id));

        if snap.packages.is_empty() {
            render_empty_state(
                ui,
                if is_glass {
                    "Nenhum pacote"
                } else {
                    "Nenhum pacote multi-parte ainda"
                },
                "Cole vários links no LinkGrabber para agrupar automaticamente partes divididas e configurar extração automática.",
                theme,
            );
            return;
        }

        let pkg_ids: Vec<PackageId> = snap.packages.iter().map(|p| p.id).collect();
        let selected_pkgs: Vec<&vortex_core::model::DownloadPackage> = snap
            .packages
            .iter()
            .filter(|p| self.selected_packages.contains(&p.id))
            .collect();
        let pkg_sel_count = selected_pkgs.len();
        let pkg_total = snap.packages.len();
        let mut all_pkgs_selected = pkg_total > 0 && pkg_sel_count == pkg_total;
        let partial_pkgs_selected = pkg_sel_count > 0 && pkg_sel_count < pkg_total;

        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let pkg_bulk_frame = if ui_style.is_modern() {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::symmetric(12, 6), 14)
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 6))
        };
        pkg_bulk_frame.show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let master_cb = egui::Checkbox::new(&mut all_pkgs_selected, "")
                        .indeterminate(partial_pkgs_selected);
                    if ui
                        .add(master_cb)
                        .on_hover_text("Selecionar ou desmarcar todos os pacotes")
                        .changed()
                    {
                        toggle_visible_selection(
                            &mut self.selected_packages,
                            &pkg_ids,
                            all_pkgs_selected,
                        );
                    }

                    let summary = if pkg_sel_count == 0 {
                        format!("Selecionar todos ({pkg_total})")
                    } else {
                        format!("{pkg_sel_count} de {pkg_total} pacote(s) selecionado(s)")
                    };
                    ui.label(
                        RichText::new(summary)
                            .small()
                            .color(if pkg_sel_count > 0 {
                                to_c32(theme.text_primary)
                            } else {
                                to_c32(theme.text_muted)
                            }),
                    );

                    if pkg_sel_count > 0 {
                        if accent_button(
                            ui,
                            format!("Retomar ({pkg_sel_count})"),
                            theme,
                        )
                        .on_hover_text("Retomar todas as partes dos pacotes selecionados")
                        .clicked()
                        {
                            for pkg in &selected_pkgs {
                                for pid in &pkg.item_ids {
                                    self.manager.resume_download(*pid);
                                }
                            }
                        }
                        if styled_button(ui, format!("Pausar ({pkg_sel_count})"), theme)
                            .on_hover_text("Pausar todas as partes dos pacotes selecionados")
                            .clicked()
                        {
                            for pkg in &selected_pkgs {
                                for pid in &pkg.item_ids {
                                    self.manager.pause_download(*pid);
                                }
                            }
                        }
                        if styled_button(ui, format!("Remover ({pkg_sel_count})"), theme)
                            .on_hover_text("Remover pacotes selecionados da lista (mantém arquivos no disco)")
                            .clicked()
                        {
                            for pkg in &selected_pkgs {
                                self.manager.remove_package(pkg.id, false);
                                self.selected_packages.remove(&pkg.id);
                                for pid in &pkg.item_ids {
                                    self.selected_downloads.remove(pid);
                                    if self.selected_id == Some(*pid) {
                                        self.selected_id = None;
                                    }
                                }
                            }
                        }
                        if danger_outline_button(
                            ui,
                            format!("Excluir ({pkg_sel_count})"),
                            theme,
                        )
                        .on_hover_text("Remover pacotes selecionados da lista e excluir arquivos do disco")
                        .clicked()
                        {
                            let entries: Vec<DeletePackageEntry> = selected_pkgs
                                .iter()
                                .map(|pkg| DeletePackageEntry {
                                    id: pkg.id,
                                    name: pkg.name.clone(),
                                    save_dir: pkg.save_dir.clone(),
                                    part_count: pkg.item_ids.len(),
                                })
                                .collect();
                            self.delete_confirm_target = if entries.len() == 1 {
                                Some(DeleteConfirmTarget::Package(entries.into_iter().next().unwrap()))
                            } else {
                                Some(DeleteConfirmTarget::Packages(entries))
                            };
                        }
                        if ui
                            .button("Limpar")
                            .on_hover_text("Desmarcar seleção")
                            .clicked()
                        {
                            self.selected_packages.clear();
                        }
                    }
                });
            });
        ui.add_space(6.0);

        let (default_ext_id, extractors) = {
            let s = self.manager.settings.read();
            (s.default_extractor_id.clone(), s.extractors.clone())
        };

        ScrollArea::vertical().show(ui, |ui| {
            for pkg in &snap.packages {
                let parts: Vec<&DownloadItem> = pkg
                    .item_ids
                    .iter()
                    .filter_map(|id| snap.downloads.iter().find(|d| d.id == *id))
                    .collect();
                let total_bytes: u64 = parts.iter().filter_map(|p| p.total_bytes).sum();
                let dl_bytes: u64 = parts.iter().map(|p| p.downloaded_bytes).sum();
                let speed_bps: u64 = parts.iter().map(|p| p.speed_bps).sum();
                let done_count = parts.iter().filter(|p| p.status.is_finished()).count();
                let frac = if total_bytes > 0 {
                    (dl_bytes as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32
                } else if !parts.is_empty() && done_count == parts.len() {
                    1.0
                } else {
                    0.0
                };
                let expanded = self.expanded_packages.contains(&pkg.id);
                let mut pkg_checked = self.selected_packages.contains(&pkg.id);
                let accent = to_c32(theme.accent);
                let pkg_stroke = if pkg_checked {
                    Stroke::new(
                        1.25,
                        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 170),
                    )
                } else {
                    Stroke::new(1.0, to_c32(theme.border))
                };

                let ui_style = crate::glass::active_ui_style(ui.ctx());
                let mut pkg_frame = crate::glass::card_frame(theme, ui_style, Margin::same(14));
                if ui_style == UiStyle::Classic {
                    pkg_frame = pkg_frame.stroke(pkg_stroke);
                } else if ui_style.is_silicone() && pkg_checked {
                    pkg_frame = pkg_frame.fill(crate::silicone::silicone_selected_card_fill(theme));
                } else if pkg_checked {
                    pkg_frame = pkg_frame.fill(crate::glass::glass_selected_card_fill(theme, 0.14));
                }
                pkg_frame.show(ui, |ui| {
                        let avail_w = ui.available_width();
                        let scale = theme.font_scale.clamp(0.8, 1.4);
                        let single_row_needed = 946.0 * scale;
                        let pkg_all_done = !parts.is_empty()
                            && parts.iter().all(|p| p.status == DownloadStatus::Completed);
                        let pkg_extracting = pkg
                            .extraction_status
                            .as_deref()
                            .is_some_and(|s| s.starts_with("Extraindo"))
                            || parts
                                .iter()
                                .any(|p| p.status == DownloadStatus::Extracting);

                        let render_pkg_action = |app: &mut Self, ui: &mut Ui, action: u8| match action
                        {
                            0 => {
                                if accent_button(ui, "Retomar Pacote", theme).clicked() {
                                    for p in &parts {
                                        app.manager.resume_download(p.id);
                                    }
                                }
                            }
                            1 => {
                                if styled_button(ui, "Pausar Pacote", theme).clicked() {
                                    for p in &parts {
                                        app.manager.pause_download(p.id);
                                    }
                                }
                            }
                            2 => {
                                let pw_label = if pkg.extract_password.is_some() {
                                    "Senha (OK)"
                                } else {
                                    "Senha"
                                };
                                if styled_button(ui, pw_label, theme)
                                    .on_hover_text("Definir senha para extração deste pacote")
                                    .clicked()
                                {
                                    app.pw_edit_input =
                                        pkg.extract_password.clone().unwrap_or_default();
                                    app.pw_edit_focus = true;
                                    app.pw_edit_show_chars = false;
                                    app.pw_edit_target = Some(PasswordEditTarget::Package {
                                        id: pkg.id,
                                        name: pkg.name.clone(),
                                        all_finished: pkg_all_done,
                                    });
                                }
                            }
                            3 => {
                                let pkg_combo_label = if !pkg_all_done {
                                    if !pkg.auto_extract {
                                        "Não extrair".to_string()
                                    } else {
                                        extractor_combo_label(
                                            pkg.extractor_id.as_deref(),
                                            &default_ext_id,
                                            &extractors,
                                        )
                                    }
                                } else {
                                    "Extrair com...".to_string()
                                };
                                ui.add_enabled_ui(!pkg_extracting, |ui| {
                                    if ui_style.is_silicone() {
                                        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                                        crate::silicone::silicone_dropdown(
                                            ui,
                                            ("pkg_ext_now", pkg.id),
                                            theme,
                                            &pkg_combo_label,
                                            136.0,
                                            |ui| {
                                                let auto_selected =
                                                    pkg.auto_extract && pkg.extractor_id.is_none();
                                                if crate::silicone::silicone_dropdown_item(
                                                    ui,
                                                    &pal,
                                                    "Padrão (Auto)",
                                                    auto_selected,
                                                )
                                                .clicked()
                                                {
                                                    app.manager
                                                        .set_package_extractor(pkg.id, None, true);
                                                    if pkg_all_done {
                                                        app.manager
                                                            .trigger_package_extract(pkg.id, None);
                                                    }
                                                }
                                                for prof in &extractors {
                                                    if prof.detected && prof.enabled {
                                                        let prof_selected = pkg.auto_extract
                                                            && pkg.extractor_id.as_deref()
                                                                == Some(prof.id.as_str());
                                                        if crate::silicone::silicone_dropdown_item(
                                                            ui,
                                                            &pal,
                                                            &prof.name,
                                                            prof_selected,
                                                        )
                                                        .clicked()
                                                        {
                                                            app.manager.set_package_extractor(
                                                                pkg.id,
                                                                Some(prof.id.clone()),
                                                                true,
                                                            );
                                                            if pkg_all_done {
                                                                app.manager.trigger_package_extract(
                                                                    pkg.id, None,
                                                                );
                                                            }
                                                        }
                                                    }
                                                }
                                                if !pkg_all_done
                                                    && crate::silicone::silicone_dropdown_item(
                                                        ui,
                                                        &pal,
                                                        "Não extrair",
                                                        !pkg.auto_extract,
                                                    )
                                                    .clicked()
                                                {
                                                    app.manager
                                                        .set_package_extractor(pkg.id, None, false);
                                                }
                                            },
                                        );
                                    } else {
                                        egui::ComboBox::from_id_salt(("pkg_ext_now", pkg.id))
                                            .selected_text(pkg_combo_label)
                                            .width(128.0)
                                            .show_ui(ui, |ui| {
                                                let auto_selected =
                                                    pkg.auto_extract && pkg.extractor_id.is_none();
                                                if ui
                                                    .selectable_label(auto_selected, "Padrão (Auto)")
                                                    .clicked()
                                                {
                                                    app.manager
                                                        .set_package_extractor(pkg.id, None, true);
                                                    if pkg_all_done {
                                                        app.manager
                                                            .trigger_package_extract(pkg.id, None);
                                                    }
                                                }
                                                for prof in &extractors {
                                                    if prof.detected && prof.enabled {
                                                        let prof_selected = pkg.auto_extract
                                                            && pkg.extractor_id.as_deref()
                                                                == Some(prof.id.as_str());
                                                        if ui
                                                            .selectable_label(prof_selected, &prof.name)
                                                            .clicked()
                                                        {
                                                            app.manager.set_package_extractor(
                                                                pkg.id,
                                                                Some(prof.id.clone()),
                                                                true,
                                                            );
                                                            if pkg_all_done {
                                                                app.manager.trigger_package_extract(
                                                                    pkg.id, None,
                                                                );
                                                            }
                                                        }
                                                    }
                                                }
                                                if !pkg_all_done {
                                                    if ui
                                                        .selectable_label(
                                                            !pkg.auto_extract,
                                                            "Não extrair",
                                                        )
                                                        .clicked()
                                                    {
                                                        app.manager
                                                            .set_package_extractor(pkg.id, None, false);
                                                    }
                                                }
                                            });
                                    }
                                });
                            }
                            4 => {
                                if pkg_all_done {
                                    if styled_button(ui, "Extrair", theme).clicked() {
                                        app.manager.trigger_package_extract(pkg.id, None);
                                    }
                                }
                            }
                            5 => {
                                if styled_button(ui, "Pasta", theme).clicked() {
                                    let _ = open::that(&pkg.save_dir);
                                }
                            }
                            6 => {
                                if styled_button(ui, "Remover", theme)
                                    .on_hover_text("Remover pacote da lista (mantém arquivos no disco)")
                                    .clicked()
                                {
                                    app.manager.remove_package(pkg.id, false);
                                    app.selected_packages.remove(&pkg.id);
                                    for pid in &pkg.item_ids {
                                        app.selected_downloads.remove(pid);
                                        if app.selected_id == Some(*pid) {
                                            app.selected_id = None;
                                        }
                                    }
                                }
                            }
                            7 => {
                                if danger_outline_button(ui, "Excluir", theme)
                                    .on_hover_text("Remover pacote da lista e excluir arquivos do disco")
                                    .clicked()
                                {
                                    app.delete_confirm_target =
                                        Some(DeleteConfirmTarget::Package(DeletePackageEntry {
                                            id: pkg.id,
                                            name: pkg.name.clone(),
                                            save_dir: pkg.save_dir.clone(),
                                            part_count: parts.len(),
                                        }));
                                }
                            }
                            _ => {}
                        };

                        if avail_w >= single_row_needed {
                            let mut toggle_expand = false;
                            let mut pkg_check_changed = false;
                            egui::Sides::new().shrink_left().truncate().show(
                                ui,
                                |ui| {
                                    if ui
                                        .checkbox(&mut pkg_checked, "")
                                        .on_hover_text("Selecionar pacote para ações em lote")
                                        .changed()
                                    {
                                        pkg_check_changed = true;
                                    }
                                    if ui
                                        .button(if expanded { "[-]" } else { "[+]" })
                                        .clicked()
                                    {
                                        toggle_expand = true;
                                    }
                                    pill(
                                        ui,
                                        &format!("{done_count}/{} partes", parts.len()),
                                        to_c32(theme.accent),
                                        theme,
                                    );
                                    if !pkg.missing_parts.is_empty() {
                                        pill(
                                            ui,
                                            &format!("Faltando partes: {:?}", pkg.missing_parts),
                                            to_c32(theme.error),
                                            theme,
                                        );
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&pkg.name).strong().size(15.0),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&pkg.name);
                                },
                                |ui| {
                                    for action in [7, 6, 5, 4, 3, 2, 1, 0] {
                                        render_pkg_action(self, ui, action);
                                    }
                                },
                            );
                            if pkg_check_changed {
                                if pkg_checked {
                                    self.selected_packages.insert(pkg.id);
                                } else {
                                    self.selected_packages.remove(&pkg.id);
                                }
                            }
                            if toggle_expand {
                                if expanded {
                                    self.expanded_packages.remove(&pkg.id);
                                } else {
                                    self.expanded_packages.insert(pkg.id);
                                }
                            }
                        } else {
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .checkbox(&mut pkg_checked, "")
                                        .on_hover_text("Selecionar pacote para ações em lote")
                                        .changed()
                                    {
                                        if pkg_checked {
                                            self.selected_packages.insert(pkg.id);
                                        } else {
                                            self.selected_packages.remove(&pkg.id);
                                        }
                                    }
                                    if ui
                                        .button(if expanded { "[-]" } else { "[+]" })
                                        .clicked()
                                    {
                                        if expanded {
                                            self.expanded_packages.remove(&pkg.id);
                                        } else {
                                            self.expanded_packages.insert(pkg.id);
                                        }
                                    }
                                    ui.label(RichText::new(&pkg.name).strong().size(15.0));
                                    pill(
                                        ui,
                                        &format!("{done_count}/{} partes", parts.len()),
                                        to_c32(theme.accent),
                                        theme,
                                    );
                                    if !pkg.missing_parts.is_empty() {
                                        pill(
                                            ui,
                                            &format!("Faltando partes: {:?}", pkg.missing_parts),
                                            to_c32(theme.error),
                                            theme,
                                        );
                                    }
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    for action in [0, 1, 2, 3, 4, 5, 6, 7] {
                                        render_pkg_action(self, ui, action);
                                    }
                                });
                            });
                        }

                        ui.add_space(6.0);
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_height(8.0)
                                .fill(to_c32(theme.accent)),
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} / {} • {}",
                                    format_bytes(dl_bytes),
                                    format_bytes(total_bytes),
                                    format_speed(speed_bps)
                                ))
                                .small()
                                .color(to_c32(theme.text_muted)),
                            );
                            if let Some(ref st) = pkg.extraction_status {
                                let pkg_ex_err = st.starts_with("Erro") || st.starts_with("Senha");
                                ui.label(
                                    RichText::new(format!("• {st}")).small().color(if pkg_ex_err {
                                        to_c32(theme.error)
                                    } else {
                                        to_c32(theme.success)
                                    }),
                                );
                                if st.starts_with("Senha") {
                                    let pkg_all_done = !parts.is_empty()
                                        && parts
                                            .iter()
                                            .all(|p| p.status == DownloadStatus::Completed);
                                    if ui.small_button("Informar Senha").clicked() {
                                        self.pw_edit_input =
                                            pkg.extract_password.clone().unwrap_or_default();
                                        self.pw_edit_focus = true;
                                        self.pw_edit_show_chars = false;
                                        self.pw_edit_target = Some(PasswordEditTarget::Package {
                                            id: pkg.id,
                                            name: pkg.name.clone(),
                                            all_finished: pkg_all_done,
                                        });
                                    }
                                }
                                if let Some(ex_frac) = pkg.extraction_progress {
                                    let frac = ex_frac.clamp(0.0, 1.0);
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::ProgressBar::new(frac)
                                            .desired_width(96.0)
                                            .desired_height(6.0)
                                            .fill(to_c32(theme.accent)),
                                    );
                                    ui.label(
                                        RichText::new(format!("{:.0}%", frac * 100.0))
                                            .small()
                                            .color(to_c32(theme.text_muted)),
                                    );
                                }
                            } else if pkg.auto_extract {
                                let ext_id = pkg
                                    .extractor_id
                                    .as_deref()
                                    .unwrap_or(default_ext_id.as_str());
                                let ext_name = extractor_display_name(ext_id, &extractors);
                                ui.label(
                                    RichText::new(format!("• Extração automática ({ext_name})"))
                                        .small()
                                        .color(to_c32(theme.accent)),
                                );
                            }
                        });

                        if expanded {
                            ui.add_space(6.0);
                            if !ui_style.is_silicone() {
                                ui.separator();
                            }
                            for p in parts {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&p.filename).small());
                                    ui.label(
                                        RichText::new(format!(
                                            "{:.0}% - {}",
                                            p.progress_fraction() * 100.0,
                                            p.status.label()
                                        ))
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                    );
                                });
                            }
                        }
                    });
                ui.add_space(8.0);
            }
        });
    }

    fn render_link_grabber_view(&mut self, ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
        let lang = self.lang();
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        ui.heading(if is_glass {
            "LinkGrabber"
        } else {
            "LinkGrabber — Captura em Lote & Multi-Parte"
        });
        if !is_glass {
            ui.label(
                RichText::new(
                    "Cole texto de páginas, listas de links (.part1.rar, .part2.rar, .7z.001...), páginas de hosters (FileDitch, Pixeldrain, Gofile, Buzzheavier) ou páginas com vários botões DOWNLOAD. O VortexDL resolve links intermediários, verifica disponibilidade e agrupa pacotes automaticamente.",
                )
                .small()
                .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(8.0);

        crate::glass::card_frame(theme, ui_style, Margin::same(12))
            .show(ui, |ui| {
                styled_text_edit_multiline(
                    ui,
                    "grabber_input_edit",
                    &mut self.grabber_input,
                    if is_glass {
                        "Cole os links aqui..."
                    } else {
                        "Cole aqui múltiplas URLs (ex: arquivo.part1.rar, arquivo.part2.rar, arquivo.part3.rar)..."
                    },
                    5,
                    f32::INFINITY,
                    false,
                    theme,
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, tr(lang, "Analisar Links"), theme).clicked() {
                        let txt = self.grabber_input.clone();
                        self.manager.probe_text_into_grabber(txt, HashMap::new());
                    }
                    if styled_button(ui, tr(lang, "Colar da Área de Transferência"), theme).clicked() {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if let Ok(t) = cb.get_text() {
                                self.grabber_input = t;
                            }
                        }
                    }
                    if styled_button(ui, tr(lang, "Limpar Lista"), theme).clicked() {
                        self.manager.grabbed_links.write().clear();
                    }
                });
            });

        ui.add_space(10.0);

        // Package options bar
        let extractors = self.manager.settings.read().extractors.clone();
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let grabber_opts_frame = if ui_style.is_modern() {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::same(14), 16)
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .corner_radius(CornerRadius::same(theme.corner_radius as u8))
                .inner_margin(Margin::same(12))
        };
        grabber_opts_frame.show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label(tr(lang, "Destino:"));
                    styled_text_edit(
                        ui,
                        "grabber_save_dir_input",
                        &mut self.grabber_save_dir,
                        "",
                        260.0,
                        false,
                        theme,
                    );
                    if styled_button(ui, tr(lang, "Procurar"), theme).clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.grabber_save_dir = folder.to_string_lossy().to_string();
                        }
                    }

                    let grab_ext_lbl = extractor_display_name(&self.grabber_extractor_id, &extractors);
                    if ui_style.is_silicone() {
                        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                        crate::silicone::silicone_dropdown(
                            ui,
                            "grabber_ext",
                            theme,
                            &grab_ext_lbl,
                            160.0,
                            |ui| {
                                if crate::silicone::silicone_dropdown_item(
                                    ui,
                                    &pal,
                                    "Auto (Melhor)",
                                    self.grabber_extractor_id == "auto",
                                )
                                .clicked()
                                {
                                    self.grabber_extractor_id = "auto".into();
                                }
                                for prof in &extractors {
                                    if prof.enabled {
                                        let label = if prof.detected {
                                            prof.name.clone()
                                        } else {
                                            format!("{} (não detectado)", prof.name)
                                        };
                                        if crate::silicone::silicone_dropdown_item(
                                            ui,
                                            &pal,
                                            &label,
                                            self.grabber_extractor_id == prof.id,
                                        )
                                        .clicked()
                                        {
                                            self.grabber_extractor_id = prof.id.clone();
                                        }
                                    }
                                }
                            },
                        );
                    } else {
                        egui::ComboBox::from_id_salt("grabber_ext")
                            .selected_text(grab_ext_lbl)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.grabber_extractor_id, "auto".into(), "Auto (Melhor)");
                                for prof in &extractors {
                                    if prof.enabled {
                                        let label = if prof.detected {
                                            prof.name.clone()
                                        } else {
                                            format!("{} (não detectado)", prof.name)
                                        };
                                        ui.selectable_value(&mut self.grabber_extractor_id, prof.id.clone(), label);
                                    }
                                }
                            });
                    }

                    styled_text_edit(
                        ui,
                        "grabber_pw_input",
                        &mut self.grabber_password,
                        "Senha do arquivo (opcional)",
                        160.0,
                        false,
                        theme,
                    );
                });
                ui.add_space(8.0);
                centered_wrap_row(ui, 14.0, 8.0, |ui| {
                    styled_toggle(ui, &mut self.grabber_auto_extract, "Auto-extrair pacote ao concluir", theme);
                    styled_toggle(ui, &mut self.grabber_delete_archives, "Apagar .part após extrair", theme);
                    let mut ignore_non_part = self.manager.settings.read().grabber_ignore_non_part;
                    if styled_toggle(ui, &mut ignore_non_part, "Ignorar links sem Parte", theme)
                        .on_hover_text(
                            "Descarta e oculta links que não foram detectados como Parte (#1, #2, ...)",
                        )
                        .changed()
                    {
                        self.manager.settings.write().grabber_ignore_non_part = ignore_non_part;
                        let _ = self.manager.save_current_settings();
                        if ignore_non_part {
                            let mut g = self.manager.grabbed_links.write();
                            for item in g.iter_mut() {
                                if item.part_number.is_none() {
                                    item.selected = false;
                                }
                            }
                        }
                    }
                });
            });

        ui.add_space(8.0);
        let ignore_non_part = self.manager.settings.read().grabber_ignore_non_part;
        let visible_links: Vec<&vortex_core::model::GrabbedLink> = snap
            .grabbed_links
            .iter()
            .filter(|l| vortex_core::manager::should_keep_grabbed_link(l, ignore_non_part))
            .collect();
        let total_count = visible_links.len();
        let selected_count = visible_links.iter().filter(|l| l.selected).count();
        let valid_count = visible_links
            .iter()
            .filter(|l| vortex_core::manager::is_valid_grabbed_link(l))
            .count();
        let matches_valid_only = visible_links
            .iter()
            .all(|l| l.selected == vortex_core::manager::is_valid_grabbed_link(l));
        let offline_selected_count = visible_links
            .iter()
            .filter(|l| l.selected && l.online == Some(false))
            .count();
        let browser_resolvable_urls: Vec<String> = visible_links
            .iter()
            .filter(|l| vortex_core::manager::is_browser_resolvable_link(l))
            .map(|l| l.url.clone())
            .collect();
        let browser_resolvable_count = browser_resolvable_urls.len();
        let browser_any_waiting = visible_links
            .iter()
            .any(|l| vortex_core::manager::is_browser_resolvable_link(l) && l.probing);
        let total_size: u64 = visible_links
            .iter()
            .filter(|l| l.selected)
            .filter_map(|l| l.size_bytes)
            .sum();

        let grabber_avail_w = ui.available_width();
        let grabber_scale = theme.font_scale.clamp(0.8, 1.4);
        let use_embedded_webview = self.manager.settings.read().use_embedded_webview;
        let pending_auto_dl_active = self.pending_auto_download.is_some();
        let grabber_mgr = self.manager.clone();
        let mut batch_resolve_urls: Option<Vec<String>> = None;
        let mut cancel_pending_auto_dl = false;
        let render_grabber_controls =
            |ui: &mut Ui, batch_out: &mut Option<Vec<String>>, cancel_auto_out: &mut bool| {
            ui.label(
                RichText::new(format!(
                    "{total_count} link(s) capturados ({selected_count} selecionados • {})",
                    format_bytes(total_size)
                ))
                .strong(),
            );
            if total_count > 0 {
                ui.add_space(4.0);
                if ui
                    .add_enabled_ui(!matches_valid_only, |ui| {
                        styled_button(ui, format!("Marcar Válidos ({valid_count})"), theme)
                    })
                    .inner
                    .on_hover_text(
                        "Seleciona apenas links com tag Parte, status Online e tamanho conhecido",
                    )
                    .clicked()
                {
                    let mut g = grabber_mgr.grabbed_links.write();
                    for item in g.iter_mut() {
                        item.selected = vortex_core::manager::should_keep_grabbed_link(
                            item,
                            ignore_non_part,
                        ) && vortex_core::manager::is_valid_grabbed_link(item);
                    }
                }
                if ui
                    .add_enabled_ui(selected_count < total_count, |ui| {
                        styled_button(ui, "Marcar Tudo", theme)
                    })
                    .inner
                    .clicked()
                {
                    let mut g = grabber_mgr.grabbed_links.write();
                    for item in g.iter_mut() {
                        item.selected = vortex_core::manager::should_keep_grabbed_link(
                            item,
                            ignore_non_part,
                        );
                    }
                }
                if ui
                    .add_enabled_ui(selected_count > 0, |ui| {
                        styled_button(ui, "Desmarcar Tudo", theme)
                    })
                    .inner
                    .clicked()
                {
                    let mut g = grabber_mgr.grabbed_links.write();
                    for item in g.iter_mut() {
                        item.selected = false;
                    }
                }
                if offline_selected_count > 0
                    && styled_button(ui, format!("Desmarcar Offline ({offline_selected_count})"), theme)
                        .clicked()
                {
                    let mut g = grabber_mgr.grabbed_links.write();
                    for item in g.iter_mut() {
                        if item.online == Some(false) {
                            item.selected = false;
                        }
                    }
                }
                if browser_resolvable_count > 0
                    && ui
                        .button(
                            RichText::new(match (use_embedded_webview, browser_any_waiting) {
                                (true, true) => {
                                    format!("Reabrir no Vortex ({browser_resolvable_count})")
                                }
                                (true, false) => {
                                    format!("Resolver no Vortex ({browser_resolvable_count})")
                                }
                                (false, true) => {
                                    format!("Reabrir no Navegador ({browser_resolvable_count})")
                                }
                                (false, false) => {
                                    format!("Resolver no Navegador ({browser_resolvable_count})")
                                }
                            })
                            .color(to_c32(theme.warning))
                            .strong(),
                        )
                        .on_hover_text(if use_embedded_webview {
                            "Abre uma janela WebView2 integrada no VortexDL para resolver Turnstile/captchas sequencialmente e capturar os links diretos"
                        } else {
                            "Abre os links com Turnstile/Cloudflare sequencialmente no navegador para a extensão VortexDL capturar os links diretos automaticamente"
                        })
                        .clicked()
                {
                    *batch_out = Some(browser_resolvable_urls.clone());
                }
            }
            if snap.grabber_probing {
                ui.add_space(4.0);
                ui.spinner();
                ui.label(
                    RichText::new("Analisando e resolvendo páginas intermediárias...")
                        .small()
                        .color(to_c32(theme.accent)),
                );
            }
            if pending_auto_dl_active {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Download automático ao concluir")
                        .small()
                        .color(to_c32(theme.accent))
                        .strong(),
                );
                if styled_small_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                    *cancel_auto_out = true;
                }
            }
        };
        let selected_targets: Vec<(Uuid, String, bool)> = visible_links
            .iter()
            .filter(|l| l.selected)
            .map(|l| {
                (
                    l.id,
                    l.url.clone(),
                    vortex_core::manager::is_browser_resolvable_link(l),
                )
            })
            .collect();
        let render_grabber_start_btn = |app: &mut Self, ui: &mut Ui| {
            if selected_count > 0
                && accent_button(ui, format!("{} ({selected_count})", tr(lang, "Baixar")), theme)
                    .clicked()
            {
                let dir = PathBuf::from(&app.grabber_save_dir);
                let pw = if app.grabber_password.trim().is_empty() {
                    None
                } else {
                    Some(app.grabber_password.trim().to_string())
                };
                let unresolved_urls: Vec<String> = selected_targets
                    .iter()
                    .filter(|(_, _, resolvable)| *resolvable)
                    .map(|(_, url, _)| url.clone())
                    .collect();
                if !unresolved_urls.is_empty() {
                    let count = unresolved_urls.len();
                    app.pending_auto_download = Some(PendingAutoDownload {
                        save_dir: dir,
                        auto_extract: app.grabber_auto_extract,
                        extractor_id: app.grabber_extractor_id.clone(),
                        password: pw,
                        delete_archives: app.grabber_delete_archives,
                        target_ids: selected_targets.iter().map(|(id, _, _)| *id).collect(),
                    });
                    app.launch_browser_resolver(unresolved_urls);
                    app.manager.push_notice(format!(
                        "Resolvendo {count} link(s) no VortexDL — o download iniciará automaticamente ao concluir."
                    ));
                } else {
                    app.manager.enqueue_selected_grabbed(
                        Some(dir),
                        app.grabber_auto_extract,
                        Some(app.grabber_extractor_id.clone()),
                        pw,
                        app.grabber_delete_archives,
                    );
                    app.active_tab = NavTab::Packages;
                }
            }
        };

        if grabber_avail_w >= 860.0 * grabber_scale {
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| render_grabber_controls(ui, &mut batch_resolve_urls, &mut cancel_pending_auto_dl),
                |ui| render_grabber_start_btn(self, ui),
            );
        } else {
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    render_grabber_controls(ui, &mut batch_resolve_urls, &mut cancel_pending_auto_dl);
                });
                if selected_count > 0 {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| render_grabber_start_btn(self, ui));
                }
            });
        }
        if cancel_pending_auto_dl {
            self.pending_auto_download = None;
        }
        if let Some(urls) = batch_resolve_urls {
            self.launch_browser_resolver(urls);
        }

        ui.add_space(6.0);
        ScrollArea::vertical().show(ui, |ui| {
            let mut toggles: Vec<(Uuid, bool)> = Vec::new();
            let mut domain_toggles: Vec<(String, bool)> = Vec::new();
            let mut resolve_urls_to_launch: Option<Vec<String>> = None;
            let domain_groups = group_grabbed_links_by_domain(&snap.grabbed_links, ignore_non_part);

            for (group_idx, group) in domain_groups.iter().enumerate() {
                if group_idx > 0 {
                    ui.add_space(6.0);
                }

                let part_total = group
                    .links
                    .iter()
                    .filter(|l| l.part_number.is_some())
                    .count();
                let part_selected = group
                    .links
                    .iter()
                    .filter(|l| l.part_number.is_some() && l.selected)
                    .count();
                let non_part_count = group.links.len().saturating_sub(part_total);
                let domain_selected_bytes: u64 = group
                    .links
                    .iter()
                    .filter(|l| l.selected)
                    .filter_map(|l| l.size_bytes)
                    .sum();
                let (group_resolvable_urls, group_any_waiting) =
                    group_browser_resolvable_urls(&group.links);
                let group_resolvable_count = group_resolvable_urls.len();
                let mut all_parts_selected = part_total > 0 && part_selected == part_total;
                let partial_parts_selected = part_selected > 0 && part_selected < part_total;
                let (tag, color) = site_badge_style(&group.domain, theme);

                let domain_hdr_frame = if ui_style.is_modern() {
                    crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::symmetric(12, 6), 14)
                } else {
                    Frame::new()
                        .fill(to_c32(theme.bg_secondary))
                        .stroke(Stroke::new(1.0, to_c32(theme.border)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 6))
                };
                domain_hdr_frame.show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let checkbox = egui::Checkbox::new(&mut all_parts_selected, "")
                                .indeterminate(partial_parts_selected);
                            let resp = ui
                                .add_enabled(part_total > 0, checkbox)
                                .on_hover_text(if part_total > 0 {
                                    "Marcar/desmarcar todas as partes deste domínio (ignora links sem Parte)"
                                } else {
                                    "Nenhum link detectado como Parte neste domínio"
                                });
                            if resp.changed() {
                                domain_toggles.push((group.domain.clone(), all_parts_selected));
                            }
                            pill(ui, &format!("{tag} • {}", group.domain), color, theme);
                            let mut meta = if part_total > 0 {
                                format!("{part_selected}/{part_total} parte(s)")
                            } else {
                                "0 parte(s)".to_string()
                            };
                            if non_part_count > 0 {
                                meta.push_str(&format!(" • {non_part_count} sem Parte (ignorado)"));
                            }
                            if domain_selected_bytes > 0 {
                                meta.push_str(&format!(" • {}", format_bytes(domain_selected_bytes)));
                            }
                            ui.label(
                                RichText::new(meta)
                                    .small()
                                    .color(to_c32(theme.text_muted)),
                            );
                            if group_resolvable_count > 0 {
                                let label = if group_any_waiting {
                                    format!("Reabrir Todos ({group_resolvable_count})")
                                } else {
                                    format!("Resolver Todos ({group_resolvable_count})")
                                };
                                let hover = if use_embedded_webview {
                                    "Abre sequencialmente no VortexDL (WebView2) todos os links desta seção que precisam de verificação"
                                } else {
                                    "Abre sequencialmente no navegador todos os links desta seção que precisam de verificação"
                                };
                                if ui
                                    .small_button(
                                        RichText::new(label)
                                            .color(to_c32(theme.warning))
                                            .strong(),
                                    )
                                    .on_hover_text(hover)
                                    .clicked()
                                {
                                    resolve_urls_to_launch = Some(group_resolvable_urls.clone());
                                }
                            }
                        });
                    });
                ui.add_space(4.0);

                for link in &group.links {
                    let can_browser_resolve = vortex_core::manager::is_browser_resolvable_link(link);
                    crate::glass::card_frame(theme, ui_style, Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            let row_avail = ui.available_width();
                            let size_text = link
                                .size_bytes
                                .map(format_bytes)
                                .unwrap_or_else(|| "Tamanho ?".into());
                            let site_label = link
                                .source_site
                                .as_deref()
                                .map(str::to_string)
                                .or_else(|| {
                                    vortex_core::package_grabber::classify_source_site(&link.url)
                                });

                            if row_avail >= 680.0 * grabber_scale {
                                egui::Sides::new().shrink_left().truncate().show(
                                    ui,
                                    |ui| {
                                        let mut sel = link.selected;
                                        if styled_toggle(ui, &mut sel, "", theme).changed() {
                                            toggles.push((link.id, sel));
                                        }
                                        if let Some(ref site) = site_label {
                                            let (tag, color) = site_badge_style(site, theme);
                                            pill(ui, &format!("{tag} • {site}"), color, theme);
                                        }
                                        if link.probing {
                                            ui.spinner();
                                            pill(ui, "Resolvendo...", to_c32(theme.accent), theme);
                                        } else {
                                            match link.online {
                                                Some(true) => {
                                                    pill(ui, "Online", to_c32(theme.success), theme);
                                                }
                                                Some(false) => {
                                                    pill(ui, "Offline/Erro", to_c32(theme.error), theme);
                                                }
                                                None => {}
                                            }
                                        }
                                        if let Some(ref pkg) = link.package_key {
                                            pill(
                                                ui,
                                                &format!("Pacote: {pkg}"),
                                                to_c32(theme.accent),
                                                theme,
                                            );
                                        }
                                        if let Some(pn) = link.part_number {
                                            pill(
                                                ui,
                                                &format!("Parte #{pn}"),
                                                to_c32(theme.warning),
                                                theme,
                                            );
                                        }
                                        ui.add(
                                            egui::Label::new(RichText::new(&link.filename).strong())
                                                .truncate(),
                                        )
                                        .on_hover_text(&link.url);
                                    },
                                    |ui| {
                                        if can_browser_resolve
                                            && styled_small_button(ui, "Resolver", theme)
                                                .on_hover_text("Abrir no navegador para resolver Turnstile/Cloudflare")
                                                .clicked()
                                        {
                                            resolve_urls_to_launch = Some(vec![link.url.clone()]);
                                        }
                                        ui.label(
                                            RichText::new(&size_text).color(to_c32(theme.text_muted)),
                                        );
                                    },
                                );
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    let mut sel = link.selected;
                                    if styled_toggle(ui, &mut sel, "", theme).changed() {
                                        toggles.push((link.id, sel));
                                    }
                                    if let Some(ref site) = site_label {
                                        let (tag, color) = site_badge_style(site, theme);
                                        pill(ui, &format!("{tag} • {site}"), color, theme);
                                    }
                                    ui.label(RichText::new(&link.filename).strong())
                                        .on_hover_text(&link.url);
                                    if let Some(ref pkg) = link.package_key {
                                        pill(
                                            ui,
                                            &format!("Pacote: {pkg}"),
                                            to_c32(theme.accent),
                                            theme,
                                        );
                                    }
                                    if let Some(pn) = link.part_number {
                                        pill(
                                            ui,
                                            &format!("Parte #{pn}"),
                                            to_c32(theme.warning),
                                            theme,
                                        );
                                    }
                                    if link.probing {
                                        ui.spinner();
                                        pill(ui, "Resolvendo...", to_c32(theme.accent), theme);
                                    } else {
                                        match link.online {
                                            Some(true) => {
                                                pill(ui, "Online", to_c32(theme.success), theme);
                                            }
                                            Some(false) => {
                                                pill(ui, "Offline/Erro", to_c32(theme.error), theme);
                                            }
                                            None => {}
                                        }
                                    }
                                    if can_browser_resolve
                                        && ui
                                            .small_button("Resolver")
                                            .on_hover_text("Abrir no navegador para resolver Turnstile/Cloudflare")
                                            .clicked()
                                    {
                                        resolve_urls_to_launch = Some(vec![link.url.clone()]);
                                    }
                                    ui.label(
                                        RichText::new(&size_text).color(to_c32(theme.text_muted)),
                                    );
                                });
                            }
                            if let Some(ref err) = link.error {
                                ui.label(
                                    RichText::new(err)
                                        .small()
                                        .color(if link.probing {
                                            to_c32(theme.accent)
                                        } else {
                                            to_c32(theme.error)
                                        }),
                                );
                            }
                        });
                    ui.add_space(4.0);
                }
            }
            if !domain_toggles.is_empty() || !toggles.is_empty() {
                let mut g = self.manager.grabbed_links.write();
                for (domain, sel) in domain_toggles {
                    toggle_domain_part_links(&mut g, &domain, sel);
                }
                for (id, sel) in toggles {
                    if let Some(item) = g.iter_mut().find(|l| l.id == id) {
                        item.selected = sel;
                    }
                }
            }
            if let Some(urls) = resolve_urls_to_launch {
                self.launch_browser_resolver(urls);
            }
        });
    }

    fn render_media_view(&mut self, ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
        let lang = self.lang();
        ScrollArea::vertical()
            .id_salt("media_view_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        ui.heading(tr(lang, "Vídeos & Mídias"));
        if !is_glass {
            ui.label(
                RichText::new(
                    "Baixe vídeos e áudios de qualquer plataforma (YouTube, Twitch, TikTok, Instagram, X, Vimeo, streams .m3u8/.mpd capturados pelo navegador, etc.) com escolha de qualidade e merge automático.",
                )
                .small()
                .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(8.0);

        // yt-dlp + FFmpeg quick installer bar
        let tools_bar_frame = if ui_style.is_modern() {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::same(14), 16)
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .corner_radius(CornerRadius::same(theme.corner_radius as u8))
                .inner_margin(Margin::same(12))
        };
        tools_bar_frame.show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                render_media_tools_bar(
                    ui,
                    snap.media_tools.yt_dlp_path.is_some(),
                    snap.media_tools.ffmpeg_path.is_some(),
                    theme,
                    || self.manager.install_yt_dlp_async(),
                    || self.manager.install_ffmpeg_async(),
                );
            });

        ui.add_space(10.0);

        crate::glass::card_frame(theme, ui_style, Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label("URL da Mídia / Vídeo / Stream (.m3u8):");
                    let url_w = (ui.available_width() - 96.0).clamp(180.0, 420.0);
                    styled_text_edit(
                        ui,
                        "media_url_input",
                        &mut self.media_url,
                        "https://... (página de vídeo, playlist ou stream .m3u8)",
                        url_w,
                        false,
                        theme,
                    );
                    if styled_button(ui, "Colar", theme).clicked() {
                        if let Some(txt) = read_clipboard_text() {
                            self.media_url = txt.trim().to_string();
                        }
                    }
                });
                ui.add_space(8.0);
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label(tr(lang, "Salvar em:"));
                    styled_text_edit(
                        ui,
                        "media_save_dir_input",
                        &mut self.media_save_dir,
                        "",
                        260.0,
                        false,
                        theme,
                    );
                    if styled_button(ui, tr(lang, "Procurar"), theme).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.media_save_dir = p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.add_space(8.0);
                centered_wrap_row(ui, 14.0, 8.0, |ui| {
                    styled_toggle(ui, &mut self.media_audio_only, tr(lang, "Somente Áudio (MP3)"), theme);
                    styled_toggle(ui, &mut self.media_embed_subs, "Embutir Legendas", theme);
                });
                ui.add_space(10.0);
                let is_probing = *self.media_probing.lock();
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    if ui
                        .add_enabled_ui(!is_probing, |ui| {
                            styled_button(
                                ui,
                                if is_probing {
                                    "Analisando..."
                                } else {
                                    tr(lang, "Analisar Formatos (yt-dlp)")
                                },
                                theme,
                            )
                        })
                        .inner
                        .clicked()
                    {
                        let url = self.media_url.trim().to_string();
                        if !url.is_empty() {
                            *self.media_probing.lock() = true;
                            *self.media_probe_result.lock() = None;
                            let mgr = self.manager.clone();
                            let probing = self.media_probing.clone();
                            let res_slot = self.media_probe_result.clone();
                            self.runtime.spawn(async move {
                                let res = mgr.probe_media(&url).await.map_err(|e| e.to_string());
                                *res_slot.lock() = Some(res);
                                *probing.lock() = false;
                            });
                        }
                    }

                    if accent_button(ui, tr(lang, "Baixar"), theme).clicked() {
                        let url = self.media_url.trim().to_string();
                        if !url.is_empty() {
                            let is_hls = url.to_lowercase().contains(".m3u8");
                            let _ = self.manager.add_media_download(NewMediaRequest {
                                url,
                                save_dir: Some(PathBuf::from(&self.media_save_dir)),
                                format_id: None,
                                quality_label: Some("Melhor".into()),
                                audio_only: self.media_audio_only,
                                embed_subtitles: self.media_embed_subs,
                                headers: HashMap::new(),
                                title_hint: None,
                                is_hls,
                                is_dash: false,
                            });
                            self.active_tab = NavTab::All;
                        }
                    }

                    if styled_button(ui, tr(lang, "Comprimir Vídeo"), theme)
                        .on_hover_text("Escolher um vídeo no PC e comprimir por nível ou tamanho alvo mantendo máxima qualidade")
                        .clicked()
                    {
                        self.open_video_compress_modal(None, None);
                    }
                });
            });

        if !snap.compression_jobs.is_empty() {
            ui.add_space(10.0);
            crate::glass::card_frame(theme, ui_style, Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Compressões de Vídeo").strong());
                    ui.add_space(6.0);
                    for job in &snap.compression_jobs {
                        self.render_compression_job_row(ui, job, theme);
                    }
                });
        }

        ui.add_space(10.0);

        let probe_opt = self.media_probe_result.lock().clone();
        if let Some(probe_res) = probe_opt {
            match probe_res {
                Err(err) => {
                    ui.label(RichText::new(format!("Erro ao analisar mídia: {err}")).color(to_c32(theme.error)));
                }
                Ok(info) => {
                    crate::glass::card_frame(theme, ui_style, Margin::same(14))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&info.title).strong().size(16.0));
                            ui.label(
                                RichText::new(format!(
                                    "Extrator: {}  •  Duração: {}  •  {}",
                                    info.extractor,
                                    format_duration(info.duration_secs),
                                    info.uploader.as_deref().unwrap_or("")
                                ))
                                .small()
                                .color(to_c32(theme.text_muted)),
                            );
                            ui.add_space(8.0);

                            if info.is_playlist {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Playlist detectada ({} itens)",
                                            info.playlist_count
                                        ))
                                        .strong()
                                        .color(to_c32(theme.accent)),
                                    );
                                    if accent_button(ui, "Baixar Toda a Playlist", theme).clicked() {
                                        for entry in &info.playlist_entries {
                                            let _ = self.manager.add_media_download(NewMediaRequest {
                                                url: entry.url.clone(),
                                                save_dir: Some(PathBuf::from(&self.media_save_dir)),
                                                format_id: None,
                                                quality_label: Some("Melhor".into()),
                                                audio_only: self.media_audio_only,
                                                embed_subtitles: self.media_embed_subs,
                                                headers: HashMap::new(),
                                                title_hint: Some(entry.title.clone()),
                                                is_hls: false,
                                                is_dash: false,
                                            });
                                        }
                                        self.active_tab = NavTab::All;
                                    }
                                });
                            }

                            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                                for fmt in &info.formats {
                                    egui::Sides::new().shrink_left().truncate().show(
                                        ui,
                                        |ui| {
                                            pill(ui, &fmt.ext, to_c32(theme.accent), theme);
                                            ui.label(RichText::new(&fmt.resolution).strong());
                                            if let Some(fps) = fmt.fps {
                                                ui.label(RichText::new(format!("{fps:.0}fps")).small().color(to_c32(theme.text_muted)));
                                            }
                                            if let Some(sz) = fmt.filesize {
                                                ui.label(RichText::new(format_bytes(sz)).small().color(to_c32(theme.text_muted)));
                                            }
                                            if !fmt.note.is_empty() {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&fmt.note)
                                                            .small()
                                                            .color(to_c32(theme.text_muted)),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(&fmt.note);
                                            }
                                        },
                                        |ui| {
                                            if styled_button(ui, "Baixar Formato", theme).clicked() {
                                                let _ = self.manager.add_media_download(NewMediaRequest {
                                                    url: info.url.clone(),
                                                    save_dir: Some(PathBuf::from(&self.media_save_dir)),
                                                    format_id: Some(fmt.format_id.clone()),
                                                    quality_label: Some(fmt.resolution.clone()),
                                                    audio_only: fmt.is_audio_only || self.media_audio_only,
                                                    embed_subtitles: self.media_embed_subs,
                                                    headers: HashMap::new(),
                                                    title_hint: Some(info.title.clone()),
                                                    is_hls: false,
                                                    is_dash: false,
                                                });
                                                self.active_tab = NavTab::All;
                                            }
                                        },
                                    );
                                    ui.separator();
                                }
                            });
                        });
                }
            }
        }
        });
    }

    fn render_extractors_view(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let lang = self.lang();
        ScrollArea::vertical()
            .id_salt("extractors_view_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        ui.heading(if is_glass {
            tr(lang, "Extratores")
        } else {
            tr(lang, "Extratores & Plugins")
        });
        if !is_glass {
            ui.label(
                RichText::new(
                    "Escolha o utilitário padrão ao concluir downloads compactados (WinRAR, NanaZip, PeaZip, 7-Zip, Windows Nativo) ou adicione plugins CLI customizados.",
                )
                .small()
                .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(8.0);

        let mut changed = false;
        {
            let mut settings = self.manager.settings.write();
            let extractors_frame = if ui_style.is_modern() {
                crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::same(14), 16)
            } else {
                Frame::new()
                    .fill(to_c32(theme.bg_secondary))
                    .stroke(Stroke::new(1.0, to_c32(theme.border)))
                    .corner_radius(CornerRadius::same(theme.corner_radius as u8))
                    .inner_margin(Margin::same(12))
            };
            extractors_frame
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    centered_wrap_row(ui, 14.0, 8.0, |ui| {
                        changed |= styled_toggle(
                            ui,
                            &mut settings.auto_extract_archives,
                            "Extrair arquivos automaticamente após download",
                            theme,
                        )
                        .changed();
                        changed |= styled_toggle(
                            ui,
                            &mut settings.extract_into_subfolder,
                            "Criar subpasta com o nome do arquivo",
                            theme,
                        )
                        .changed();
                        changed |= styled_toggle(
                            ui,
                            &mut settings.delete_archives_after_extract,
                            "Apagar compactados após extrair",
                            theme,
                        )
                        .changed();
                    });
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        ui.label("Extrator Padrão:");
                        let names: Vec<(String, String)> = settings
                            .extractors
                            .iter()
                            .map(|e| {
                                let label = if e.detected {
                                    e.name.clone()
                                } else {
                                    format!("{} (não detectado)", e.name)
                                };
                                (e.id.clone(), label)
                            })
                            .collect();
                        let cur_label = extractor_display_name(&settings.default_extractor_id, &settings.extractors);
                        if ui_style.is_silicone() {
                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                            crate::silicone::silicone_dropdown(
                                ui,
                                "default_ext_combo",
                                theme,
                                &cur_label,
                                200.0,
                                |ui| {
                                    if crate::silicone::silicone_dropdown_item(
                                        ui,
                                        &pal,
                                        "Auto (Melhor)",
                                        settings.default_extractor_id == "auto",
                                    )
                                    .clicked()
                                    {
                                        settings.default_extractor_id = "auto".into();
                                        changed = true;
                                    }
                                    for (id, name) in &names {
                                        if crate::silicone::silicone_dropdown_item(
                                            ui,
                                            &pal,
                                            name,
                                            settings.default_extractor_id == *id,
                                        )
                                        .clicked()
                                        {
                                            settings.default_extractor_id = id.clone();
                                            changed = true;
                                        }
                                    }
                                },
                            );
                        } else {
                            egui::ComboBox::from_id_salt("default_ext_combo")
                                .selected_text(cur_label)
                                .show_ui(ui, |ui| {
                                    changed |= ui
                                        .selectable_value(&mut settings.default_extractor_id, "auto".into(), "Auto (Melhor)")
                                        .changed();
                                    for (id, name) in names {
                                        changed |= ui
                                            .selectable_value(&mut settings.default_extractor_id, id, name)
                                            .changed();
                                    }
                                });
                        }
                        if styled_button(ui, "Redetectar Instalados", theme).clicked() {
                            drop(settings);
                            self.manager.refresh_extractors();
                            return;
                        }
                    });
                });
        }
        if changed {
            let _ = self.manager.save_current_settings();
        }

        ui.add_space(10.0);

        {
            let ui_style = crate::glass::active_ui_style(ui.ctx());
            let mut ext_changed = false;
            {
                let mut settings = self.manager.settings.write();
                for prof in &mut settings.extractors {
                    crate::glass::card_frame(theme, ui_style, Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            centered_wrap_row(ui, 10.0, 8.0, |ui| {
                                ext_changed |= styled_toggle(ui, &mut prof.enabled, "", theme).changed();
                                ui.label(RichText::new(&prof.name).strong().size(14.5));
                                pill(
                                    ui,
                                    if prof.detected { "Detectado" } else { "Não instalado" },
                                    if prof.detected { to_c32(theme.success) } else { to_c32(theme.text_muted) },
                                    theme,
                                );
                                pill(ui, prof.kind.label(), to_c32(theme.accent), theme);
                            });
                            ui.add_space(6.0);
                            centered_wrap_row(ui, 10.0, 8.0, |ui| {
                                ui.label(RichText::new("Executável:").small().color(to_c32(theme.text_muted)));
                                ext_changed |= styled_text_edit(
                                    ui,
                                    ("ext_exe", &prof.id),
                                    &mut prof.executable,
                                    "",
                                    300.0,
                                    false,
                                    theme,
                                )
                                .changed();
                                let pick_label = if cfg!(windows) {
                                    "Selecionar .exe"
                                } else {
                                    "Selecionar binário"
                                };
                                if styled_button(ui, pick_label, theme).clicked() {
                                    let mut dialog = rfd::FileDialog::new();
                                    if cfg!(windows) {
                                        dialog = dialog.add_filter("Executável", &["exe", "bat", "cmd"]);
                                    }
                                    if let Some(p) = dialog.pick_file() {
                                        prof.executable = p.to_string_lossy().to_string();
                                        prof.detected = true;
                                        ext_changed = true;
                                    }
                                }
                            });
                            ui.add_space(6.0);
                            centered_wrap_row(ui, 10.0, 8.0, |ui| {
                                ui.label(RichText::new("Args:").small().color(to_c32(theme.text_muted)));
                                ext_changed |= styled_text_edit(
                                    ui,
                                    ("ext_args", &prof.id),
                                    &mut prof.args_template,
                                    "",
                                    300.0,
                                    false,
                                    theme,
                                )
                                .changed();
                            });
                        });
                    ui.add_space(6.0);
                }

                // Password list manager
                crate::glass::card_frame(theme, ui_style, Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new("Lista de Senhas Automáticas (Estilo JDownloader 2)").strong());
                        ui.add_space(6.0);
                        centered_wrap_row(ui, 10.0, 8.0, |ui| {
                            styled_text_edit(
                                ui,
                                "new_pw_entry",
                                &mut self.new_password_entry,
                                "Adicionar senha comum...",
                                240.0,
                                false,
                                theme,
                            );
                            if styled_button(ui, "Adicionar Senha", theme).clicked() && !self.new_password_entry.is_empty() {
                                settings.password_list.push(self.new_password_entry.clone());
                                self.new_password_entry.clear();
                                ext_changed = true;
                            }
                        });
                        let mut remove_idx = None;
                        for (idx, pw) in settings.password_list.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(pw).small());
                                if styled_button(ui, "Remover", theme).clicked() {
                                    remove_idx = Some(idx);
                                }
                            });
                        }
                        if let Some(idx) = remove_idx {
                            settings.password_list.remove(idx);
                            ext_changed = true;
                        }
                    });

                ui.add_space(8.0);
                // Add custom plugin form
                crate::glass::card_frame(theme, ui_style, Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new("+ Adicionar Plugin Extrator Customizado").strong());
                        ui.add_space(6.0);
                        centered_wrap_row(ui, 10.0, 8.0, |ui| {
                            ui.label("Nome:");
                            styled_text_edit(ui, "new_ext_name", &mut self.new_ext_name, "", 160.0, false, theme);
                            ui.label("Executável:");
                            styled_text_edit(ui, "new_ext_exe", &mut self.new_ext_exe, "", 240.0, false, theme);
                            if styled_button(ui, "Procurar", theme).clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_file() {
                                    self.new_ext_exe = p.to_string_lossy().to_string();
                                }
                            }
                        });
                        ui.add_space(6.0);
                        centered_wrap_row(ui, 10.0, 8.0, |ui| {
                            ui.label("Template Args:");
                            styled_text_edit(ui, "new_ext_args", &mut self.new_ext_args, "", 240.0, false, theme);
                            ui.label("Flag Senha:");
                            styled_text_edit(ui, "new_ext_pw", &mut self.new_ext_pw_arg, "", 120.0, false, theme);
                            if accent_button(ui, "Salvar Plugin", theme).clicked()
                                && !self.new_ext_name.trim().is_empty()
                                && !self.new_ext_exe.trim().is_empty()
                            {
                                let id = format!("custom_{}", Uuid::new_v4().simple());
                                settings.extractors.push(ExtractorProfile {
                                    id,
                                    name: self.new_ext_name.trim().to_string(),
                                    kind: ExtractorKind::CustomPlugin,
                                    executable: self.new_ext_exe.trim().to_string(),
                                    args_template: self.new_ext_args.clone(),
                                    password_arg_template: if self.new_ext_pw_arg.trim().is_empty() {
                                        None
                                    } else {
                                        Some(self.new_ext_pw_arg.trim().to_string())
                                    },
                                    silent: true,
                                    detected: std::path::Path::new(self.new_ext_exe.trim()).exists(),
                                    detected_path: Some(self.new_ext_exe.trim().to_string()),
                                    supported_extensions: vec!["zip".into(), "rar".into(), "7z".into()],
                                    enabled: true,
                                });
                                self.new_ext_name.clear();
                                self.new_ext_exe.clear();
                                ext_changed = true;
                            }
                        });
                    });
            }
            if ext_changed {
                let _ = self.manager.save_current_settings();
            }
        }
        });
    }

    fn render_extension_view(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        ui.heading(if is_glass {
            "Extensão do Navegador"
        } else {
            "Extensão do Navegador & Native Messaging"
        });
        if !is_glass {
            ui.label(
                RichText::new(
                    "Capture downloads automaticamente, detecte vídeos e streams (.m3u8/.mpd/.mp4) e envie links ao LinkGrabber com cookies e headers.",
                )
                .small()
                .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(8.0);

        let port = self.manager.settings.read().ipc_port;
        let gui_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("vortex-gui.exe"));
        let ext_dir = resolve_extension_dir(Some(&gui_exe));
        let portable = is_portable_mode();
        let edge_auto_registered = is_edge_store_extension_registered();
        let edge_suppressed = is_edge_store_extension_suppressed();
        let firefox_xpi_path = resolve_firefox_xpi_path(Some(&gui_exe));
        let magnet_registered = is_magnet_protocol_registered(&gui_exe);
        let avail_w = ui.available_width();
        let scale = theme.font_scale.clamp(0.8, 1.4);

        let card = || {
            crate::glass::card_frame(theme, ui_style, Margin::symmetric(14, 10))
        };

        ScrollArea::vertical().show(ui, |ui| {
            // Card 1: Status geral & instalação rápida em lojas
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                let render_status_pills = |ui: &mut Ui| {
                    pill(
                        ui,
                        &format!("API Local: 127.0.0.1:{port}"),
                        to_c32(theme.success),
                        theme,
                    );
                    if portable {
                        pill(ui, "Modo Portable (./data)", to_c32(theme.accent), theme);
                    } else {
                        pill(ui, "Modo Instalado", to_c32(theme.text_muted), theme);
                    }
                    if magnet_registered {
                        pill(ui, "magnet:// associado", to_c32(theme.success), theme);
                    } else {
                        pill(ui, "magnet:// não associado", to_c32(theme.text_muted), theme);
                    }
                };
                if avail_w >= 760.0 * scale {
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            render_status_pills(ui);
                        },
                        |ui| {
                            ui.label(
                                RichText::new("Native Messaging abre o VortexDL automaticamente")
                                    .small()
                                    .color(to_c32(theme.text_muted)),
                            );
                        },
                    );
                } else {
                    ui.horizontal_wrapped(|ui| {
                        render_status_pills(ui);
                    });
                }

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                let render_edge_row = |app: &mut Self, ui: &mut Ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Microsoft Edge").strong());
                        if edge_auto_registered && edge_suppressed {
                            pill(
                                ui,
                                "Remoção bloqueada — clique em Obter",
                                to_c32(theme.warning),
                                theme,
                            );
                        } else if edge_auto_registered {
                            pill(ui, "Store Auto-Install Ativo", to_c32(theme.success), theme)
                                .on_hover_text(format!("Edge Store ID: {EDGE_STORE_EXTENSION_ID}"));
                        } else {
                            pill(
                                ui,
                                &format!("Store ID: {EDGE_STORE_EXTENSION_ID}"),
                                to_c32(theme.text_muted),
                                theme,
                            );
                        }
                        if styled_small_button(ui, "Abrir na Microsoft Edge Add-ons", theme).clicked() {
                            match open_edge_store_listing() {
                                Ok(()) => {
                                    app.ext_reg_status = Some(
                                        "Página da extensão aberta no Microsoft Edge Add-ons."
                                            .to_string(),
                                    );
                                }
                                Err(e) => {
                                    app.ext_reg_status =
                                        Some(format!("Erro ao abrir Edge Store: {e}"));
                                }
                            }
                        }
                    });
                };

                let render_firefox_row = |app: &mut Self, ui: &mut Ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Firefox / Zen").strong());
                        if firefox_xpi_path.is_some() {
                            pill(ui, "XPI Assinado Pronto", to_c32(theme.success), theme)
                                .on_hover_text(format!("Firefox ID: {FIREFOX_EXTENSION_ID}"));
                        } else {
                            pill(
                                ui,
                                &format!("ID: {FIREFOX_EXTENSION_ID}"),
                                to_c32(theme.text_muted),
                                theme,
                            );
                        }
                        if ui
                            .add_enabled_ui(firefox_xpi_path.is_some(), |ui| {
                                styled_small_button(ui, "Instalar no Firefox / Zen (.xpi)", theme)
                            })
                            .inner
                            .clicked()
                        {
                            match open_firefox_xpi_installer(Some(&gui_exe)) {
                                Ok(path) => {
                                    app.ext_reg_status = Some(format!(
                                        "Instalador 1-clique aberto ({}). Clique em 'Adicionar' no popup.",
                                        path.display()
                                    ));
                                }
                                Err(e) => {
                                    app.ext_reg_status = Some(format!("Erro ao abrir .xpi: {e}"));
                                }
                            }
                        }
                    });
                };

                if avail_w >= 860.0 * scale {
                    ui.columns(2, |cols| {
                        render_edge_row(self, &mut cols[0]);
                        render_firefox_row(self, &mut cols[1]);
                    });
                } else {
                    render_edge_row(self, ui);
                    ui.add_space(4.0);
                    render_firefox_row(self, ui);
                }
            });

            ui.add_space(8.0);

            // Card 2: Seleção de navegadores, configuração e ações
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::Sides::new().shrink_left().truncate().show(
                    ui,
                    |ui| {
                        ui.label(RichText::new("Navegadores para integrar").strong());
                    },
                    |ui| {
                        if styled_small_button(ui, "Redetectar", theme).clicked() {
                            self.detected_browsers = detect_installed_browsers();
                            self.selected_browsers =
                                self.detected_browsers.iter().map(|b| b.kind).collect();
                        }
                    },
                );
                ui.add_space(6.0);

                let grid_cols = if avail_w >= 720.0 * scale { 3 } else { 2 };
                egui::Grid::new("ext_browsers_grid")
                    .num_columns(grid_cols)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        for (idx, kind) in BrowserKind::ALL.iter().copied().enumerate() {
                            let installed =
                                self.detected_browsers.iter().any(|b| b.kind == kind);
                            let mut checked = self.selected_browsers.contains(&kind);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if styled_toggle(ui, &mut checked, kind.display_name(), theme).changed() {
                                    if checked {
                                        self.selected_browsers.insert(kind);
                                    } else {
                                        self.selected_browsers.remove(&kind);
                                    }
                                }
                                if !installed {
                                    ui.label(
                                        RichText::new("(não detectado)")
                                            .small()
                                            .color(to_c32(theme.text_muted)),
                                    );
                                }
                            });
                            if (idx + 1) % grid_cols == 0 {
                                ui.end_row();
                            }
                        }
                    });

                ui.add_space(6.0);
                if !crate::glass::active_ui_style(ui.ctx()).is_silicone() {
                    ui.separator();
                }
                ui.add_space(6.0);

                egui::Grid::new("ext_config_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("ID Fixo (Chromium local):")
                                .color(to_c32(theme.text_muted)),
                        );
                        ui.horizontal_wrapped(|ui| {
                            styled_text_edit(
                                ui,
                                "chrome_ext_id_input",
                                &mut self.chrome_ext_id_input,
                                DEFAULT_CHROME_EXTENSION_ID,
                                280.0,
                                false,
                                theme,
                            );
                            if self.chrome_ext_id_input != DEFAULT_CHROME_EXTENSION_ID
                                && styled_small_button(ui, "Restaurar Padrão", theme).clicked()
                            {
                                self.chrome_ext_id_input =
                                    DEFAULT_CHROME_EXTENSION_ID.to_string();
                            }
                        });
                        ui.end_row();

                        if let Some(ref dir) = ext_dir {
                            let dir_str = dir.display().to_string();
                            ui.label(
                                RichText::new("Pasta da extensão:")
                                    .color(to_c32(theme.text_muted)),
                            );
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&dir_str).monospace().small(),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&dir_str);
                                if styled_small_button(ui, "Copiar caminho", theme).clicked() {
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        if cb.set_text(dir_str.clone()).is_ok() {
                                            self.ext_reg_status =
                                                Some(format!("Caminho copiado: {dir_str}"));
                                        }
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });

                ui.add_space(8.0);
                let chosen_browsers: Vec<BrowserKind> = BrowserKind::ALL
                    .into_iter()
                    .filter(|k| self.selected_browsers.contains(k))
                    .collect();

                ui.horizontal_wrapped(|ui| {
                    if accent_button(ui, "Integrar Selecionados", theme).clicked() {
                        let host_name = if cfg!(windows) {
                            "vortex-native-host.exe"
                        } else {
                            "vortex-native-host"
                        };
                        let host_exe = gui_exe
                            .parent()
                            .map(|d| d.join(host_name))
                            .unwrap_or_else(|| PathBuf::from(host_name));

                        let id_opt = if self.chrome_ext_id_input.trim().is_empty() {
                            None
                        } else {
                            Some(self.chrome_ext_id_input.as_str())
                        };
                        if chosen_browsers.is_empty() {
                            self.ext_reg_status =
                                Some("Selecione ao menos um navegador acima.".to_string());
                        } else {
                            match register_browser_native_host_for(
                                &host_exe,
                                id_opt,
                                Some(&chosen_browsers),
                            ) {
                                Ok(browsers) => {
                                    let includes_edge =
                                        chosen_browsers.contains(&BrowserKind::Edge);
                                    let includes_firefox =
                                        chosen_browsers.contains(&BrowserKind::Firefox);
                                    let firefox_has_xpi =
                                        includes_firefox && firefox_xpi_path.is_some();
                                    let manual_browsers: Vec<BrowserKind> = chosen_browsers
                                        .iter()
                                        .copied()
                                        .filter(|k| {
                                            *k != BrowserKind::Edge
                                                && !(*k == BrowserKind::Firefox
                                                    && firefox_has_xpi)
                                        })
                                        .collect();

                                    if !manual_browsers.is_empty() {
                                        if let Some(ref dir) = ext_dir {
                                            if let Ok(mut cb) = arboard::Clipboard::new() {
                                                let _ = cb
                                                    .set_text(dir.to_string_lossy().to_string());
                                            }
                                        }
                                    }
                                    let mut opened = Vec::new();
                                    for kind in manual_browsers {
                                        if open_browser_extensions_page(kind).is_ok() {
                                            opened.push(kind.display_name());
                                        }
                                    }
                                    let mut parts = vec![format!(
                                        "Native Host registrado para: {}",
                                        browsers.join(", ")
                                    )];
                                    if includes_edge {
                                        if is_edge_store_extension_suppressed() {
                                            let _ = open_edge_store_listing();
                                            parts.push(
                                                "Edge: extensão havia sido removida neste perfil; página da loja aberta para instalar em 1 clique ('Obter')".to_string(),
                                            );
                                        } else {
                                            parts.push(
                                                "Edge Store Auto-Install configurado (reinicie o Edge se estiver aberto)".to_string(),
                                            );
                                        }
                                    }
                                    if firefox_has_xpi {
                                        match open_firefox_xpi_installer(Some(&gui_exe)) {
                                            Ok(_) => {
                                                parts.push(
                                                    "Firefox: instalador 1-clique (.xpi assinado) aberto — clique em 'Adicionar'".to_string(),
                                                );
                                            }
                                            Err(e) => {
                                                parts.push(format!("Firefox (.xpi): {e}"));
                                            }
                                        }
                                    }
                                    if !opened.is_empty() {
                                        parts.push(format!(
                                            "Página de extensões aberta em: {} (caminho da pasta extension/ copiado)",
                                            opened.join(", ")
                                        ));
                                    }
                                    self.ext_reg_status = Some(parts.join(" • "));
                                }
                                Err(e) => {
                                    self.ext_reg_status =
                                        Some(format!("Erro ao registrar: {e}"));
                                }
                            }
                        }
                    }

                    if styled_button(ui, "Registrar Native Host", theme).clicked() {
                        let host_name = if cfg!(windows) {
                            "vortex-native-host.exe"
                        } else {
                            "vortex-native-host"
                        };
                        let host_exe = gui_exe
                            .parent()
                            .map(|d| d.join(host_name))
                            .unwrap_or_else(|| PathBuf::from(host_name));
                        let id_opt = if self.chrome_ext_id_input.trim().is_empty() {
                            None
                        } else {
                            Some(self.chrome_ext_id_input.as_str())
                        };
                        let target = if chosen_browsers.is_empty() {
                            None
                        } else {
                            Some(chosen_browsers.as_slice())
                        };
                        match register_browser_native_host_for(&host_exe, id_opt, target) {
                            Ok(browsers) => {
                                self.ext_reg_status = Some(format!(
                                    "Native Host registrado para: {} (Host: {})",
                                    browsers.join(", "),
                                    host_exe.display()
                                ));
                            }
                            Err(e) => {
                                self.ext_reg_status = Some(format!("Erro ao registrar: {e}"));
                            }
                        }
                    }

                    if styled_button(ui, "Associar links magnet:// ao VortexDL", theme).clicked() {
                        match register_magnet_protocol_handler(&gui_exe) {
                            Ok(()) => {
                                self.ext_reg_status = Some(format!(
                                    "Links magnet:// associados ao VortexDL ({})",
                                    gui_exe.display()
                                ));
                            }
                            Err(e) => {
                                self.ext_reg_status =
                                    Some(format!("Erro ao associar magnet://: {e}"));
                            }
                        }
                    }
                });

                if let Some(ref st) = self.ext_reg_status {
                    ui.add_space(6.0);
                    ui.label(RichText::new(st).small().color(to_c32(theme.accent)));
                }
            });

            ui.add_space(8.0);

            // Card 3: Guia compacto por navegador
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Como funciona a instalação em cada navegador").strong());
                ui.add_space(4.0);
                egui::Grid::new("ext_guide_grid")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Microsoft Edge").strong().small().color(to_c32(theme.accent)));
                        ui.label(
                            RichText::new("Automático via Edge Add-ons Store (sem Modo do Desenvolvedor). Basta reiniciar o Edge ou clicar em 'Abrir na Microsoft Edge Add-ons'.")
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Firefox / Zen").strong().small().color(to_c32(theme.accent)));
                        ui.label(
                            RichText::new("1 clique via pacote assinado vortexdl-firefox.xpi — aparece o popup nativo 'Adicionar', sem about:debugging.")
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Chrome / Brave / Vivaldi / Opera").strong().small().color(to_c32(theme.accent)));
                        ui.label(
                            RichText::new("Ao clicar em 'Integrar Selecionados', o caminho de extension/ vai copiado; ative 'Modo do desenvolvedor', clique em 'Carregar sem compactação' e cole (Ctrl+V).")
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                        ui.end_row();
                    });
            });
        });
    }

    fn render_themes_view(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let lang = self.lang();
        ScrollArea::vertical()
            .id_salt("themes_view_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        ui.heading(if is_glass {
            tr(lang, "Tema")
        } else {
            tr(lang, "Personalizar Tema")
        });
        if !is_glass {
            ui.label(
                RichText::new("Escolha o estilo de interface, um tema pronto ou personalize cores, cantos arredondados e painéis ao vivo.")
                    .small()
                    .color(to_c32(theme.text_muted)),
            );
        }
        ui.add_space(10.0);

        crate::glass::card_frame(theme, ui_style, Margin::same(12)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let mut switch_to: Option<UiStyle> = None;
            let mut do_restart = false;
            let mut send_diag = false;
            centered_wrap_row(ui, 10.0, 8.0, |ui| {
                ui.label(RichText::new(format!("{}:", tr(lang, "Estilo da Interface"))).strong());
                for st in UiStyle::ALL {
                    let selected = st == ui_style;
                    let lbl = crate::glass::ui_style_label(st);
                    let btn = if selected {
                        accent_button(ui, lbl, theme)
                    } else {
                        styled_button(ui, lbl, theme)
                    };
                    if btn.clicked() && !selected {
                        switch_to = Some(st);
                    }
                }
                if ui_style != self.boot_ui_style {
                    ui.add_space(6.0);
                    if accent_button(ui, tr(lang, "Reiniciar"), theme).clicked() {
                        do_restart = true;
                    }
                }
                if styled_button(ui, tr(lang, "Enviar Diagnóstico"), theme)
                    .on_hover_text(tr(lang, "Enviar relatório técnico 100% anônimo via GitHub Issue"))
                    .clicked()
                {
                    send_diag = true;
                }
            });
            let style_desc = match ui_style {
                UiStyle::SoftSilicone => "O modo Soft Silicone usa acabamento tátil fosco em relevo 3D, cavidades suaves e cantos orgânicos em qualquer tema.",
                UiStyle::SoftSilicone2 => "O modo Soft Silicone 2 replica estética tátil 3D de porcelana moldada com sombra direcional baixo-esquerda, bezel elevado e brilho mint.",
                UiStyle::LiquidGlass => "O modo Liquid Glass usa janela sem bordas nativas, relevo translúcido e botões em cápsula com troca instantânea.",
                UiStyle::Classic => "O modo Clássica usa janelas e controles tradicionais com bordas nítidas e troca instantânea.",
            };
            ui.label(
                RichText::new(style_desc)
                    .small()
                    .color(to_c32(theme.text_muted)),
            );
            if let Some(st) = switch_to {
                self.switch_ui_style(ui.ctx(), st);
            }
            if do_restart {
                self.restart_application(ui.ctx());
            }
            if send_diag {
                self.send_diagnostic_to_github(ui.ctx());
            }
        });
        ui.add_space(10.0);

        centered_wrap_row(ui, 10.0, 8.0, |ui| {
            for preset in ThemeConfig::presets() {
                let selected = preset.preset_id == theme.preset_id;
                let btn = if selected {
                    accent_button(ui, &preset.name, theme)
                } else {
                    styled_button(ui, &preset.name, theme)
                };
                if btn.clicked() {
                    self.apply_theme_preset(ui.ctx(), preset);
                }
            }
        });

        ui.add_space(10.0);
        let mut changed = false;
        let mut save_custom = false;
        {
            let mut settings = self.manager.settings.write();
            let t = &mut settings.theme;

            crate::glass::card_frame(theme, ui_style, Margin::same(14))
                .show(ui, |ui| {
                    let render_palette = |ui: &mut Ui, t: &mut ThemeConfig, changed: &mut bool| {
                        ui.label(RichText::new("Paleta de Cores").strong());
                        *changed |= color_row(ui, "Fundo Principal", &mut t.bg_primary);
                        *changed |= color_row(ui, "Fundo Secundário / Barra", &mut t.bg_secondary);
                        *changed |= color_row(ui, "Cartões", &mut t.bg_card);
                        *changed |= color_row(ui, "Destaque (Accent)", &mut t.accent);
                        *changed |= color_row(ui, "Texto Principal", &mut t.text_primary);
                        *changed |= color_row(ui, "Texto Secundário", &mut t.text_muted);
                        *changed |= color_row(ui, "Bordas", &mut t.border);
                        *changed |= color_row(ui, "Sucesso / Velocidade", &mut t.success);
                    };
                    let render_layout = |ui: &mut Ui, t: &mut ThemeConfig, changed: &mut bool| {
                        ui.label(RichText::new("Layout & Densidade").strong());
                        *changed |= styled_toggle(ui, &mut t.dark_mode, "Modo Escuro", theme).changed();
                        *changed |= styled_toggle(ui, &mut t.compact_mode, "Modo Compacto", theme).changed();
                        *changed |= styled_toggle(ui, &mut t.show_segment_bars, "Mostrar barras de segmentos HTTP", theme).changed();
                        *changed |= styled_toggle(ui, &mut t.show_speed_graph, "Mostrar gráfico de velocidade ao vivo", theme).changed();
                        *changed |= styled_slider(ui, &mut t.corner_radius, 0.0..=18.0, "Arredondamento", " px", theme).changed();
                        *changed |= styled_slider(ui, &mut t.font_scale, 0.85..=1.3, "Escala da Fonte", "x", theme).changed();
                        *changed |= styled_slider(ui, &mut t.sidebar_width, 180.0..=290.0, "Largura Sidebar", " px", theme).changed();
                    };

                    if ui.available_width() >= 640.0 {
                        ui.columns(2, |cols| {
                            render_palette(&mut cols[0], t, &mut changed);
                            render_layout(&mut cols[1], t, &mut changed);
                        });
                    } else {
                        render_palette(ui, t, &mut changed);
                        ui.add_space(10.0);
                        if ui_style == UiStyle::Classic {
                            ui.separator();
                        }
                        ui.add_space(6.0);
                        render_layout(ui, t, &mut changed);
                    }

                    ui.add_space(10.0);
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        ui.label("Salvar como tema customizado:");
                        styled_text_edit(
                            ui,
                            "custom_theme_name_input",
                            &mut self.custom_theme_name,
                            "Nome do tema...",
                            180.0,
                            false,
                            theme,
                        );
                        if accent_button(ui, "Salvar Tema", theme).clicked() && !self.custom_theme_name.trim().is_empty() {
                            save_custom = true;
                        }
                    });
                });

            if save_custom {
                let mut saved = settings.theme.clone();
                saved.name = self.custom_theme_name.trim().to_string();
                saved.preset_id = format!("custom_{}", saved.name.to_lowercase().replace(' ', "_"));
                settings.custom_themes.retain(|x| x.name != saved.name);
                settings.custom_themes.push(saved.clone());
                settings.theme = saved;
                changed = true;
            }
        }
        if changed {
            self.persist_settings_or_notify();
        }
        });
    }

    fn render_settings_view(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let lang = self.lang();
        ScrollArea::vertical()
            .id_salt("settings_view_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let is_glass = ui_style == UiStyle::LiquidGlass;
        let _ = is_glass;
        ui.heading(tr(lang, "Configurações"));
        ui.add_space(8.0);
        let mut changed = false;
        let cur_action = self.post_complete.action;
        let mut next_action: Option<OnAllCompleteAction> = None;
        {
            let mut s = self.manager.settings.write();
            let sys_lang = detect_system_language();
            crate::glass::card_frame(theme, ui_style, Margin::same(14))
                .show(ui, |ui| {
                    let cur_lang_label = language_option_label(s.language, sys_lang);
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        ui.label(RichText::new(format!("{}:", tr(lang, "Idioma"))).strong());
                        if ui_style.is_silicone() {
                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                            crate::silicone::silicone_dropdown(
                                ui,
                                "settings_language",
                                theme,
                                &cur_lang_label,
                                200.0,
                                |ui| {
                                    for l in AppLanguage::ALL {
                                        let lbl = language_option_label(l, sys_lang);
                                        if crate::silicone::silicone_dropdown_item(
                                            ui,
                                            &pal,
                                            &lbl,
                                            s.language == l,
                                        )
                                        .clicked()
                                            && s.language != l
                                        {
                                            s.language = l;
                                            changed = true;
                                        }
                                    }
                                },
                            );
                        } else {
                            egui::ComboBox::from_id_salt("settings_language")
                                .selected_text(cur_lang_label)
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for l in AppLanguage::ALL {
                                        let lbl = language_option_label(l, sys_lang);
                                        if ui.selectable_value(&mut s.language, l, lbl).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                        }
                    });
                    let cur_action_lbl = tr_on_all_complete(lang, cur_action);
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}:",
                                tr(lang, "Ação ao finalizar todos os downloads")
                            ))
                            .strong(),
                        );
                        if ui_style.is_silicone() {
                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(
                                theme, ui_style,
                            );
                            crate::silicone::silicone_dropdown(
                                ui,
                                "settings_on_complete",
                                theme,
                                cur_action_lbl,
                                200.0,
                                |ui| {
                                    for act in OnAllCompleteAction::ALL {
                                        let lbl = tr_on_all_complete(lang, act);
                                        if crate::silicone::silicone_dropdown_item(
                                            ui,
                                            &pal,
                                            lbl,
                                            act == cur_action,
                                        )
                                        .clicked()
                                            && act != cur_action
                                        {
                                            next_action = Some(act);
                                        }
                                    }
                                },
                            );
                        } else {
                            egui::ComboBox::from_id_salt("settings_on_complete")
                                .selected_text(cur_action_lbl)
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for act in OnAllCompleteAction::ALL {
                                        let lbl = tr_on_all_complete(lang, act);
                                        if ui.selectable_label(act == cur_action, lbl).clicked()
                                            && act != cur_action
                                        {
                                            next_action = Some(act);
                                        }
                                    }
                                });
                        }
                    });
                    ui.add_space(8.0);
                    if !ui_style.is_modern() {
                        ui.separator();
                    }
                    ui.label(RichText::new(tr(lang, "Pasta padrão de downloads:")).strong());
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        let mut dir_str = s.default_download_dir.to_string_lossy().to_string();
                        if styled_text_edit(
                            ui,
                            "settings_dl_dir",
                            &mut dir_str,
                            "",
                            300.0,
                            false,
                            theme,
                        )
                        .changed()
                        {
                            s.default_download_dir = PathBuf::from(dir_str);
                            changed = true;
                        }
                        if styled_button(ui, tr(lang, "Procurar"), theme).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                s.default_download_dir = p;
                                changed = true;
                            }
                        }
                    });
                    changed |= styled_toggle(
                        ui,
                        &mut s.categorize_into_subfolders,
                        tr(lang, "Organizar por categoria"),
                        theme,
                    ).changed();

                    ui.add_space(8.0);
                    if !ui_style.is_modern() {
                        ui.separator();
                    }
                    ui.label(RichText::new(tr(lang, "Motor & Rede")).strong());
                    changed |= styled_slider(
                        ui,
                        &mut s.max_concurrent_downloads,
                        1..=12,
                        tr(lang, "Downloads simultâneos"),
                        "",
                        theme,
                    )
                    .changed();
                    changed |= styled_slider(
                        ui,
                        &mut s.default_connections,
                        1..=32,
                        tr(lang, "Conexões por download"),
                        "",
                        theme,
                    )
                    .changed();
                    changed |= styled_toggle(
                        ui,
                        &mut s.clipboard_monitor,
                        if ui_style.is_modern() {
                            "Monitorar área de transferência"
                        } else {
                            "Monitorar área de transferência para links"
                        },
                        theme,
                    ).changed();
                    changed |= styled_toggle(
                        ui,
                        &mut s.auto_start_downloads,
                        if ui_style.is_modern() {
                            "Iniciar automaticamente"
                        } else {
                            "Iniciar downloads automaticamente ao adicionar"
                        },
                        theme,
                    ).changed();
                    changed |= styled_toggle(
                        ui,
                        &mut s.use_embedded_webview,
                        if ui_style.is_modern() {
                            "Captchas no VortexDL"
                        } else {
                            "Resolver captchas/Turnstile dentro do VortexDL (WebView2)"
                        },
                        theme,
                    ).changed();
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        ui.label(if ui_style.is_modern() {
                            "Ao fechar:"
                        } else {
                            "Ao clicar no X (fechar janela):"
                        });
                        let current_label = close_to_tray_label(s.close_to_tray);
                        let modes = [
                            CloseToTrayMode::WhenDownloading,
                            CloseToTrayMode::Always,
                            CloseToTrayMode::Never,
                        ];
                        if ui_style.is_silicone() {
                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                            crate::silicone::silicone_dropdown(
                                ui,
                                "close_to_tray_mode",
                                theme,
                                current_label,
                                230.0,
                                |ui| {
                                    for mode in modes {
                                        if crate::silicone::silicone_dropdown_item(
                                            ui,
                                            &pal,
                                            close_to_tray_label(mode),
                                            s.close_to_tray == mode,
                                        )
                                        .clicked()
                                        {
                                            s.close_to_tray = mode;
                                            changed = true;
                                        }
                                    }
                                },
                            );
                        } else {
                            egui::ComboBox::from_id_salt("close_to_tray_mode")
                                .selected_text(current_label)
                                .show_ui(ui, |ui| {
                                    for mode in modes {
                                        if ui
                                            .selectable_value(
                                                &mut s.close_to_tray,
                                                mode,
                                                close_to_tray_label(mode),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                        }
                    });

                    ui.add_space(8.0);
                    if !ui_style.is_modern() {
                        ui.separator();
                    }
                    ui.label(RichText::new("BitTorrent").strong());
                    changed |= styled_toggle(
                        ui,
                        &mut s.torrent_seed_after_complete,
                        "Continuar semeando após concluir",
                        theme,
                    ).changed();
                    changed |= styled_slider(
                        ui,
                        &mut s.torrent_max_ratio,
                        0.0..=5.0,
                        "Ratio máximo de seed (0 = ilimitado)",
                        "",
                        theme,
                    )
                    .changed();
                    let gui_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("vortex-gui.exe"));
                    let magnet_registered = is_magnet_protocol_registered(&gui_exe);
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        if styled_button(ui, "Associar links magnet:// no Windows", theme).clicked() {
                            match register_magnet_protocol_handler(&gui_exe) {
                                Ok(()) => {
                                    self.ext_reg_status = Some("Links magnet:// associados ao VortexDL.".to_string());
                                }
                                Err(e) => {
                                    self.ext_reg_status = Some(format!("Erro ao associar magnet://: {e}"));
                                }
                            }
                        }
                        if ui_style.is_silicone() {
                            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                            if magnet_registered {
                                crate::silicone::silicone_alert_pill(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeAlertKind::Success,
                                    "magnet:// associado",
                                );
                            } else {
                                crate::silicone::silicone_alert_pill(
                                    ui,
                                    &pal,
                                    crate::silicone::SiliconeAlertKind::Warning,
                                    "magnet:// não associado",
                                );
                            }
                        } else if magnet_registered {
                            pill(ui, "magnet:// associado", to_c32(theme.success), theme);
                        } else {
                            pill(ui, "magnet:// não associado", to_c32(theme.text_muted), theme);
                        }
                    });
                });
        }
        if changed {
            self.persist_settings_or_notify();
        }
        if let Some(act) = next_action {
            let (in_progress, finished) = self.in_progress_and_finished_counts();
            self.post_complete.set_action(act, in_progress, finished);
        }

        ui.add_space(12.0);
        crate::glass::card_frame(theme, ui_style, Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("Atualizações (GitHub Releases)").strong());
                ui.add_space(4.0);
                let mode_label = if is_portable_mode() {
                    "Modo Portátil"
                } else {
                    "Modo Instalado"
                };
                ui.label(
                    RichText::new(format!(
                        "Versão instalada: v{}  •  {}  •  Igniz608/DownloadManager",
                        current_app_version(),
                        mode_label
                    ))
                    .small()
                    .color(to_c32(theme.text_muted)),
                );
                ui.add_space(8.0);
                self.render_update_controls(ui, theme);
            });

        ui.add_space(12.0);
        crate::glass::card_frame(theme, ui_style, Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("Diagnóstico & Logs Anônimos").strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Coleta dados técnicos anônimos de todo o sistema (downloads/erros de rede, motor de mídia, extratores, torrents, extensão/IPC, sistema/GPU e interface) — sem nomes de usuário, cookies, URLs privadas ou arquivos pessoais.",
                    )
                    .small()
                    .color(to_c32(theme.text_muted)),
                );
                ui.add_space(8.0);
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    if accent_button(ui, "Enviar no GitHub (Anônimo)", theme).clicked() {
                        self.send_diagnostic_to_github(ui.ctx());
                    }
                    if styled_button(ui, "Copiar Relatório", theme).clicked() {
                        self.copy_diagnostic_report(ui.ctx());
                    }
                    if styled_button(ui, "Salvar Log (.txt)", theme).clicked() {
                        self.save_diagnostic_report(ui.ctx());
                    }
                });
                ui.add_space(6.0);
                let resp = ui.collapsing("Pré-visualizar relatório anônimo", |ui| {
                    if self.diagnostic_preview_cache.is_empty() {
                        self.diagnostic_preview_cache = self.build_diagnostic_report(ui.ctx());
                    }
                    styled_text_edit_multiline(
                        ui,
                        "diag_preview_multi",
                        &mut self.diagnostic_preview_cache,
                        "",
                        10,
                        f32::INFINITY,
                        true,
                        theme,
                    );
                });
                if resp.header_response.clicked() {
                    self.diagnostic_preview_cache = self.build_diagnostic_report(ui.ctx());
                }
            });
        });
    }

    fn render_new_http_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        if !self.show_new_http_modal {
            return;
        }
        let extractors = self.manager.settings.read().extractors.clone();
        let vp = ctx.content_rect();
        let modal_w = (vp.width() - 48.0).clamp(320.0, 520.0);
        let modal_max_h = (vp.height() - 96.0).max(200.0);
        styled_window("Novo Download", theme, ctx)
            .collapsible(false)
            .resizable(false)
            .constrain(true)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(modal_w);
                ui.set_max_width(modal_w);
                ScrollArea::vertical()
                    .id_salt("new_http_modal_scroll")
                    .max_height(modal_max_h)
                    .show(ui, |ui| {
                ui.label("URL (HTTP/HTTPS ou Magnet):");
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    let url_w = (ui.available_width() - 78.0).max(180.0);
                    let resp = styled_text_edit(
                        ui,
                        "new_http_url_input",
                        &mut self.new_http_url,
                        "",
                        url_w,
                        false,
                        theme,
                    );
                    if self.focus_new_http_url {
                        resp.request_focus();
                        self.focus_new_http_url = false;
                    }
                    if styled_button(ui, "Colar", theme).clicked() {
                        if let Some(txt) = read_clipboard_text() {
                            self.new_http_url = txt.trim().to_string();
                        }
                    }
                });

                let detected_media =
                    vortex_core::media_engine::detect_media_url(self.new_http_url.trim());
                if let Some(media_match) = detected_media {
                    let kind_label = if media_match.is_hls {
                        "Stream HLS detectado — será baixado via motor de vídeo."
                    } else if media_match.is_dash {
                        "Stream DASH detectado — será baixado via motor de vídeo."
                    } else {
                        "Link de vídeo detectado — será baixado automaticamente em alta qualidade (yt-dlp)."
                    };
                    ui.colored_label(
                        to_c32(theme.accent),
                        kind_label,
                    );
                }

                ui.label("Nome do arquivo (opcional — detectado via servidor):");
                styled_text_edit(
                    ui,
                    "new_http_filename_input",
                    &mut self.new_http_filename,
                    "",
                    f32::INFINITY,
                    false,
                    theme,
                );

                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label("Salvar em:");
                    styled_text_edit(
                        ui,
                        "new_http_dir_input",
                        &mut self.new_http_dir,
                        "",
                        300.0,
                        false,
                        theme,
                    );
                    if styled_button(ui, "Procurar", theme).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.new_http_dir = p.to_string_lossy().to_string();
                        }
                    }
                });

                styled_slider(
                    ui,
                    &mut self.new_http_connections,
                    1..=32,
                    "Conexões (Work-Stealing)",
                    "",
                    theme,
                );

                if detected_media.is_none() {
                    ui.add_space(6.0);
                    centered_wrap_row(ui, 10.0, 8.0, |ui| {
                        styled_toggle(ui, &mut self.new_http_auto_extract, "Auto-extrair", theme);
                        ui.label("Senha (opcional):");
                        styled_text_edit(
                            ui,
                            "new_http_pw_input",
                            &mut self.new_http_password,
                            "Senha do .rar / .zip / .7z",
                            210.0,
                            false,
                            theme,
                        );
                    });
                }

                ui.collapsing("Avançado (Headers, Checksum, Extrator)", |ui| {
                    ui.label("Referer (opcional):");
                    styled_text_edit(ui, "new_http_ref_input", &mut self.new_http_referer, "", f32::INFINITY, false, theme);
                    ui.label("Cookie (opcional):");
                    styled_text_edit(ui, "new_http_cookie_input", &mut self.new_http_cookie, "", f32::INFINITY, false, theme);
                    ui.label("Checksum esperado (sha256:... ou md5:...):");
                    styled_text_edit(ui, "new_http_csum_input", &mut self.new_http_checksum, "", f32::INFINITY, false, theme);
                    let modal_ext_lbl = extractor_display_name(&self.new_http_extractor_id, &extractors);
                    let modal_ui_style = crate::glass::active_ui_style(ui.ctx());
                    if modal_ui_style.is_silicone() {
                        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, modal_ui_style);
                        crate::silicone::silicone_dropdown(
                            ui,
                            "modal_ext_combo",
                            theme,
                            &modal_ext_lbl,
                            180.0,
                            |ui| {
                                if crate::silicone::silicone_dropdown_item(
                                    ui,
                                    &pal,
                                    "Auto",
                                    self.new_http_extractor_id == "auto",
                                )
                                .clicked()
                                {
                                    self.new_http_extractor_id = "auto".into();
                                }
                                for prof in &extractors {
                                    if crate::silicone::silicone_dropdown_item(
                                        ui,
                                        &pal,
                                        &prof.name,
                                        self.new_http_extractor_id == prof.id,
                                    )
                                    .clicked()
                                    {
                                        self.new_http_extractor_id = prof.id.clone();
                                    }
                                }
                            },
                        );
                    } else {
                        egui::ComboBox::from_id_salt("modal_ext_combo")
                            .selected_text(modal_ext_lbl)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.new_http_extractor_id, "auto".into(), "Auto");
                                for prof in &extractors {
                                    ui.selectable_value(&mut self.new_http_extractor_id, prof.id.clone(), &prof.name);
                                }
                            });
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if styled_button(ui, "Cancelar", theme).clicked() {
                        self.show_new_http_modal = false;
                    }
                    if detected_media.is_some() && styled_button(ui, "Escolher Qualidade...", theme).clicked() {
                        let url = self.new_http_url.trim().to_string();
                        if !url.is_empty() {
                            self.media_url = url.clone();
                            self.media_save_dir = self.new_http_dir.clone();
                            *self.media_probing.lock() = true;
                            *self.media_probe_result.lock() = None;
                            let mgr = self.manager.clone();
                            let probing = self.media_probing.clone();
                            let res_slot = self.media_probe_result.clone();
                            self.runtime.spawn(async move {
                                let res = mgr.probe_media(&url).await.map_err(|e| e.to_string());
                                *res_slot.lock() = Some(res);
                                *probing.lock() = false;
                            });
                            self.active_tab = NavTab::Media;
                            self.new_http_url.clear();
                            self.new_http_filename.clear();
                            self.show_new_http_modal = false;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_label = if detected_media.is_some() {
                            "Baixar Vídeo"
                        } else {
                            "Iniciar Download"
                        };
                        if accent_button(ui, btn_label, theme).clicked()
                            && !self.new_http_url.trim().is_empty()
                        {
                            let mut headers = HashMap::new();
                            if !self.new_http_referer.trim().is_empty() {
                                headers.insert("Referer".into(), self.new_http_referer.trim().into());
                            }
                            if !self.new_http_cookie.trim().is_empty() {
                                headers.insert("Cookie".into(), self.new_http_cookie.trim().into());
                            }
                            let _ = self.manager.add_http_download(NewDownloadRequest {
                                url: self.new_http_url.trim().to_string(),
                                filename: if self.new_http_filename.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.new_http_filename.trim().to_string())
                                },
                                save_dir: Some(PathBuf::from(&self.new_http_dir)),
                                connections: Some(self.new_http_connections),
                                headers,
                                checksum: if self.new_http_checksum.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.new_http_checksum.trim().to_string())
                                },
                                auto_extract: Some(self.new_http_auto_extract),
                                extractor_override: Some(self.new_http_extractor_id.clone()),
                                extract_password: if self.new_http_password.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.new_http_password.trim().to_string())
                                },
                                start_immediately: Some(true),
                            });
                            self.new_http_url.clear();
                            self.new_http_filename.clear();
                            self.new_http_password.clear();
                            self.show_new_http_modal = false;
                        }
                    });
                });
                });
            });
    }

    fn render_password_prompt_modal(
        &mut self,
        ctx: &egui::Context,
        snap: &ManagerSnapshot,
        theme: &ThemeConfig,
    ) {
        let Some(prompt) = snap.pending_password_prompts.first().cloned() else {
            self.pw_modal_id = None;
            return;
        };
        if self.pw_modal_id != Some(prompt.id) {
            self.pw_modal_id = Some(prompt.id);
            self.pw_modal_input.clear();
            self.pw_modal_focus = true;
            self.pw_modal_show_chars = false;
        }

        styled_window("Senha de Extração Necessária", theme, ctx)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(430.0);
                if prompt.wrong_password {
                    let modal_ui_style = crate::glass::active_ui_style(ui.ctx());
                    if modal_ui_style.is_silicone() {
                        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, modal_ui_style);
                        crate::silicone::silicone_alert_pill(
                            ui,
                            &pal,
                            crate::silicone::SiliconeAlertKind::Error,
                            "A senha informada está incorreta. Tente novamente:",
                        );
                    } else {
                        ui.label(
                            RichText::new("A senha informada está incorreta. Tente novamente:")
                                .color(to_c32(theme.error))
                                .strong(),
                        );
                    }
                } else {
                    ui.label(
                        RichText::new("Este arquivo compactado está protegido por senha:")
                            .color(to_c32(theme.text_muted)),
                    );
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new(&prompt.display_name)
                        .strong()
                        .color(to_c32(theme.text_primary)),
                );
                ui.add_space(8.0);

                let mut submit_now = false;
                ui.horizontal(|ui| {
                    let resp = styled_text_edit(
                        ui,
                        "pw_modal_input",
                        &mut self.pw_modal_input,
                        "Digite a senha do arquivo...",
                        270.0,
                        !self.pw_modal_show_chars,
                        theme,
                    );
                    if self.pw_modal_focus {
                        resp.request_focus();
                        self.pw_modal_focus = false;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_now = true;
                    }
                    if styled_button(
                        ui,
                        if self.pw_modal_show_chars {
                            "Ocultar"
                        } else {
                            "Mostrar"
                        },
                        theme,
                    )
                    .clicked()
                    {
                        self.pw_modal_show_chars = !self.pw_modal_show_chars;
                    }
                    if styled_button(ui, "Colar", theme).clicked() {
                        if let Some(txt) = read_clipboard_text() {
                            self.pw_modal_input = txt.trim().to_string();
                        }
                    }
                });

                ui.add_space(6.0);
                styled_toggle(
                    ui,
                    &mut self.pw_modal_save_to_list,
                    "Salvar esta senha na lista automática (Configurações / Extratores)",
                    theme,
                );
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    if styled_button(ui, "Cancelar", theme).clicked() {
                        self.manager.dismiss_password_prompt(prompt.id);
                        self.pw_modal_id = None;
                        self.pw_modal_input.clear();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can_submit = !self.pw_modal_input.trim().is_empty();
                        if ui
                            .add_enabled_ui(can_submit, |ui| accent_button(ui, "Extrair Agora", theme))
                            .inner
                            .clicked()
                        {
                            submit_now = true;
                        }
                    });
                });

                if submit_now && !self.pw_modal_input.trim().is_empty() {
                    let pw = self.pw_modal_input.trim().to_string();
                    self.manager
                        .submit_extraction_password(prompt.id, pw, self.pw_modal_save_to_list);
                    self.pw_modal_id = None;
                    self.pw_modal_input.clear();
                }
            });
    }

    fn render_set_password_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        let Some(target) = self.pw_edit_target.clone() else {
            return;
        };

        let (title_name, is_finished) = match &target {
            PasswordEditTarget::Download {
                name, is_finished, ..
            } => (name.as_str(), *is_finished),
            PasswordEditTarget::Package {
                name, all_finished, ..
            } => (name.as_str(), *all_finished),
        };

        styled_window("Senha de Extração", theme, ctx)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(410.0);
                ui.label(RichText::new(title_name).strong());
                ui.label(
                    RichText::new(if is_finished {
                        "Informe a senha para salvar e iniciar a extração:"
                    } else {
                        "Defina a senha agora — ela será usada automaticamente assim que o download concluir:"
                    })
                    .small()
                    .color(to_c32(theme.text_muted)),
                );
                ui.add_space(6.0);

                let mut save_only = false;
                let mut save_and_extract = false;

                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    let resp = styled_text_edit(
                        ui,
                        "pw_edit_input",
                        &mut self.pw_edit_input,
                        "Digite a senha (ou deixe vazio para limpar)...",
                        250.0,
                        !self.pw_edit_show_chars,
                        theme,
                    );
                    if self.pw_edit_focus {
                        resp.request_focus();
                        self.pw_edit_focus = false;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        if is_finished && !self.pw_edit_input.trim().is_empty() {
                            save_and_extract = true;
                        } else {
                            save_only = true;
                        }
                    }
                    if styled_button(
                        ui,
                        if self.pw_edit_show_chars {
                            "Ocultar"
                        } else {
                            "Mostrar"
                        },
                        theme,
                    )
                    .clicked()
                    {
                        self.pw_edit_show_chars = !self.pw_edit_show_chars;
                    }
                    if styled_button(ui, "Colar", theme).clicked() {
                        if let Some(txt) = read_clipboard_text() {
                            self.pw_edit_input = txt.trim().to_string();
                        }
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if styled_button(ui, "Cancelar", theme).clicked() {
                        self.pw_edit_target = None;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if is_finished && !self.pw_edit_input.trim().is_empty() {
                            if accent_button(ui, "Salvar e Extrair", theme).clicked() {
                                save_and_extract = true;
                            }
                            if styled_button(ui, "Apenas Salvar", theme).clicked() {
                                save_only = true;
                            }
                        } else if accent_button(ui, "Salvar Senha", theme).clicked() {
                            save_only = true;
                        }
                    });
                });

                if save_only || save_and_extract {
                    let pw_opt = if self.pw_edit_input.trim().is_empty() {
                        None
                    } else {
                        Some(self.pw_edit_input.trim().to_string())
                    };
                    match target {
                        PasswordEditTarget::Download { id, .. } => {
                            self.manager.set_download_password(id, pw_opt);
                            if save_and_extract {
                                self.manager.trigger_manual_extract(id, None);
                            }
                        }
                        PasswordEditTarget::Package { id, .. } => {
                            self.manager.set_package_password(id, pw_opt.clone());
                            if save_and_extract {
                                self.manager.trigger_package_extract(id, pw_opt);
                            }
                        }
                    }
                    self.pw_edit_target = None;
                    self.pw_edit_input.clear();
                }
            });
    }

    fn render_new_torrent_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        if !self.show_new_torrent_modal {
            return;
        }
        styled_window("Adicionar Torrent / Magnet", theme, ctx)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(460.0);
                ui.label("Link Magnet ou caminho do arquivo .torrent:");
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    styled_text_edit(ui, "new_torrent_src", &mut self.new_torrent_source, "", 350.0, false, theme);
                    if styled_button(ui, "Arquivo .torrent", theme).clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Torrent", &["torrent"])
                            .pick_file()
                        {
                            self.new_torrent_source = p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.add_space(6.0);
                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label("Salvar em:");
                    styled_text_edit(ui, "new_torrent_dir", &mut self.new_torrent_dir, "", 300.0, false, theme);
                    if styled_button(ui, "Procurar", theme).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.new_torrent_dir = p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if styled_button(ui, "Cancelar", theme).clicked() {
                        self.show_new_torrent_modal = false;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if accent_button(ui, "Adicionar Torrent", theme).clicked()
                            && !self.new_torrent_source.trim().is_empty()
                        {
                            let _ = self.manager.add_torrent_async(
                                self.new_torrent_source.trim(),
                                PathBuf::from(&self.new_torrent_dir),
                            );
                            self.new_torrent_source.clear();
                            self.show_new_torrent_modal = false;
                            self.active_tab = NavTab::Torrents;
                        }
                    });
                });
            });
    }

    fn render_delete_confirm_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        let lang = self.lang();
        let Some(target) = self.delete_confirm_target.clone() else {
            return;
        };

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.delete_confirm_target = None;
            return;
        }

        styled_window(tr(lang, "Excluir do Disco"), theme, ctx)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(450.0);
                match &target {
                    DeleteConfirmTarget::Download(entry) => {
                        ui.label(
                            RichText::new(tr(lang, "Deseja remover este download e apagar o arquivo do disco?"))
                                .color(to_c32(theme.text_primary)),
                        );
                        ui.add_space(6.0);
                        if entry.is_torrent_dir && entry.torrent_file_count > 1 {
                            ui.label(
                                RichText::new(&entry.filename)
                                    .strong()
                                    .color(to_c32(theme.text_primary)),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} ({} arquivos)",
                                    entry.save_dir.display(),
                                    entry.torrent_file_count
                                ))
                                .small()
                                .color(to_c32(theme.text_muted)),
                            );
                        } else {
                            ui.label(
                                RichText::new(entry.file_path.display().to_string())
                                    .small()
                                    .color(to_c32(theme.text_muted)),
                            );
                        }
                        if entry.is_active {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("O download está ativo no momento e será cancelado antes da exclusão.")
                                    .small()
                                    .color(to_c32(theme.warning)),
                            );
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                                self.delete_confirm_target = None;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if danger_button(ui, tr(lang, "Excluir do disco"), theme).clicked() {
                                    self.manager.remove_download(entry.id, true);
                                    self.selected_downloads.remove(&entry.id);
                                    if self.selected_id == Some(entry.id) {
                                        self.selected_id = None;
                                    }
                                    self.delete_confirm_target = None;
                                }
                                if styled_button(ui, tr(lang, "Remover só da lista"), theme).clicked() {
                                    self.manager.remove_download(entry.id, false);
                                    self.selected_downloads.remove(&entry.id);
                                    if self.selected_id == Some(entry.id) {
                                        self.selected_id = None;
                                    }
                                    self.delete_confirm_target = None;
                                }
                            });
                        });
                    }
                    DeleteConfirmTarget::Downloads(entries) => {
                        let count = entries.len();
                        let active_count = entries.iter().filter(|e| e.is_active).count();
                        ui.label(
                            RichText::new(format!(
                                "Deseja remover {count} download(s) selecionado(s) e apagar seus arquivos do disco?"
                            ))
                            .color(to_c32(theme.text_primary)),
                        );
                        ui.add_space(6.0);
                        ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            for entry in entries.iter().take(6) {
                                ui.label(
                                    RichText::new(format!("• {}", entry.filename))
                                        .small()
                                        .color(to_c32(theme.text_primary)),
                                );
                            }
                            if count > 6 {
                                ui.label(
                                    RichText::new(format!("… e mais {} item(ns)", count - 6))
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                );
                            }
                        });
                        if active_count > 0 {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "{active_count} download(s) ativo(s) serão cancelados antes da exclusão."
                                ))
                                .small()
                                .color(to_c32(theme.warning)),
                            );
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                                self.delete_confirm_target = None;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if danger_button(
                                    ui,
                                    format!("{} {count}", tr(lang, "Excluir do disco")),
                                    theme,
                                )
                                .clicked()
                                {
                                    for entry in entries {
                                        self.manager.remove_download(entry.id, true);
                                        self.selected_downloads.remove(&entry.id);
                                        if self.selected_id == Some(entry.id) {
                                            self.selected_id = None;
                                        }
                                    }
                                    self.delete_confirm_target = None;
                                }
                                if styled_button(ui, format!("{} ({count})", tr(lang, "Remover só da lista")), theme).clicked() {
                                    for entry in entries {
                                        self.manager.remove_download(entry.id, false);
                                        self.selected_downloads.remove(&entry.id);
                                        if self.selected_id == Some(entry.id) {
                                            self.selected_id = None;
                                        }
                                    }
                                    self.delete_confirm_target = None;
                                }
                            });
                        });
                    }
                    DeleteConfirmTarget::Package(entry) => {
                        ui.label(
                            RichText::new(format!(
                                "Deseja remover este pacote ({} parte(s)) e apagar seus arquivos do disco?",
                                entry.part_count
                            ))
                            .color(to_c32(theme.text_primary)),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(&entry.name)
                                .strong()
                                .color(to_c32(theme.text_primary)),
                        );
                        ui.label(
                            RichText::new(entry.save_dir.display().to_string())
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                                self.delete_confirm_target = None;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if danger_button(ui, tr(lang, "Excluir do disco"), theme).clicked() {
                                    self.manager.remove_package(entry.id, true);
                                    self.selected_packages.remove(&entry.id);
                                    self.delete_confirm_target = None;
                                }
                                if styled_button(ui, tr(lang, "Remover só da lista"), theme).clicked() {
                                    self.manager.remove_package(entry.id, false);
                                    self.selected_packages.remove(&entry.id);
                                    self.delete_confirm_target = None;
                                }
                            });
                        });
                    }
                    DeleteConfirmTarget::Packages(entries) => {
                        let count = entries.len();
                        let total_parts: usize = entries.iter().map(|e| e.part_count).sum();
                        ui.label(
                            RichText::new(format!(
                                "Deseja remover {count} pacote(s) ({total_parts} parte(s)) e apagar seus arquivos do disco?"
                            ))
                            .color(to_c32(theme.text_primary)),
                        );
                        ui.add_space(6.0);
                        ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            for entry in entries.iter().take(6) {
                                ui.label(
                                    RichText::new(format!(
                                        "• {} ({} parte(s))",
                                        entry.name, entry.part_count
                                    ))
                                    .small()
                                    .color(to_c32(theme.text_primary)),
                                );
                            }
                            if count > 6 {
                                ui.label(
                                    RichText::new(format!("… e mais {} pacote(s)", count - 6))
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                );
                            }
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                                self.delete_confirm_target = None;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if danger_button(
                                    ui,
                                    format!("{} {count}", tr(lang, "Excluir do disco")),
                                    theme,
                                )
                                .clicked()
                                {
                                    for entry in entries {
                                        self.manager.remove_package(entry.id, true);
                                        self.selected_packages.remove(&entry.id);
                                    }
                                    self.delete_confirm_target = None;
                                }
                                if styled_button(ui, format!("{} ({count})", tr(lang, "Remover só da lista")), theme).clicked() {
                                    for entry in entries {
                                        self.manager.remove_package(entry.id, false);
                                        self.selected_packages.remove(&entry.id);
                                    }
                                    self.delete_confirm_target = None;
                                }
                            });
                        });
                    }
                }
            });
    }

    fn render_compression_job_row(
        &self,
        ui: &mut Ui,
        job: &CompressionJobSnapshot,
        theme: &ThemeConfig,
    ) {
        let status_color = match &job.status {
            vortex_core::model::CompressionJobStatus::Completed => to_c32(theme.success),
            vortex_core::model::CompressionJobStatus::Failed(_) => to_c32(theme.error),
            vortex_core::model::CompressionJobStatus::Cancelled => to_c32(theme.warning),
            _ => to_c32(theme.accent),
        };
        let ui_style = crate::glass::active_ui_style(ui.ctx());
        let comp_card_frame = if ui_style.is_modern() {
            crate::glass::floating_panel_frame_for_style(theme, ui_style, Margin::symmetric(10, 8), 14)
        } else {
            Frame::new()
                .fill(to_c32(theme.bg_secondary))
                .stroke(Stroke::new(1.0, to_c32(theme.border)))
                .corner_radius(CornerRadius::same(theme.corner_radius.min(10.0) as u8))
                .inner_margin(Margin::symmetric(10, 8))
        };
        comp_card_frame
            .show(ui, |ui| {
                egui::Sides::new().shrink_left().truncate().show(
                    ui,
                    |ui| {
                        pill(ui, job.status.label(), status_color, theme);
                        ui.label(
                            RichText::new(&job.input_filename)
                                .strong()
                                .color(to_c32(theme.text_primary)),
                        );
                    },
                    |ui| {
                        if job.status.is_active() {
                            if styled_small_button(ui, "Cancelar", theme).clicked() {
                                self.manager.cancel_video_compression(job.id);
                            }
                        } else {
                            if styled_small_button(ui, "Dispensar", theme).clicked() {
                                self.manager.dismiss_compression_job(job.id);
                            }
                            if let Some(parent) = job.output_path.parent() {
                                if styled_small_button(ui, "Pasta", theme).clicked() {
                                    let _ = open::that(parent);
                                }
                            }
                            if matches!(
                                job.status,
                                vortex_core::model::CompressionJobStatus::Completed
                            ) && job.output_path.exists()
                            {
                                if styled_small_button(ui, "Abrir", theme).clicked() {
                                    let _ = open::that(&job.output_path);
                                }
                            }
                        }
                    },
                );

                ui.add_space(4.0);
                let bar = egui::ProgressBar::new(job.progress.clamp(0.0, 1.0))
                    .desired_height(6.0)
                    .fill(status_color);
                ui.add(bar);
                ui.add_space(3.0);

                ui.horizontal_wrapped(|ui| {
                    let size_txt = if let Some(final_sz) = job.final_size_bytes {
                        let pct = if job.original_size_bytes > 0 && final_sz < job.original_size_bytes
                        {
                            (((job.original_size_bytes - final_sz) as f64
                                / job.original_size_bytes as f64)
                                * 100.0)
                                .round() as u64
                        } else {
                            0
                        };
                        format!(
                            "{} -> {} (-{}%)",
                            format_bytes(job.original_size_bytes),
                            format_bytes(final_sz),
                            pct
                        )
                    } else {
                        format!(
                            "{} -> alvo ~{} ({:.0}%)",
                            format_bytes(job.original_size_bytes),
                            format_bytes(job.target_size_bytes),
                            job.progress * 100.0
                        )
                    };
                    ui.label(RichText::new(size_txt).small().color(to_c32(theme.text_muted)));
                    if let Some(spd) = job.speed_x {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(format!("{spd:.2}x"))
                                .small()
                                .strong()
                                .color(to_c32(theme.accent)),
                        );
                    }
                    if job.status.is_active() && job.eta_seconds.is_some() {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(
                            RichText::new(format!("ETA {}", format_eta(job.eta_seconds)))
                                .small()
                                .color(to_c32(theme.text_muted)),
                        );
                    }
                    if let vortex_core::model::CompressionJobStatus::Failed(ref err) = job.status {
                        ui.label(RichText::new("•").small().color(to_c32(theme.text_muted)));
                        ui.label(RichText::new(err).small().color(to_c32(theme.error)));
                    }
                });
            });
        ui.add_space(4.0);
    }

    fn render_video_compress_modal(
        &mut self,
        ctx: &egui::Context,
        snap: &ManagerSnapshot,
        theme: &ThemeConfig,
    ) {
        if !self.show_video_compress_modal {
            return;
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_video_compress_modal = false;
            return;
        }

        let mut open = self.show_video_compress_modal;
        let vp = ctx.content_rect();
        let modal_w = (vp.width() - 48.0).clamp(360.0, 620.0);
        let modal_max_h = (vp.height() - 96.0).max(220.0);
        styled_window("Comprimir Vídeo (Máxima Qualidade)", theme, ctx)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .constrain(true)
            .default_width(modal_w)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(modal_w.min(540.0));
                ui.set_max_width(modal_w);
                ScrollArea::vertical()
                    .id_salt("video_compress_modal_scroll")
                    .max_height(modal_max_h)
                    .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(6, 6))
                    .show(ui, |ui| {

                let modal_ui_style = crate::glass::active_ui_style(ui.ctx());
                if snap.media_tools.ffmpeg_path.is_none() {
                    let warn_frame = if modal_ui_style.is_modern() {
                        crate::glass::floating_panel_frame_for_style(theme, modal_ui_style, Margin::same(10), 14)
                    } else {
                        Frame::new()
                            .fill(to_c32(theme.bg_secondary))
                            .stroke(Stroke::new(1.0, to_c32(theme.warning)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(10))
                    };
                    warn_frame
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("FFmpeg não detectado. Instale com 1 clique para habilitar a compressão:")
                                        .small()
                                        .color(to_c32(theme.warning)),
                                );
                                if accent_button(ui, "Instalar FFmpeg (1-clique)", theme).clicked() {
                                    self.manager.install_ffmpeg_async();
                                }
                            });
                        });
                }

                centered_wrap_row(ui, 10.0, 8.0, |ui| {
                    ui.label("Vídeo:");
                    let input_w = (ui.available_width() - 210.0).clamp(180.0, 310.0);
                    styled_text_edit(
                        ui,
                        "compress_src_path",
                        &mut self.compress_source_path,
                        "Selecione um arquivo .mp4, .mkv, .mov, .webm...",
                        input_w,
                        false,
                        theme,
                    );
                    if styled_button(ui, "Procurar", theme).clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter(
                                "Vídeos",
                                &["mp4", "mkv", "mov", "avi", "webm", "flv", "m4v", "ts", "wmv"],
                            )
                            .pick_file()
                        {
                            self.compress_source_download_id = None;
                            self.compress_source_path = p.to_string_lossy().to_string();
                            self.trigger_video_probe(p);
                        }
                    }
                    let is_probing = *self.compress_probing.lock();
                    if ui
                        .add_enabled_ui(
                            !is_probing && !self.compress_source_path.trim().is_empty(),
                            |ui| styled_button(ui, "Analisar", theme),
                        )
                        .inner
                        .clicked()
                    {
                        let p = PathBuf::from(self.compress_source_path.trim());
                        self.trigger_video_probe(p);
                    }
                });

                ui.add_space(8.0);
                let is_probing = *self.compress_probing.lock();
                let probe_opt = self.compress_probe_result.lock().clone();

                if is_probing {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Analisando vídeo com ffprobe (resolução, fps, bitrate e áudio)...");
                    });
                } else if let Some(probe_res) = probe_opt {
                    match probe_res {
                        Err(err) => {
                            ui.label(
                                RichText::new(format!("Erro ao analisar vídeo: {err}"))
                                    .color(to_c32(theme.error)),
                            );
                        }
                        Ok(probe) => {
                            let probe_frame = if modal_ui_style.is_modern() {
                                crate::glass::floating_panel_frame_for_style(theme, modal_ui_style, Margin::same(10), 14)
                            } else {
                                Frame::new()
                                    .fill(to_c32(theme.bg_secondary))
                                    .stroke(Stroke::new(1.0, to_c32(theme.border)))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(10))
                            };
                            probe_frame
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(&probe.filename).strong());
                                        pill(
                                            ui,
                                            &format_bytes(probe.file_size_bytes),
                                            to_c32(theme.accent),
                                            theme,
                                        );
                                        if probe.width > 0 && probe.height > 0 {
                                            pill(
                                                ui,
                                                &format!("{}x{} · {:.0}fps", probe.width, probe.height, probe.fps),
                                                to_c32(theme.text_muted),
                                                theme,
                                            );
                                        }
                                        if probe.duration_secs > 0.0 {
                                            pill(
                                                ui,
                                                &format_duration(Some(probe.duration_secs)),
                                                to_c32(theme.text_muted),
                                                theme,
                                            );
                                        }
                                        pill(
                                            ui,
                                            &probe.video_codec.to_uppercase(),
                                            to_c32(theme.text_muted),
                                            theme,
                                        );
                                    });
                                });

                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Nível de Compressão (do menor corte de tamanho ao máximo):")
                                    .strong(),
                            );
                            ui.add_space(4.0);

                            let matched_level =
                                VideoCompressionLevel::from_ratio(self.compress_target_ratio);
                            centered_wrap_row(ui, 8.0, 8.0, |ui| {
                                for lvl in VideoCompressionLevel::ALL {
                                    let selected = matched_level == Some(lvl);
                                    let btn = if selected {
                                        accent_button(ui, lvl.label(), theme)
                                    } else {
                                        styled_button(ui, lvl.label(), theme)
                                    };
                                    if btn.on_hover_text(lvl.description()).clicked() {
                                        self.compress_target_ratio = lvl.target_ratio();
                                    }
                                }
                            });

                            let level_desc = matched_level
                                .map(|lvl| lvl.description())
                                .unwrap_or("Ajuste manual fino por tamanho alvo (arraste para escolher o MB final).");
                            ui.add_sized(
                                [ui.available_width(), 18.0],
                                egui::Label::new(
                                    RichText::new(level_desc)
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                )
                                .truncate(),
                            );

                            ui.add_space(10.0);
                            let plan = plan_video_compression(
                                &probe,
                                self.compress_target_ratio,
                                self.compress_codec,
                                self.compress_auto_downscale,
                            );

                            ui.label(
                                RichText::new("Ajuste fino por Tamanho Alvo (arraste para reduzir):")
                                    .strong(),
                            );
                            ui.add_space(4.0);

                            ui.horizontal(|ui| {
                                ui.spacing_mut().slider_width = 240.0;
                                let mut pct = (self.compress_target_ratio * 100.0).round();
                                if modal_ui_style.is_silicone() {
                                    if styled_slider(ui, &mut pct, 10.0..=95.0, "", "%", theme).changed() {
                                        self.compress_target_ratio = (pct / 100.0).clamp(0.10, 0.95);
                                    }
                                } else {
                                    let slider = egui::Slider::new(&mut pct, 10.0..=95.0)
                                        .step_by(1.0)
                                        .show_value(false)
                                        .trailing_fill(true);
                                    if crate::glass::add_slider(ui, slider).changed() {
                                        self.compress_target_ratio = (pct / 100.0).clamp(0.10, 0.95);
                                    }
                                }
                                ui.add_space(8.0);
                                let est_color = if plan.reduction_percent >= 65 {
                                    to_c32(theme.warning)
                                } else {
                                    to_c32(theme.success)
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "Vai ficar: ~{}  (-{}%)",
                                        format_bytes(plan.estimated_bytes),
                                        plan.reduction_percent
                                    ))
                                    .strong()
                                    .size(14.0)
                                    .color(est_color),
                                );
                            });

                            ui.add_space(8.0);
                            let note_frame = if modal_ui_style.is_modern() {
                                crate::glass::floating_panel_frame_for_style(theme, modal_ui_style, Margin::same(10), 14)
                            } else {
                                Frame::new()
                                    .fill(to_c32(theme.bg_secondary))
                                    .stroke(Stroke::new(1.0, to_c32(theme.border)))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(10))
                            };
                            note_frame
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&plan.quality_note)
                                                .small()
                                                .strong()
                                                .color(to_c32(theme.accent)),
                                        )
                                        .truncate(),
                                    );
                                    ui.add_space(3.0);
                                    let res_str = if plan.out_width > 0 && plan.out_height > 0 {
                                        if plan.downscaled {
                                            format!(
                                                "{}x{} (de {}x{})",
                                                plan.out_width,
                                                plan.out_height,
                                                probe.width,
                                                probe.height
                                            )
                                        } else {
                                            format!("{}x{} (nativa)", plan.out_width, plan.out_height)
                                        }
                                    } else {
                                        "Original".to_string()
                                    };
                                    let audio_str = if !probe.has_audio {
                                        "Sem áudio".to_string()
                                    } else if plan.copy_audio {
                                        format!(
                                            "Original preservado ({} kbps)",
                                            plan.audio_bitrate_bps / 1000
                                        )
                                    } else {
                                        format!("AAC {} kbps", plan.audio_bitrate_bps / 1000)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Resolução: {}  •  Vídeo: {} kbps  •  Áudio: {}",
                                                res_str,
                                                plan.video_bitrate_bps / 1000,
                                                audio_str
                                            ))
                                            .small()
                                            .color(to_c32(theme.text_muted)),
                                        )
                                        .truncate(),
                                    );
                                });

                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Codec:");
                                let codecs = [
                                    VideoCompressionCodec::Hevc,
                                    VideoCompressionCodec::H264,
                                ];
                                if modal_ui_style.is_silicone() {
                                    let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, modal_ui_style);
                                    crate::silicone::silicone_dropdown(
                                        ui,
                                        "compress_codec_combo",
                                        theme,
                                        self.compress_codec.label(),
                                        280.0,
                                        |ui| {
                                            for c in codecs {
                                                if crate::silicone::silicone_dropdown_item(
                                                    ui,
                                                    &pal,
                                                    c.label(),
                                                    self.compress_codec == c,
                                                )
                                                .clicked()
                                                {
                                                    self.compress_codec = c;
                                                }
                                            }
                                        },
                                    );
                                } else {
                                    egui::ComboBox::from_id_salt("compress_codec_combo")
                                        .selected_text(self.compress_codec.label())
                                        .width(280.0)
                                        .show_ui(ui, |ui| {
                                            for c in codecs {
                                                ui.selectable_value(
                                                    &mut self.compress_codec,
                                                    c,
                                                    c.label(),
                                                );
                                            }
                                        });
                                }
                            });
                            styled_toggle(
                                ui,
                                &mut self.compress_auto_downscale,
                                "Proteger nitidez ajustando resolução se o tamanho escolhido for muito pequeno",
                                theme,
                            );
                            styled_toggle(
                                ui,
                                &mut self.compress_replace_original,
                                "Substituir o arquivo original (desmarcado = cria cópia _comprimido.mp4)",
                                theme,
                            );

                            if let Some(ref err) = self.compress_error {
                                ui.add_space(4.0);
                                if modal_ui_style.is_silicone() {
                                    let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, modal_ui_style);
                                    crate::silicone::silicone_alert_pill(
                                        ui,
                                        &pal,
                                        crate::silicone::SiliconeAlertKind::Error,
                                        err,
                                    );
                                } else {
                                    ui.label(RichText::new(err).small().color(to_c32(theme.error)));
                                }
                            }

                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if styled_button(ui, "Fechar", theme).clicked() {
                                    self.show_video_compress_modal = false;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let can_start = snap.media_tools.ffmpeg_path.is_some();
                                    if ui
                                        .add_enabled_ui(can_start, |ui| {
                                            accent_button(ui, "Comprimir Agora", theme)
                                        })
                                        .inner
                                        .clicked()
                                    {
                                        match self.manager.start_video_compression(
                                            probe.clone(),
                                            self.compress_target_ratio,
                                            self.compress_codec,
                                            self.compress_auto_downscale,
                                            self.compress_replace_original,
                                            self.compress_source_download_id,
                                        ) {
                                            Ok(_) => {
                                                self.compress_error = None;
                                            }
                                            Err(e) => {
                                                self.compress_error = Some(e.to_string());
                                            }
                                        }
                                    }
                                });
                            });
                        }
                    }
                } else {
                    ui.label(
                        RichText::new("Escolha um arquivo de vídeo no seu PC (ou clique em 'Comprimir' em qualquer vídeo baixado) para calcular a melhor qualidade possível no tamanho desejado.")
                            .small()
                            .color(to_c32(theme.text_muted)),
                    );
                }

                if !snap.compression_jobs.is_empty() {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(RichText::new("Fila de Compressão:").strong());
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                        for job in &snap.compression_jobs {
                            self.render_compression_job_row(ui, job, theme);
                        }
                    });
                }
                });
                });
            });

        if !open {
            self.show_video_compress_modal = false;
        }
    }

    fn trigger_update_check(&mut self, open_modal: bool) {
        if matches!(
            *self.update_status.lock(),
            AppUpdateStatus::Checking | AppUpdateStatus::Downloading { .. } | AppUpdateStatus::ReadyToRestart
        ) {
            if open_modal {
                self.show_update_modal = true;
            }
            return;
        }
        *self.update_status.lock() = AppUpdateStatus::Checking;
        if open_modal {
            self.show_update_modal = true;
        }
        let status_arc = Arc::clone(&self.update_status);
        let mgr = Arc::clone(&self.manager);
        self.runtime.spawn(async move {
            let client = reqwest::Client::new();
            let next = match check_for_updates(&client).await {
                Ok(info) if info.update_available => AppUpdateStatus::Available(info),
                Ok(info) => AppUpdateStatus::UpToDate(info),
                Err(e) => AppUpdateStatus::Error(e.to_string()),
            };
            *status_arc.lock() = next;
            mgr.request_ui_repaint();
        });
    }

    fn trigger_update_install(&mut self, info: ReleaseUpdateInfo) {
        if matches!(
            *self.update_status.lock(),
            AppUpdateStatus::Downloading { .. } | AppUpdateStatus::ReadyToRestart
        ) {
            return;
        }
        *self.update_status.lock() = AppUpdateStatus::Downloading {
            info: info.clone(),
            downloaded_bytes: 0,
            total_bytes: None,
        };
        let status_arc = Arc::clone(&self.update_status);
        let mgr = Arc::clone(&self.manager);
        self.runtime.spawn(async move {
            let client = reqwest::Client::new();
            let info_cb = info.clone();
            let status_cb = Arc::clone(&status_arc);
            let mgr_cb = Arc::clone(&mgr);
            let res = download_and_launch_update(&client, &info, move |downloaded, total| {
                *status_cb.lock() = AppUpdateStatus::Downloading {
                    info: info_cb.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                };
                mgr_cb.request_ui_repaint();
            })
            .await;

            match res {
                Ok(UpdateLaunchOutcome::RestartingNow) => {
                    *status_arc.lock() = AppUpdateStatus::ReadyToRestart;
                }
                Ok(UpdateLaunchOutcome::OpenBrowser(url)) => {
                    let _ = open::that(&url);
                    *status_arc.lock() = AppUpdateStatus::Available(info);
                }
                Err(e) => {
                    *status_arc.lock() = AppUpdateStatus::Error(e.to_string());
                }
            }
            mgr.request_ui_repaint();
        });
    }

    fn render_update_controls(&mut self, ui: &mut Ui, theme: &ThemeConfig) {
        let state = self.update_status.lock().clone();
        match state {
            AppUpdateStatus::Idle => {
                ui.horizontal(|ui| {
                    if accent_button(ui, "Verificar Atualização", theme).clicked() {
                        self.trigger_update_check(false);
                    }
                    ui.label(
                        RichText::new("Consulta a última release publicada no GitHub.")
                            .small()
                            .color(to_c32(theme.text_muted)),
                    );
                });
            }
            AppUpdateStatus::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Verificando atualizações no GitHub...");
                });
            }
            AppUpdateStatus::UpToDate(info) => {
                ui.horizontal_wrapped(|ui| {
                    pill(ui, "Atualizado", to_c32(theme.success), theme);
                    ui.label(
                        RichText::new(format!(
                            "Você já está na versão mais recente (v{}).",
                            info.latest_version
                        ))
                        .color(to_c32(theme.text_primary)),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if styled_button(ui, "Verificar Novamente", theme).clicked() {
                        self.trigger_update_check(false);
                    }
                    if styled_button(ui, "Abrir Release no GitHub", theme).clicked() {
                        let _ = open::that(&info.html_url);
                    }
                });
            }
            AppUpdateStatus::Available(info) => {
                ui.horizontal_wrapped(|ui| {
                    pill(ui, "Nova versão disponível", to_c32(theme.accent), theme);
                    ui.label(
                        RichText::new(format!(
                            "v{} -> v{}",
                            info.current_version, info.latest_version
                        ))
                        .strong()
                        .color(to_c32(theme.text_primary)),
                    );
                });
                if !info.release_notes.trim().is_empty() {
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(to_c32(theme.bg_secondary))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                                ui.label(
                                    RichText::new(info.release_notes.trim())
                                        .small()
                                        .color(to_c32(theme.text_muted)),
                                );
                            });
                        });
                }
                ui.add_space(8.0);
                let has_package = if is_portable_mode() {
                    info.portable_asset.is_some() || info.installer_asset.is_some()
                } else {
                    info.installer_asset.is_some() || info.portable_asset.is_some()
                };
                ui.horizontal_wrapped(|ui| {
                    let btn_label = if has_package {
                        "Baixar e Atualizar Agora"
                    } else {
                        "Baixar no GitHub"
                    };
                    if accent_button(ui, btn_label, theme).clicked() {
                        self.trigger_update_install(info.clone());
                    }
                    if styled_button(ui, "Ver no GitHub", theme).clicked() {
                        let _ = open::that(&info.html_url);
                    }
                    if styled_button(ui, "Verificar Novamente", theme).clicked() {
                        self.trigger_update_check(false);
                    }
                });
            }
            AppUpdateStatus::Downloading {
                info,
                downloaded_bytes,
                total_bytes,
            } => {
                ui.label(
                    RichText::new(format!(
                        "Baixando VortexDL v{}...",
                        info.latest_version
                    ))
                    .strong(),
                );
                let frac = match total_bytes {
                    Some(t) if t > 0 => (downloaded_bytes as f32 / t as f32).clamp(0.0, 1.0),
                    _ => 0.0,
                };
                let bar_text = match total_bytes {
                    Some(t) if t > 0 => format!(
                        "{} / {} ({:.0}%)",
                        format_bytes(downloaded_bytes),
                        format_bytes(t),
                        frac * 100.0
                    ),
                    _ => format_bytes(downloaded_bytes),
                };
                ui.add(egui::ProgressBar::new(frac).text(bar_text).animate(true));
                ui.label(
                    RichText::new("Ao concluir, o VortexDL será fechado, atualizado e reaberto automaticamente.")
                        .small()
                        .color(to_c32(theme.text_muted)),
                );
            }
            AppUpdateStatus::ReadyToRestart => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Aplicando atualização e reiniciando o VortexDL...");
                });
            }
            AppUpdateStatus::Error(err) => {
                ui.label(
                    RichText::new(format!("Erro ao atualizar: {err}"))
                        .small()
                        .color(to_c32(theme.error)),
                );
                ui.add_space(6.0);
                if styled_button(ui, "Tentar Novamente", theme).clicked() {
                    self.trigger_update_check(false);
                }
            }
        }
    }

    fn render_update_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        if !self.show_update_modal {
            return;
        }
        let mut open = true;
        let is_busy = matches!(
            *self.update_status.lock(),
            AppUpdateStatus::Downloading { .. } | AppUpdateStatus::ReadyToRestart
        );
        styled_window("Atualização do VortexDL", theme, ctx)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(480.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Versão atual: v{}  •  Repositório: Igniz608/DownloadManager",
                        current_app_version()
                    ))
                    .small()
                    .color(to_c32(theme.text_muted)),
                );
                ui.add_space(8.0);
                self.render_update_controls(ui, theme);
                if !is_busy {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if styled_button(ui, "Fechar", theme).clicked() {
                                self.show_update_modal = false;
                            }
                        });
                    });
                }
            });
        if !open && !is_busy {
            self.show_update_modal = false;
        }
    }

    fn in_progress_and_finished_counts(&self) -> (usize, usize) {
        let dls = self.manager.downloads.read();
        let mut in_progress = dls
            .iter()
            .filter(|d| {
                matches!(
                    d.status,
                    DownloadStatus::Queued
                        | DownloadStatus::Probing
                        | DownloadStatus::Downloading
                        | DownloadStatus::Merging
                        | DownloadStatus::Extracting
                )
            })
            .count();
        if self.pending_auto_download.is_some() {
            in_progress += 1;
        }
        let finished = dls.iter().filter(|d| d.status.is_finished()).count();
        (in_progress, finished)
    }

    fn poll_post_download_action(&mut self, ctx: &egui::Context) {
        let (in_progress, finished) = self.in_progress_and_finished_counts();
        match self.post_complete.poll(in_progress, finished, Instant::now()) {
            PostActionPoll::StartedCountdown => {
                Self::restore_main_window(ctx);
            }
            PostActionPoll::Execute(action) => {
                self.execute_post_download_action(ctx, action);
            }
            PostActionPoll::Idle | PostActionPoll::CountingDown(_) => {}
        }
    }

    fn execute_post_download_action(&mut self, ctx: &egui::Context, action: OnAllCompleteAction) {
        self.manager.persist_on_exit();
        match action {
            OnAllCompleteAction::None => {}
            OnAllCompleteAction::CloseApp => {
                self.quit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            OnAllCompleteAction::Sleep => {
                #[cfg(windows)]
                {
                    #[link(name = "powrprof")]
                    unsafe extern "system" {
                        fn SetSuspendState(
                            hibernate: u8,
                            force: u8,
                            wakeup_events_disabled: u8,
                        ) -> u8;
                    }
                    unsafe {
                        let _ = SetSuspendState(0, 0, 0);
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = std::process::Command::new("systemctl").arg("suspend").spawn();
                }
            }
            OnAllCompleteAction::Hibernate => {
                #[cfg(windows)]
                {
                    #[link(name = "powrprof")]
                    unsafe extern "system" {
                        fn SetSuspendState(
                            hibernate: u8,
                            force: u8,
                            wakeup_events_disabled: u8,
                        ) -> u8;
                    }
                    let ok = unsafe { SetSuspendState(1, 0, 0) } != 0;
                    if !ok {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        let _ = std::process::Command::new("shutdown")
                            .args(["/h"])
                            .creation_flags(CREATE_NO_WINDOW)
                            .spawn();
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = std::process::Command::new("systemctl").arg("hibernate").spawn();
                }
            }
            OnAllCompleteAction::Restart => {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let _ = std::process::Command::new("shutdown")
                        .args(["/r", "/t", "0"])
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn();
                }
                #[cfg(not(windows))]
                {
                    let _ = std::process::Command::new("systemctl").arg("reboot").spawn();
                }
            }
            OnAllCompleteAction::Shutdown => {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let _ = std::process::Command::new("shutdown")
                        .args(["/s", "/t", "0"])
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn();
                }
                #[cfg(not(windows))]
                {
                    let _ = std::process::Command::new("systemctl").arg("poweroff").spawn();
                }
            }
        }
    }

    fn render_post_complete_modal(&mut self, ctx: &egui::Context, theme: &ThemeConfig) {
        let Some(deadline) = self.post_complete.countdown_deadline else {
            return;
        };
        let lang = self.lang();
        let ui_style = crate::glass::active_ui_style(ctx);
        let now = Instant::now();
        let remaining_secs = deadline.saturating_duration_since(now).as_secs_f32();
        let frac = (remaining_secs / 30.0).clamp(0.0, 1.0);
        let secs_ceil = remaining_secs.ceil().max(1.0) as u64;
        let action = self.post_complete.action;
        let action_label = tr_on_all_complete(lang, action);

        let mut cancel_clicked = false;
        let mut execute_now_clicked = false;

        styled_window(tr(lang, "Contagem regressiva — Ação Pós-Download"), theme, ctx)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([420.0, 175.0])
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(tr(lang, "Todos os downloads foram concluídos."))
                        .strong()
                        .color(to_c32(theme.text_primary)),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "{} {secs_ceil}s: {action_label}",
                        tr(lang, "A ação será executada automaticamente em"),
                    ))
                    .color(to_c32(theme.text_muted)),
                );
                ui.add_space(10.0);
                if ui_style.is_silicone() {
                    let pal =
                        crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
                    crate::silicone::silicone_progress_bar(ui, &pal, frac, pal.warning, 10.0);
                } else {
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_height(8.0)
                            .fill(to_c32(theme.warning)),
                    );
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if styled_button(ui, tr(lang, "Cancelar"), theme).clicked() {
                        cancel_clicked = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if accent_button(ui, tr(lang, "Executar agora"), theme).clicked() {
                            execute_now_clicked = true;
                        }
                    });
                });
            });

        if cancel_clicked {
            self.post_complete.cancel();
        } else if execute_now_clicked {
            self.post_complete.cancel();
            self.execute_post_download_action(ctx, action);
        }
    }
}

fn accent_button(ui: &mut Ui, text: impl Into<String>, theme: &ThemeConfig) -> egui::Response {
    let text = text.into();
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    match ui_style {
        UiStyle::LiquidGlass => {
            let acc = to_c32(theme.accent);
            return crate::glass::glass_button(
                ui,
                &text,
                Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 230),
                Color32::WHITE,
                Some(acc),
                theme.dark_mode,
            );
        }
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            return crate::silicone::silicone_pill_button(ui, &pal, &text, None, true, None);
        }
        UiStyle::Classic => {}
    }
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
            .fill(to_c32(theme.accent)),
    )
}

fn danger_button(ui: &mut Ui, text: impl Into<String>, theme: &ThemeConfig) -> egui::Response {
    let text = text.into();
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    match ui_style {
        UiStyle::LiquidGlass => {
            let err = to_c32(theme.error);
            return crate::glass::glass_button(
                ui,
                &text,
                Color32::from_rgba_unmultiplied(err.r(), err.g(), err.b(), 228),
                Color32::WHITE,
                Some(err),
                theme.dark_mode,
            );
        }
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            return crate::silicone::silicone_pill_button(
                ui,
                &pal,
                &text,
                None,
                true,
                Some(pal.danger),
            );
        }
        UiStyle::Classic => {}
    }
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
            .fill(to_c32(theme.error)),
    )
}

fn danger_outline_button(
    ui: &mut Ui,
    text: impl Into<String>,
    theme: &ThemeConfig,
) -> egui::Response {
    let text = text.into();
    let err_c = to_c32(theme.error);
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    match ui_style {
        UiStyle::LiquidGlass => {
            return crate::glass::glass_button(
                ui,
                &text,
                Color32::from_rgba_unmultiplied(err_c.r(), err_c.g(), err_c.b(), 32),
                err_c,
                None,
                theme.dark_mode,
            );
        }
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            return crate::silicone::silicone_pill_button(
                ui,
                &pal,
                &text,
                None,
                false,
                Some(crate::silicone::mix(pal.surface, pal.danger, 0.25)),
            );
        }
        UiStyle::Classic => {}
    }
    ui.add(
        egui::Button::new(RichText::new(text).color(err_c)).stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(err_c.r(), err_c.g(), err_c.b(), 110),
        )),
    )
}

fn attach_file_drag(
    resp: egui::Response,
    item: &DownloadItem,
    lang: crate::i18n::ResolvedLang,
    show_filename_tooltip: bool,
) -> egui::Response {
    let can_drag = item.status == DownloadStatus::Completed && item.file_path.exists();
    if !can_drag {
        return if show_filename_tooltip {
            resp.on_hover_text(&item.filename)
        } else {
            resp
        };
    }
    let hint = tr(lang, "Arraste para enviar ou copiar o arquivo");
    let tip = if show_filename_tooltip {
        format!("{}\n{hint}", item.filename)
    } else {
        hint.to_string()
    };
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);

    let drag_key = egui::Id::NULL.with("vortex_os_drag_pending");
    let cooldown_key = egui::Id::NULL.with("vortex_os_drag_last_time");
    let now = resp.ctx.input(|i| i.time);

    if resp.contains_pointer() && resp.ctx.input(|i| i.pointer.primary_pressed()) {
        if let Some(pos) = resp.ctx.input(|i| i.pointer.interact_pos()) {
            resp.ctx.data_mut(|d| d.insert_temp(drag_key, (resp.id, pos)));
        }
    }

    let mut trigger_drag = resp.drag_started_by(egui::PointerButton::Primary);
    if !trigger_drag && resp.ctx.input(|i| i.pointer.primary_down()) {
        if let Some((pending_id, orig)) = resp.ctx.data(|d| d.get_temp::<(egui::Id, Pos2)>(drag_key)) {
            if pending_id == resp.id {
                if let Some(cur) = resp.ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos())) {
                    if cur.distance(orig) >= 4.0 {
                        trigger_drag = true;
                    }
                }
            }
        }
    }

    if !resp.ctx.input(|i| i.pointer.primary_down()) {
        if let Some((pending_id, _)) = resp.ctx.data(|d| d.get_temp::<(egui::Id, Pos2)>(drag_key)) {
            if pending_id == resp.id {
                resp.ctx.data_mut(|d| d.remove::<(egui::Id, Pos2)>(drag_key));
            }
        }
    }

    if trigger_drag {
        let last_t = resp
            .ctx
            .data(|d| d.get_temp::<f64>(cooldown_key))
            .unwrap_or(-10.0);
        if now - last_t > 0.25 {
            resp.ctx.data_mut(|d| {
                d.remove::<(egui::Id, Pos2)>(drag_key);
                d.insert_temp(cooldown_key, now);
            });
            crate::taskbar::start_os_file_drag(&item.file_path);
        }
    }
    resp
}

fn styled_button(ui: &mut Ui, text: impl Into<String>, theme: &ThemeConfig) -> egui::Response {
    let text = text.into();
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    match ui_style {
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            crate::silicone::silicone_pill_button(ui, &pal, &text, None, false, None)
        }
        UiStyle::LiquidGlass => crate::glass::glass_secondary_button(ui, &text, theme),
        UiStyle::Classic => ui.button(text),
    }
}

fn styled_small_button(ui: &mut Ui, text: impl Into<String>, theme: &ThemeConfig) -> egui::Response {
    let text = text.into();
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    match ui_style {
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            crate::silicone::silicone_small_pill_button(ui, &pal, &text)
        }
        UiStyle::LiquidGlass => crate::glass::glass_secondary_button(ui, &text, theme),
        UiStyle::Classic => ui.small_button(text),
    }
}

fn styled_toggle(
    ui: &mut Ui,
    checked: &mut bool,
    label: &str,
    theme: &ThemeConfig,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    if ui_style.is_silicone() {
        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
        if label.is_empty() {
            crate::silicone::silicone_checkbox(ui, &pal, checked)
        } else {
            crate::silicone::silicone_switch(ui, &pal, checked, label)
        }
    } else {
        ui.checkbox(checked, label)
    }
}

fn styled_text_edit(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
    password: bool,
    theme: &ThemeConfig,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    if ui_style.is_silicone() {
        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
        crate::silicone::silicone_text_input(ui, id_salt, &pal, text, hint, width, password, false)
    } else {
        let mut te = egui::TextEdit::singleline(text)
            .password(password)
            .desired_width(width);
        if !hint.is_empty() {
            te = te.hint_text(hint);
        }
        ui.add(te)
    }
}

fn styled_text_edit_multiline(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    rows: usize,
    width: f32,
    monospace: bool,
    theme: &ThemeConfig,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    if ui_style.is_silicone() {
        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
        crate::silicone::silicone_text_input_multiline(
            ui, id_salt, &pal, text, hint, rows, width, monospace,
        )
    } else {
        let mut te = egui::TextEdit::multiline(text)
            .desired_rows(rows)
            .desired_width(width);
        if !hint.is_empty() {
            te = te.hint_text(hint);
        }
        if monospace {
            te = te.font(egui::TextStyle::Monospace);
        }
        ui.add(te)
    }
}

fn styled_slider<Num: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    label: &str,
    suffix: &str,
    theme: &ThemeConfig,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    if ui_style.is_silicone() {
        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
        crate::silicone::silicone_slider(ui, &pal, value, range, label, suffix)
    } else {
        let mut s = egui::Slider::new(value, range).text(label);
        if !suffix.is_empty() {
            s = s.suffix(suffix);
        }
        crate::glass::add_slider(ui, s)
    }
}

fn centered_wrap_row(
    ui: &mut Ui,
    spacing_x: f32,
    spacing_y: f32,
    add_contents: impl FnOnce(&mut Ui),
) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 32.0;
        ui.spacing_mut().item_spacing = Vec2::new(spacing_x, spacing_y);
        ui.horizontal_wrapped(add_contents);
    });
}

fn styled_window<'a>(title: &'a str, theme: &ThemeConfig, ctx: &egui::Context) -> egui::Window<'a> {
    let vp = ctx.content_rect();
    let max_w = (vp.width() - 24.0).max(280.0);
    let max_h = (vp.height() - 24.0).max(220.0);
    let w = egui::Window::new(title)
        .max_width(max_w)
        .max_height(max_h);
    let ui_style = crate::glass::active_ui_style(ctx);
    if ui_style.is_silicone() {
        w.frame(crate::silicone::silicone_panel_frame_for_style(
            theme,
            ui_style,
            Margin::same(16),
        ))
    } else {
        w
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ViewportClampAction {
    inner_size: Option<Vec2>,
    outer_position: Option<egui::Pos2>,
}

fn compute_initial_viewport_clamp(
    monitor_size: Vec2,
    inner_rect: egui::Rect,
    outer_rect: Option<egui::Rect>,
    maximized: bool,
    fullscreen: bool,
    minimized: bool,
) -> ViewportClampAction {
    if maximized
        || fullscreen
        || minimized
        || monitor_size.x <= 0.0
        || monitor_size.y <= 0.0
        || inner_rect.width() <= 1.0
        || inner_rect.height() <= 1.0
    {
        return ViewportClampAction {
            inner_size: None,
            outer_position: None,
        };
    }

    let (chrome_w, chrome_h) = match outer_rect {
        Some(outer)
            if outer.width() >= inner_rect.width() && outer.height() >= inner_rect.height() =>
        {
            (
                (outer.width() - inner_rect.width()).clamp(0.0, 40.0),
                (outer.height() - inner_rect.height()).clamp(0.0, 72.0),
            )
        }
        _ => (16.0, 39.0),
    };

    const TASKBAR_RESERVE_H: f32 = 48.0;
    const MARGIN_W: f32 = 16.0;
    let max_inner_w = (monitor_size.x - chrome_w - MARGIN_W).max(320.0);
    let max_inner_h = (monitor_size.y - chrome_h - TASKBAR_RESERVE_H).max(320.0);
    let min_w = 680.0_f32.min(max_inner_w);
    let min_h = 480.0_f32.min(max_inner_h);

    let need_resize =
        inner_rect.width() > max_inner_w + 1.0 || inner_rect.height() > max_inner_h + 1.0;
    let target_w = inner_rect.width().clamp(min_w, max_inner_w).floor();
    let target_h = inner_rect.height().clamp(min_h, max_inner_h).floor();
    let inner_size = need_resize.then_some(Vec2::new(target_w, target_h));

    let outer_position = outer_rect.and_then(|outer| {
        // Only adjust window position when it belongs to the primary monitor coordinate space
        // so secondary monitors with negative or offset origins are never moved unexpectedly.
        let on_primary_origin = outer.min.x >= -16.0
            && outer.min.x < monitor_size.x
            && outer.min.y >= -16.0
            && outer.min.y < monitor_size.y;
        if !on_primary_origin {
            return None;
        }
        let target_outer_w = if need_resize {
            target_w + chrome_w
        } else {
            outer.width()
        };
        let target_outer_h = if need_resize {
            target_h + chrome_h
        } else {
            outer.height()
        };
        let work_h = (monitor_size.y - 40.0).max(target_outer_h);
        let max_x = (monitor_size.x - target_outer_w).max(0.0);
        let max_y = (work_h - target_outer_h).max(0.0);
        let clamped_x = outer.min.x.clamp(0.0, max_x);
        let clamped_y = outer.min.y.clamp(0.0, max_y);
        if (clamped_x - outer.min.x).abs() >= 1.0 || (clamped_y - outer.min.y).abs() >= 1.0 {
            Some(egui::pos2(clamped_x.floor(), clamped_y.floor()))
        } else {
            None
        }
    });

    ViewportClampAction {
        inner_size,
        outer_position,
    }
}

fn compute_min_viewport_recovery(
    inner_rect: Option<egui::Rect>,
    maximized: bool,
    fullscreen: bool,
    minimized: bool,
) -> Option<Vec2> {
    if maximized || fullscreen || minimized {
        return None;
    }
    let r = inner_rect?;
    if r.width() <= 1.0 || r.height() <= 1.0 {
        return None;
    }
    if r.width() < 436.0 || r.height() < 336.0 {
        Some(Vec2::new(r.width().max(480.0), r.height().max(380.0)))
    } else {
        None
    }
}

fn silicone_nav_item(
    ui: &mut Ui,
    current: &mut NavTab,
    tab: NavTab,
    label: &str,
    tooltip: &str,
    icon: crate::silicone::SiliconeIcon,
    badge: Option<usize>,
    collapsed: bool,
    pal: &crate::silicone::SiliconePalette,
) {
    let selected = *current == tab;
    if collapsed {
        let full_tip = match badge.filter(|&c| c > 0) {
            Some(c) => format!("{tooltip} ({c})"),
            None => tooltip.to_string(),
        };
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - 34.0) * 0.5).max(0.0));
            if crate::silicone::silicone_icon_button(ui, pal, icon, 34.0, selected, None, &full_tip)
                .clicked()
            {
                *current = tab;
            }
        });
        return;
    }

    let avail_w = ui.available_width();
    let w = (avail_w - 4.0).max(110.0);
    let left_pad = ((avail_w - w) * 0.5).max(0.0);
    let (rect, resp) = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if left_pad > 0.0 {
                ui.add_space(left_pad);
            }
            ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click())
        })
        .inner;
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let cr = CornerRadius::same(16);
        if selected {
            crate::silicone::paint_silicone_piece(
                ui.painter(),
                rect,
                cr,
                pal.surface_elevated,
                pal,
                hovered,
                pressed,
                false,
            );
        } else if hovered {
            ui.painter().rect_filled(
                rect,
                cr,
                crate::silicone::mix(pal.bg_sidebar, pal.surface, 0.5),
            );
        }

        let y_shift = if pressed && selected {
            1.5
        } else if hovered && selected {
            -1.0
        } else {
            0.0
        };
        let cy = rect.center().y + y_shift - 1.0;
        let icon_color = if selected { pal.accent_ink } else { pal.text_secondary };
        let text_color = if selected { pal.text_primary } else { pal.text_secondary };
        crate::silicone::paint_icon(
            ui.painter(),
            Pos2::new(rect.min.x + 16.0, cy),
            14.0,
            icon,
            icon_color,
        );
        ui.painter().text(
            Pos2::new(rect.min.x + 34.0, cy),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.0),
            text_color,
        );

        if let Some(count) = badge.filter(|&c| c > 0) {
            let cnt_str = count.to_string();
            let font = egui::FontId::proportional(11.0);
            let galley = ui
                .painter()
                .layout_no_wrap(cnt_str.clone(), font.clone(), pal.text_muted);
            let pill_w = (galley.size().x + 10.0).max(20.0);
            let pill_rect = Rect::from_center_size(
                Pos2::new(rect.max.x - 8.0 - pill_w * 0.5, cy),
                Vec2::new(pill_w, 18.0),
            );
            ui.painter()
                .rect_filled(pill_rect, CornerRadius::same(9), pal.recessed);
            ui.painter().text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                cnt_str,
                font,
                if selected { pal.text_primary } else { pal.text_muted },
            );
        }
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.on_hover_text(tooltip).clicked() {
        *current = tab;
    }
}

fn nav_item(
    ui: &mut Ui,
    current: &mut NavTab,
    tab: NavTab,
    label: &str,
    badge: Option<usize>,
    theme: &ThemeConfig,
    compact: bool,
) {
    let is_glass = crate::glass::active_ui_style(ui.ctx()) == UiStyle::LiquidGlass;
    let selected = *current == tab;
    let id = ui.make_persistent_id(("nav_item", label));
    let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let fill = if is_glass {
        if selected {
            let c = to_c32(theme.bg_card);
            Color32::from_rgba_unmultiplied(
                c.r(),
                c.g(),
                c.b(),
                if theme.dark_mode { 225 } else { 242 },
            )
        } else if hovered {
            let h = to_c32(theme.bg_hover);
            Color32::from_rgba_unmultiplied(h.r(), h.g(), h.b(), 170)
        } else {
            Color32::TRANSPARENT
        }
    } else if selected {
        let a = to_c32(theme.accent);
        Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 42)
    } else if hovered {
        to_c32(theme.bg_hover)
    } else {
        Color32::TRANSPARENT
    };
    let text_color = if selected {
        if is_glass {
            to_c32(theme.text_primary)
        } else {
            to_c32(theme.accent)
        }
    } else {
        to_c32(theme.text_primary)
    };

    let mut frame = Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(if is_glass { 14 } else { 8 }))
        .inner_margin(Margin::symmetric(10, if compact { 5 } else { 7 }));
    if is_glass && selected {
        frame = frame.shadow(egui::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(if theme.dark_mode { 62 } else { 18 }),
        });
    }

    let inner = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if is_glass && selected {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(6.0, 6.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.0, to_c32(theme.accent));
                }
                ui.add(
                    egui::Label::new(RichText::new(label).color(text_color).strong())
                        .selectable(false),
                );
                if let Some(count) = badge.filter(|&c| c > 0) {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let badge_fill = if is_glass {
                            let c = to_c32(theme.bg_card);
                            Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 190)
                        } else {
                            to_c32(theme.bg_card)
                        };
                        Frame::new()
                            .fill(badge_fill)
                            .corner_radius(CornerRadius::same(if is_glass { 12 } else { 10 }))
                            .inner_margin(Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(count.to_string())
                                            .small()
                                            .color(to_c32(theme.text_muted)),
                                    )
                                    .selectable(false),
                                );
                            });
                    });
                }
            });
        });

    let resp = ui
        .interact(inner.response.rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    if resp.clicked() {
        *current = tab;
    }
}

fn pill_with_size(
    ui: &mut Ui,
    text: &str,
    color: Color32,
    pad: Vec2,
    min_height: f32,
    corner_radius: u8,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    let is_modern = ui_style.is_modern();
    let dark_mode = ui.visuals().dark_mode;
    let base_bg = ui.visuals().panel_fill;
    let bg_alpha = if dark_mode {
        if is_modern { 46 } else { 32 }
    } else if is_modern {
        76
    } else {
        52
    };
    let text_color = if dark_mode {
        color
    } else {
        let pill_bg = crate::silicone::mix(
            base_bg,
            Color32::from_rgb(color.r(), color.g(), color.b()),
            bg_alpha as f32 / 255.0,
        );
        crate::silicone::ensure_readable_on(color, pill_bg, 4.8)
    };
    let galley = egui::WidgetText::from(RichText::new(text).small().strong().color(text_color))
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small);
    let desired = Vec2::new(galley.size().x + pad.x * 2.0, (galley.size().y + pad.y * 2.0).max(min_height));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let cr = if is_modern { corner_radius.max(12) } else { corner_radius };
        let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), bg_alpha);
        let stroke = if is_modern {
            Stroke::NONE
        } else {
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 90))
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(cr),
            bg,
            stroke,
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    response
}

fn pill(ui: &mut Ui, text: &str, color: Color32, _theme: &ThemeConfig) -> egui::Response {
    pill_with_size(ui, text, color, egui::vec2(6.0, 2.0), 0.0, 6)
}

fn ui_button_height(ui: &Ui) -> f32 {
    let btn_text_h = egui::WidgetText::from("Ag")
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .y;
    (btn_text_h + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y)
}

fn draw_speed_monitor_pill(
    ui: &mut Ui,
    total_download_bps: u64,
    total_upload_bps: u64,
    theme: &ThemeConfig,
) -> egui::Response {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    let button_h = ui_button_height(ui);
    let radius = if ui_style == UiStyle::LiquidGlass {
        16
    } else {
        theme.corner_radius.round().clamp(0.0, 24.0) as u8
    };
    let dl_color = to_c32(theme.success);
    let ul_color = to_c32(theme.accent);
    let dl_galley = egui::WidgetText::from(
        RichText::new(format!("DL {}", format_speed(total_download_bps)))
            .strong()
            .color(dl_color),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let ul_galley = egui::WidgetText::from(
        RichText::new(format!("UL {}", format_speed(total_upload_bps))).color(ul_color),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let dl_ref_w = egui::WidgetText::from(RichText::new("DL 999.9 MB/s").strong())
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x;
    let ul_ref_w = egui::WidgetText::from(RichText::new("UL 999.9 MB/s"))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x;
    let dl_w = dl_galley.size().x.max(dl_ref_w);
    let ul_w = ul_galley.size().x.max(ul_ref_w);
    let pad_x = ui.spacing().button_padding.x;
    let gap = ui.spacing().item_spacing.x;
    let total_w = pad_x * 2.0 + dl_w + gap + ul_w;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(total_w, button_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let (fill, stroke) = if ui_style == UiStyle::LiquidGlass {
            let c = to_c32(theme.bg_card);
            let alpha = if theme.dark_mode { 182 } else { 218 };
            (
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha),
                Stroke::NONE,
            )
        } else {
            (to_c32(theme.bg_card), Stroke::new(1.0, to_c32(theme.border)))
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(radius),
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let dl_pos = egui::pos2(
            rect.left() + pad_x,
            rect.center().y - dl_galley.size().y * 0.5,
        );
        let ul_pos = egui::pos2(
            dl_pos.x + dl_w + gap,
            rect.center().y - ul_galley.size().y * 0.5,
        );
        ui.painter().galley(dl_pos, dl_galley, dl_color);
        ui.painter().galley(ul_pos, ul_galley, ul_color);
    }
    response
}

fn render_media_tools_bar(
    ui: &mut Ui,
    yt_ok: bool,
    ff_ok: bool,
    theme: &ThemeConfig,
    on_yt_dlp: impl FnOnce(),
    on_ffmpeg: impl FnOnce(),
) -> [egui::Rect; 4] {
    let mut rects = [egui::Rect::NOTHING; 4];
    let button_h = ui_button_height(ui);
    let radius = theme.corner_radius.round().clamp(0.0, 24.0) as u8;
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    let is_silicone = ui_style.is_silicone();
    ui.horizontal_wrapped(|ui| {
        if is_silicone {
            ui.spacing_mut().interact_size.y = 32.0;
            ui.spacing_mut().item_spacing.x = 10.0;
        } else {
            ui.spacing_mut().interact_size.y = button_h;
        }
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            rects[0] = crate::silicone::silicone_alert_pill(
                ui,
                &pal,
                if yt_ok {
                    crate::silicone::SiliconeAlertKind::Success
                } else {
                    crate::silicone::SiliconeAlertKind::Warning
                },
                if yt_ok { "yt-dlp: Instalado" } else { "yt-dlp: Não encontrado" },
            )
            .rect;
        } else {
            rects[0] = pill_with_size(
                ui,
                if yt_ok { "yt-dlp: Instalado" } else { "yt-dlp: Não encontrado" },
                if yt_ok { to_c32(theme.success) } else { to_c32(theme.warning) },
                egui::vec2(10.0, 2.0),
                button_h,
                radius,
            )
            .rect;
        }
        let yt_btn = styled_button(ui, if yt_ok { "Atualizar yt-dlp" } else { "Instalar yt-dlp (1-clique)" }, theme);
        rects[1] = yt_btn.rect;
        if yt_btn.clicked() {
            on_yt_dlp();
        }
        ui.add_space(8.0);
        if is_silicone {
            let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
            rects[2] = crate::silicone::silicone_alert_pill(
                ui,
                &pal,
                if ff_ok {
                    crate::silicone::SiliconeAlertKind::Success
                } else {
                    crate::silicone::SiliconeAlertKind::Warning
                },
                if ff_ok { "FFmpeg: Instalado" } else { "FFmpeg: Não encontrado" },
            )
            .rect;
        } else {
            rects[2] = pill_with_size(
                ui,
                if ff_ok { "FFmpeg: Instalado" } else { "FFmpeg: Não encontrado" },
                if ff_ok { to_c32(theme.success) } else { to_c32(theme.warning) },
                egui::vec2(10.0, 2.0),
                button_h,
                radius,
            )
            .rect;
        }
        let ff_btn = styled_button(ui, if ff_ok { "Reinstalar FFmpeg" } else { "Instalar FFmpeg (1-clique)" }, theme);
        rects[3] = ff_btn.rect;
        if ff_btn.clicked() {
            on_ffmpeg();
        }
    });
    rects
}

fn render_segments_strip(ui: &mut Ui, item: &DownloadItem, theme: &ThemeConfig) {
    let Some(total) = item.total_bytes.filter(|&t| t > 0) else {
        return;
    };
    let desired = Vec2::new(ui.available_width(), 6.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, to_c32(theme.bg_primary));
    let accent = to_c32(theme.accent);
    let success = to_c32(theme.success);
    for seg in &item.segments {
        if seg.downloaded == 0 && !seg.done {
            continue;
        }
        let x0 = rect.left() + (seg.start as f32 / total as f32) * rect.width();
        let seg_len = seg.total_len().max(1) as f32;
        let done_w = (seg.downloaded as f32 / total as f32) * rect.width();
        let full_w = (seg_len / total as f32) * rect.width();
        let color = if seg.done { success } else { accent };
        let max_w = (rect.right() - x0).max(0.0);
        let w = done_w.min(full_w).max(1.5).min(max_w);
        if w <= 0.0 {
            continue;
        }
        let fill_rect = egui::Rect::from_min_size(
            egui::pos2(x0, rect.top()),
            Vec2::new(w, rect.height()),
        );
        painter.rect_filled(fill_rect, 2.0, color);
    }
}

fn render_speed_sparkline(ui: &mut Ui, snap: &ManagerSnapshot, theme: &ThemeConfig) {
    let max_bps = snap
        .speed_history
        .iter()
        .map(|s| s.download_bps.max(s.upload_bps))
        .max()
        .unwrap_or(0)
        .max(1024 * 100);

    let ui_style = crate::glass::active_ui_style(ui.ctx());
    let is_glass = ui_style == UiStyle::LiquidGlass;
    crate::glass::card_frame(theme, ui_style, Margin::symmetric(12, 8))
        .show(ui, |ui| {
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(if is_glass {
                                "Tráfego"
                            } else {
                                "Tráfego em Tempo Real (60s)"
                            })
                            .small()
                            .strong()
                            .color(to_c32(theme.text_muted)),
                        )
                        .truncate(),
                    );
                },
                |ui| {
                    let peak_label = if is_glass {
                        format_speed(max_bps)
                    } else {
                        format!("Pico escala: {}", format_speed(max_bps))
                    };
                    ui.label(
                        RichText::new(peak_label)
                            .small()
                            .color(to_c32(theme.text_muted)),
                    );
                },
            );
            ui.add_space(4.0);
            let desired = Vec2::new(ui.available_width(), 46.0);
            let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
            let painter = ui.painter_at(rect);
            if ui_style == UiStyle::LiquidGlass {
                painter.rect_filled(
                    rect,
                    12.0,
                    Color32::from_black_alpha(if theme.dark_mode { 68 } else { 14 }),
                );
            } else {
                painter.rect_filled(rect, 6.0, to_c32(theme.bg_primary));
            }

            let n = snap.speed_history.len();
            if n >= 2 {
                let mut pts = Vec::with_capacity(n);
                for (i, sample) in snap.speed_history.iter().enumerate() {
                    let x = rect.left() + (i as f32 / (n - 1) as f32) * rect.width();
                    let norm = (sample.download_bps as f32 / max_bps as f32).clamp(0.0, 1.0);
                    let y = rect.bottom() - 3.0 - norm * (rect.height() - 6.0);
                    pts.push(egui::pos2(x, y));
                }
                painter.add(egui::Shape::line(pts, Stroke::new(2.0, to_c32(theme.success))));
            }
        });
}

fn render_empty_state(ui: &mut Ui, title: &str, subtitle: &str, theme: &ThemeConfig) {
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    crate::glass::card_frame(theme, ui_style, Margin::same(28))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(title).strong().size(16.0));
                if ui_style != UiStyle::LiquidGlass {
                    ui.add_space(6.0);
                    ui.label(RichText::new(subtitle).color(to_c32(theme.text_muted)));
                }
            });
        });
}

fn color_row(ui: &mut Ui, label: &str, rgba: &mut [u8; 4]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let mut c = to_c32(*rgba);
        if ui.color_edit_button_srgba(&mut c).changed() {
            *rgba = from_c32(c);
            changed = true;
        }
        ui.label(label);
    });
    changed
}

fn read_clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn site_badge_style(site: &str, theme: &ThemeConfig) -> (&'static str, Color32) {
    match site {
        "FileDitch" => ("FD", Color32::from_rgb(245, 158, 11)),
        "FileKeeper" => ("FK", Color32::from_rgb(56, 189, 248)),
        "Pixeldrain" => ("PD", Color32::from_rgb(16, 185, 129)),
        "Gofile" => ("GF", Color32::from_rgb(139, 92, 246)),
        "VikingFile" => ("VF", Color32::from_rgb(244, 63, 94)),
        "Buzzheavier" => ("BH", Color32::from_rgb(251, 146, 60)),
        "MediaFire" => ("MF", Color32::from_rgb(59, 130, 246)),
        "1fichier" => ("1F", Color32::from_rgb(234, 88, 12)),
        "MEGA" => ("MG", Color32::from_rgb(220, 38, 38)),
        "Akirabox" => ("AK", Color32::from_rgb(168, 85, 247)),
        "Datanodes" => ("DN", Color32::from_rgb(20, 184, 166)),
        "GitHub" => ("GH", Color32::from_rgb(148, 163, 184)),
        "Google Drive" => ("GD", Color32::from_rgb(34, 197, 94)),
        "Dropbox" => ("DB", Color32::from_rgb(37, 99, 235)),
        "OneDrive" => ("OD", Color32::from_rgb(14, 165, 233)),
        "HuggingFace" => ("HF", Color32::from_rgb(250, 204, 21)),
        "Archive.org" => ("AR", Color32::from_rgb(156, 163, 175)),
        "Magnet" => ("MAG", Color32::from_rgb(236, 72, 153)),
        _ => ("WEB", to_c32(theme.text_muted)),
    }
}

#[cfg(windows)]
fn bring_main_window_to_front() {
    unsafe extern "system" {
        fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> isize;
        fn ShowWindow(hWnd: isize, nCmdShow: i32) -> i32;
        fn IsIconic(hWnd: isize) -> i32;
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hWnd: isize, lpdwProcessId: *mut u32) -> u32;
        fn GetCurrentThreadId() -> u32;
        fn AttachThreadInput(idAttach: u32, idAttachTo: u32, fAttach: i32) -> i32;
        fn SetForegroundWindow(hWnd: isize) -> i32;
        fn BringWindowToTop(hWnd: isize) -> i32;
    }
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;
    let title: Vec<u16> = "VortexDL — Next-Gen Rust Download Manager"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd != 0 {
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let fg_hwnd = GetForegroundWindow();
            let fg_tid = if fg_hwnd != 0 {
                GetWindowThreadProcessId(fg_hwnd, std::ptr::null_mut())
            } else {
                0
            };
            let cur_tid = GetCurrentThreadId();
            let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(fg_tid, cur_tid, 0);
            }
        }
    }
}

fn tray_badge_status_from_counts(
    active: usize,
    completed: usize,
    failed: usize,
) -> TrayBadgeStatus {
    if active > 0 {
        TrayBadgeStatus::Active
    } else if failed > 0 {
        TrayBadgeStatus::Error
    } else if completed > 0 {
        TrayBadgeStatus::Completed
    } else {
        TrayBadgeStatus::Idle
    }
}

fn tray_tooltip_from_counts(active: usize, completed: usize, failed: usize) -> String {
    let mut parts = Vec::new();
    if active > 0 {
        parts.push(format!("{active} ativo(s)"));
    }
    if failed > 0 {
        parts.push(format!("{failed} com erro"));
    }
    if completed > 0 {
        parts.push(format!("{completed} concluído(s)"));
    }
    if parts.is_empty() {
        "VortexDL — Download Manager".to_string()
    } else {
        format!("VortexDL — {}", parts.join(" · "))
    }
}

fn should_minimize_to_tray(mode: CloseToTrayMode, has_active_downloads: bool) -> bool {
    match mode {
        CloseToTrayMode::WhenDownloading => has_active_downloads,
        CloseToTrayMode::Always => true,
        CloseToTrayMode::Never => false,
    }
}

fn close_to_tray_label(mode: CloseToTrayMode) -> &'static str {
    match mode {
        CloseToTrayMode::WhenDownloading => "Minimizar para a bandeja se houver download ativo",
        CloseToTrayMode::Always => "Sempre minimizar para a bandeja",
        CloseToTrayMode::Never => "Sempre fechar o aplicativo",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme;

    #[test]
    fn ui_style_switch_and_theme_presets_stay_decoupled() {
        for preset in ThemeConfig::presets() {
            assert!(
                !preset.preset_id.starts_with("liquid_glass_"),
                "presets should be pure color themes: {}",
                preset.preset_id
            );
        }
        assert_eq!(crate::glass::ui_style_label(UiStyle::Classic), "Clássica");
        assert_eq!(crate::glass::ui_style_label(UiStyle::LiquidGlass), "Liquid Glass");
    }

    #[test]
    fn post_download_action_state_triggers_countdown_and_resets_cleanly() {
        let mut st = PostDownloadActionState::default();
        let t0 = Instant::now();

        st.set_action(OnAllCompleteAction::Shutdown, 0, 2);
        assert_eq!(st.poll(0, 2, t0), PostActionPoll::Idle);

        assert_eq!(st.poll(1, 2, t0 + Duration::from_secs(1)), PostActionPoll::Idle);
        assert_eq!(st.poll(0, 2, t0 + Duration::from_secs(2)), PostActionPoll::Idle);

        assert_eq!(
            st.poll(0, 3, t0 + Duration::from_secs(3)),
            PostActionPoll::StartedCountdown
        );

        assert_eq!(st.poll(1, 3, t0 + Duration::from_secs(5)), PostActionPoll::Idle);
        assert!(st.countdown_deadline.is_none());

        assert_eq!(
            st.poll(0, 4, t0 + Duration::from_secs(10)),
            PostActionPoll::StartedCountdown
        );
        match st.poll(0, 4, t0 + Duration::from_secs(20)) {
            PostActionPoll::CountingDown(secs) => assert!(secs <= 21 && secs >= 19),
            other => panic!("expected CountingDown, got {other:?}"),
        }
        assert_eq!(
            st.poll(0, 4, t0 + Duration::from_secs(41)),
            PostActionPoll::Execute(OnAllCompleteAction::Shutdown)
        );
        assert_eq!(st.action, OnAllCompleteAction::None);
        assert!(st.countdown_deadline.is_none());
    }

    #[test]
    fn centered_wrap_row_uses_compact_row_height_and_leaves_space_for_downloads() {
        let theme = ThemeConfig::mint_clay();
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1100.0, 900.0),
            )),
            ..Default::default()
        };
        let mut row_bottom = 0.0f32;
        let mut next_top = 0.0f32;
        let mut out = ctx.run_ui(raw, |ui| {
            centered_wrap_row(ui, 10.0, 8.0, |ui| {
                let _ = styled_button(ui, "Todas", &theme);
                let _ = styled_button(ui, "Vídeos", &theme);
            });
            row_bottom = ui.cursor().min.y;
            next_top = ui.label("Lista de Downloads").rect.min.y;
        });
        out.textures_delta.clear();
        assert!(
            row_bottom < 60.0 && next_top < 80.0,
            "centered_wrap_row consumed too much vertical space: row_bottom={row_bottom}, next_top={next_top}"
        );
    }

    #[test]
    fn initial_viewport_clamp_fits_1366x768_and_never_touches_maximized() {
        let monitor = Vec2::new(1366.0, 768.0);
        let oversized_inner = egui::Rect::from_min_size(egui::pos2(100.0, 39.0), Vec2::new(1240.0, 760.0));
        let oversized_outer = egui::Rect::from_min_size(egui::pos2(92.0, 0.0), Vec2::new(1256.0, 799.0));

        let clamped = compute_initial_viewport_clamp(
            monitor,
            oversized_inner,
            Some(oversized_outer),
            false,
            false,
            false,
        );
        let new_size = clamped.inner_size.expect("oversized window should be clamped on 1366x768");
        assert!(new_size.x <= 1334.0, "width should fit monitor: {new_size:?}");
        assert!(new_size.y <= 681.0, "height should fit above Windows taskbar: {new_size:?}");

        // When maximized, clamp must be a strict no-op so it never snaps back out of maximize.
        let max_inner = egui::Rect::from_min_size(egui::pos2(0.0, 31.0), Vec2::new(1366.0, 697.0));
        let max_outer = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(1366.0, 728.0));
        let max_action = compute_initial_viewport_clamp(
            monitor,
            max_inner,
            Some(max_outer),
            true,
            false,
            false,
        );
        assert_eq!(max_action.inner_size, None);
        assert_eq!(max_action.outer_position, None);

        // Normal 1200x680 on 1920x1080 should remain untouched.
        let hd_monitor = Vec2::new(1920.0, 1080.0);
        let normal_inner = egui::Rect::from_min_size(egui::pos2(120.0, 80.0), Vec2::new(1200.0, 680.0));
        let normal_outer = egui::Rect::from_min_size(egui::pos2(112.0, 41.0), Vec2::new(1216.0, 719.0));
        let hd_action = compute_initial_viewport_clamp(
            hd_monitor,
            normal_inner,
            Some(normal_outer),
            false,
            false,
            false,
        );
        assert_eq!(hd_action.inner_size, None);
        assert_eq!(hd_action.outer_position, None);

        // Off-bottom window on 1366x768 must also be lifted above the taskbar.
        let shifted_inner = egui::Rect::from_min_size(egui::pos2(100.0, 99.0), Vec2::new(1240.0, 760.0));
        let shifted_outer = egui::Rect::from_min_size(egui::pos2(92.0, 60.0), Vec2::new(1256.0, 799.0));
        let lifted = compute_initial_viewport_clamp(
            monitor,
            shifted_inner,
            Some(shifted_outer),
            false,
            false,
            false,
        );
        let lifted_size = lifted.inner_size.expect("shifted window should be resized");
        let lifted_pos = lifted.outer_position.expect("off-bottom window should be repositioned");
        assert!(
            lifted_pos.y + lifted_size.y + 39.0 <= monitor.y - 40.0 + 1.0,
            "repositioned window should fit above taskbar: pos={lifted_pos:?} size={lifted_size:?}"
        );

        // 1366x768 at 125% Windows scaling (~1093x614 logical points) must also clamp cleanly.
        let scaled_monitor = Vec2::new(1093.0, 614.0);
        let scaled_action = compute_initial_viewport_clamp(
            scaled_monitor,
            oversized_inner,
            Some(oversized_outer),
            false,
            false,
            false,
        );
        let scaled_size = scaled_action.inner_size.expect("should clamp on scaled 1366x768");
        assert!(scaled_size.x <= scaled_monitor.x - 16.0);
        assert!(scaled_size.y <= scaled_monitor.y - 80.0);

        // Secondary monitor coordinates must not be yanked back to primary monitor.
        let secondary_outer = egui::Rect::from_min_size(egui::pos2(1960.0, 40.0), Vec2::new(1256.0, 799.0));
        let secondary_action = compute_initial_viewport_clamp(
            monitor,
            oversized_inner,
            Some(secondary_outer),
            false,
            false,
            false,
        );
        assert!(secondary_action.inner_size.is_some());
        assert_eq!(secondary_action.outer_position, None);

        assert_eq!(
            compute_min_viewport_recovery(
                Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(600.0, 48.0))),
                false,
                false,
                false
            ),
            Some(Vec2::new(600.0, 380.0))
        );
        assert_eq!(
            compute_min_viewport_recovery(
                Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(300.0, 600.0))),
                false,
                false,
                false
            ),
            Some(Vec2::new(480.0, 600.0))
        );
        assert_eq!(
            compute_min_viewport_recovery(
                Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
                false,
                false,
                false
            ),
            None
        );
        assert_eq!(
            compute_min_viewport_recovery(
                Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(600.0, 48.0))),
                false,
                false,
                true
            ),
            None
        );
    }

    #[test]
    fn close_to_tray_defaults_to_when_downloading() {
        let settings = vortex_core::model::AppSettings::default();
        assert_eq!(settings.close_to_tray, CloseToTrayMode::WhenDownloading);
        assert!(should_minimize_to_tray(settings.close_to_tray, true));
        assert!(!should_minimize_to_tray(settings.close_to_tray, false));
        assert!(should_minimize_to_tray(CloseToTrayMode::Always, false));
        assert!(!should_minimize_to_tray(CloseToTrayMode::Never, true));
    }

    #[test]
    fn tray_badge_status_selects_expected_priority() {
        assert_eq!(tray_badge_status_from_counts(0, 0, 0), TrayBadgeStatus::Idle);
        assert_eq!(
            tray_badge_status_from_counts(0, 2, 0),
            TrayBadgeStatus::Completed
        );
        assert_eq!(tray_badge_status_from_counts(0, 2, 1), TrayBadgeStatus::Error);
        assert_eq!(tray_badge_status_from_counts(1, 2, 1), TrayBadgeStatus::Active);
    }

    #[test]
    fn tray_icon_renders_distinct_badge_pixels() {
        let idle = crate::render_tray_icon_rgba(TrayBadgeStatus::Idle);
        let active = crate::render_tray_icon_rgba(TrayBadgeStatus::Active);
        let completed = crate::render_tray_icon_rgba(TrayBadgeStatus::Completed);
        let error = crate::render_tray_icon_rgba(TrayBadgeStatus::Error);
        let center_idx = ((24 * 32 + 24) * 4) as usize;
        assert_eq!(&active[center_idx..center_idx + 4], &[250, 204, 21, 255]);
        assert_eq!(&completed[center_idx..center_idx + 4], &[34, 197, 94, 255]);
        assert_eq!(&error[center_idx..center_idx + 4], &[239, 68, 68, 255]);
        assert_ne!(idle[center_idx..center_idx + 4], active[center_idx..center_idx + 4]);
    }

    #[test]
    fn media_tools_bar_aligns_pills_and_buttons() {
        let ctx = egui::Context::default();
        let theme = ThemeConfig::obsidian();
        apply_theme(&ctx, &theme);
        let mut captured = [egui::Rect::NOTHING; 4];
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 200.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            captured = render_media_tools_bar(ui, true, true, &theme, || {}, || {});
        });
        out.textures_delta.clear();
        let base_h = captured[1].height();
        let base_cy = captured[1].center().y;
        for rect in captured {
            assert!((rect.height() - base_h).abs() <= 0.5, "height mismatch: {captured:?}");
            assert!((rect.center().y - base_cy).abs() <= 0.5, "center.y mismatch: {captured:?}");
        }
    }

    #[test]
    fn speed_monitor_pill_matches_combo_and_button_height() {
        let ctx = egui::Context::default();
        let theme = ThemeConfig::catppuccin_mocha();
        apply_theme(&ctx, &theme);
        let mut pill_rect = egui::Rect::NOTHING;
        let mut combo_rect = egui::Rect::NOTHING;
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 200.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                combo_rect = egui::ComboBox::from_id_salt("test_combo")
                    .selected_text("Tema: Catppuccin Mocha")
                    .show_ui(ui, |_| {})
                    .response
                    .rect;
                pill_rect = draw_speed_monitor_pill(ui, 0, 0, &theme).rect;
            });
        });
        out.textures_delta.clear();
        assert!(
            (pill_rect.height() - combo_rect.height()).abs() <= 0.5,
            "height mismatch: pill={pill_rect:?} combo={combo_rect:?}"
        );
        assert!(
            (pill_rect.center().y - combo_rect.center().y).abs() <= 0.5,
            "center.y mismatch: pill={pill_rect:?} combo={combo_rect:?}"
        );
    }

    #[test]
    fn domain_grouping_orders_parts_first_and_bulk_toggle_ignores_non_parts() {
        use vortex_core::model::{FileCategory, GrabbedLink};

        let mk = |name: &str, url: &str, site: &str, part: Option<u32>, selected: bool| GrabbedLink {
            id: Uuid::new_v4(),
            url: url.into(),
            filename: name.into(),
            size_bytes: Some(1024),
            online: Some(true),
            probing: false,
            supports_ranges: true,
            category: FileCategory::Archive,
            package_key: part.map(|_| "Game.rar".into()),
            part_number: part,
            part_total: None,
            source_site: Some(site.into()),
            selected,
            headers: Default::default(),
            error: None,
        };

        let mut links = vec![
            mk("Fix_Repair.rar", "https://pixeldrain.com/u/fix", "Pixeldrain", None, false),
            mk("Game.part2.rar", "https://pixeldrain.com/u/p2", "Pixeldrain", Some(2), false),
            mk("Game.part1.rar", "https://gofile.io/d/p1", "Gofile", Some(1), false),
            mk("Game.part1.rar", "https://pixeldrain.com/u/p1", "Pixeldrain", Some(1), false),
            mk("Fix_Repair.rar", "https://gofile.io/d/fix", "Gofile", None, false),
        ];

        let groups_filtered = group_grabbed_links_by_domain(&links, true);
        assert_eq!(groups_filtered.len(), 2);
        assert_eq!(groups_filtered[0].domain, "Pixeldrain");
        assert_eq!(groups_filtered[0].links.len(), 2);
        assert_eq!(groups_filtered[0].links[0].part_number, Some(1));
        assert_eq!(groups_filtered[0].links[1].part_number, Some(2));
        assert_eq!(groups_filtered[1].domain, "Gofile");
        assert_eq!(groups_filtered[1].links.len(), 1);

        let groups = group_grabbed_links_by_domain(&links, false);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].domain, "Pixeldrain");
        assert_eq!(groups[0].links[0].part_number, Some(1));
        assert_eq!(groups[0].links[1].part_number, Some(2));
        assert_eq!(groups[0].links[2].part_number, None);
        assert_eq!(groups[1].domain, "Gofile");

        toggle_domain_part_links(&mut links, "Pixeldrain", true);
        assert!(!links[0].selected, "non-part Pixeldrain link must stay ignored");
        assert!(links[1].selected, "Pixeldrain part2 must be selected");
        assert!(!links[2].selected, "Gofile part1 must remain untouched");
        assert!(links[3].selected, "Pixeldrain part1 must be selected");
        assert!(!links[4].selected, "Gofile non-part must remain untouched");

        toggle_domain_part_links(&mut links, "Pixeldrain", false);
        assert!(!links[1].selected);
        assert!(!links[3].selected);
    }

    #[test]
    fn group_browser_resolvable_urls_filters_only_needing_resolution() {
        use vortex_core::model::{FileCategory, GrabbedLink};

        let mk = |url: &str, site: &str, online: Option<bool>, probing: bool, err: Option<&str>| GrabbedLink {
            id: Uuid::new_v4(),
            url: url.into(),
            filename: "game.part1.rar".into(),
            size_bytes: None,
            online,
            probing,
            supports_ranges: false,
            category: FileCategory::Archive,
            package_key: Some("game.rar".into()),
            part_number: Some(1),
            part_total: None,
            source_site: Some(site.into()),
            selected: false,
            headers: Default::default(),
            error: err.map(str::to_string),
        };

        let fd_pow = mk(
            "https://itsfileditchfiles.st/f/abc?fdg=1",
            "FileDitch",
            Some(false),
            false,
            Some("FileDitch exige verificação automática no navegador — clique em 'Resolver no Vortex' ou 'Resolver no Navegador'"),
        );
        let fd_waiting = mk(
            "https://itsfileditchfiles.st/f/def?fdg=1",
            "FileDitch",
            Some(false),
            true,
            Some("Aguardando captura no navegador — resolva a verificação na aba aberta"),
        );
        let fd_ok = mk(
            "https://cdn.lumiskipssugardaily.xyz/dl/ok",
            "FileDitch",
            Some(true),
            false,
            None,
        );
        let fd_dead = mk(
            "https://itsfileditchfiles.st/f/dead",
            "FileDitch",
            Some(false),
            false,
            Some("404 Not Found"),
        );

        let refs = [&fd_pow, &fd_waiting, &fd_ok, &fd_dead];
        let (urls, any_waiting) = group_browser_resolvable_urls(&refs);
        assert_eq!(
            urls,
            vec![
                "https://itsfileditchfiles.st/f/abc?fdg=1".to_string(),
                "https://itsfileditchfiles.st/f/def?fdg=1".to_string(),
            ]
        );
        assert!(any_waiting);

        let ok_only = [&fd_ok, &fd_dead];
        let (ok_urls, ok_waiting) = group_browser_resolvable_urls(&ok_only);
        assert!(ok_urls.is_empty());
        assert!(!ok_waiting);
    }

    #[test]
    fn sort_items_for_display_keeps_higher_priority_unfinished_items_on_top() {
        let now = chrono::Utc::now();
        let mk = |name: &str, status: DownloadStatus, priority: i32| DownloadItem {
            id: Uuid::new_v4(),
            package_id: None,
            part_index: None,
            part_total: None,
            kind: DownloadKind::Http,
            status,
            url: format!("https://example.com/{name}"),
            filename: name.into(),
            save_dir: PathBuf::from("."),
            file_path: PathBuf::from(name),
            category: FileCategory::Other,
            total_bytes: None,
            downloaded_bytes: 0,
            uploaded_bytes: 0,
            speed_bps: 0,
            upload_speed_bps: 0,
            eta_seconds: None,
            connections: 1,
            supports_ranges: true,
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
            created_at: now,
            completed_at: None,
            error: None,
            priority,
        };

        let a_done_high = mk("done.zip", DownloadStatus::Completed, 2);
        let b_low = mk("low.zip", DownloadStatus::Queued, -1);
        let c_normal = mk("normal.zip", DownloadStatus::Downloading, 0);
        let d_high = mk("high.zip", DownloadStatus::Queued, 2);

        let mut refs = vec![&a_done_high, &b_low, &c_normal, &d_high];
        sort_items_for_display(&mut refs);
        let names: Vec<&str> = refs.iter().map(|i| i.filename.as_str()).collect();
        assert_eq!(names, vec!["high.zip", "done.zip", "normal.zip", "low.zip"]);
    }

    #[test]
    fn toggle_visible_selection_only_affects_visible_ids() {
        let mut selected = HashSet::new();
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let hidden = Uuid::new_v4();
        selected.insert(hidden);

        toggle_visible_selection(&mut selected, &[id1, id2], true);
        assert!(selected.contains(&id1));
        assert!(selected.contains(&id2));
        assert!(selected.contains(&hidden));

        toggle_visible_selection(&mut selected, &[id1, id2], false);
        assert!(!selected.contains(&id1));
        assert!(!selected.contains(&id2));
        assert!(selected.contains(&hidden));
    }

    #[test]
    fn make_delete_download_entry_captures_active_state_and_path() {
        let now = chrono::Utc::now();
        let item = DownloadItem {
            id: Uuid::new_v4(),
            package_id: None,
            part_index: None,
            part_total: None,
            kind: DownloadKind::Http,
            status: DownloadStatus::Downloading,
            url: "https://example.com/file.zip".into(),
            filename: "file.zip".into(),
            save_dir: PathBuf::from("/tmp/dl"),
            file_path: PathBuf::from("/tmp/dl/file.zip"),
            category: FileCategory::Archive,
            total_bytes: None,
            downloaded_bytes: 0,
            uploaded_bytes: 0,
            speed_bps: 0,
            upload_speed_bps: 0,
            eta_seconds: None,
            connections: 1,
            supports_ranges: true,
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
            created_at: now,
            completed_at: None,
            error: None,
            priority: 0,
        };

        let entry = make_delete_download_entry(&item);
        assert_eq!(entry.id, item.id);
        assert_eq!(entry.filename, "file.zip");
        assert_eq!(entry.file_path, PathBuf::from("/tmp/dl/file.zip"));
        assert!(entry.is_active);
        assert!(!entry.is_torrent_dir);
    }
}

fn sort_items_for_display(items: &mut [&DownloadItem]) {
    items.sort_by_key(|d| {
        let effective = if d.status.is_finished() { 0 } else { d.priority };
        std::cmp::Reverse(effective)
    });
}

fn priority_arrow_button(
    ui: &mut Ui,
    up: bool,
    enabled: bool,
    tooltip: &str,
    theme: &ThemeConfig,
) -> bool {
    let size = Vec2::new(22.0, 21.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let bg = if !enabled {
            to_c32(theme.bg_secondary).gamma_multiply(0.55)
        } else if response.is_pointer_button_down_on() {
            to_c32(theme.accent).gamma_multiply(0.32)
        } else if response.hovered() {
            to_c32(theme.bg_secondary)
        } else {
            to_c32(theme.bg_primary)
        };
        let border = if enabled && response.hovered() {
            to_c32(theme.accent)
        } else {
            to_c32(theme.border)
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(4),
            bg,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );

        let fg = if !enabled {
            to_c32(theme.text_muted).gamma_multiply(0.45)
        } else if response.hovered() {
            to_c32(theme.accent)
        } else {
            to_c32(theme.text_primary)
        };
        let c = rect.center();
        let dx = 4.0;
        let dy = 3.0;
        let pts = if up {
            vec![
                egui::pos2(c.x, c.y - dy),
                egui::pos2(c.x + dx, c.y + dy),
                egui::pos2(c.x - dx, c.y + dy),
            ]
        } else {
            vec![
                egui::pos2(c.x - dx, c.y - dy),
                egui::pos2(c.x + dx, c.y - dy),
                egui::pos2(c.x, c.y + dy),
            ]
        };
        painter.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));
    }
    let clicked = enabled && response.clicked();
    response.on_hover_text(tooltip);
    clicked
}

struct DomainGrabbedGroup<'a> {
    domain: String,
    links: Vec<&'a vortex_core::model::GrabbedLink>,
}

fn group_browser_resolvable_urls(
    links: &[&vortex_core::model::GrabbedLink],
) -> (Vec<String>, bool) {
    let mut urls = Vec::new();
    let mut any_waiting = false;
    for link in links {
        if vortex_core::manager::is_browser_resolvable_link(link) {
            urls.push(link.url.clone());
            if link.probing {
                any_waiting = true;
            }
        }
    }
    (urls, any_waiting)
}

fn grabbed_link_domain(link: &vortex_core::model::GrabbedLink) -> String {
    link.source_site
        .as_deref()
        .map(str::to_string)
        .or_else(|| vortex_core::package_grabber::classify_source_site(&link.url))
        .unwrap_or_else(|| "Outros".to_string())
}

fn group_grabbed_links_by_domain<'a>(
    links: &'a [vortex_core::model::GrabbedLink],
    ignore_non_part: bool,
) -> Vec<DomainGrabbedGroup<'a>> {
    let mut groups: Vec<DomainGrabbedGroup<'a>> = Vec::new();
    for link in links {
        if !vortex_core::manager::should_keep_grabbed_link(link, ignore_non_part) {
            continue;
        }
        let domain = grabbed_link_domain(link);
        if let Some(existing) = groups.iter_mut().find(|g| g.domain == domain) {
            existing.links.push(link);
        } else {
            groups.push(DomainGrabbedGroup {
                domain,
                links: vec![link],
            });
        }
    }
    for group in &mut groups {
        group.links.sort_by_key(|l| match l.part_number {
            Some(pn) => (0u8, pn),
            None => (1u8, u32::MAX),
        });
    }
    groups
}

fn toggle_domain_part_links(
    links: &mut [vortex_core::model::GrabbedLink],
    domain: &str,
    selected: bool,
) {
    for link in links.iter_mut() {
        if link.part_number.is_some() && grabbed_link_domain(link) == domain {
            link.selected = selected;
        }
    }
}

fn extractor_display_name(id: &str, list: &[ExtractorProfile]) -> String {
    if id == "auto" {
        return "Auto (Melhor)".to_string();
    }
    list.iter()
        .find(|e| e.id == id)
        .map(|e| e.name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn extractor_combo_label(
    override_id: Option<&str>,
    default_id: &str,
    list: &[ExtractorProfile],
) -> String {
    let eff = override_id.unwrap_or(default_id);
    if eff == "auto" {
        return "Extrair: Auto".to_string();
    }
    let short = list
        .iter()
        .find(|p| p.id == eff)
        .map(|p| {
            if p.id == "windows_native" {
                "Win. Nativo"
            } else {
                p.name.as_str()
            }
        })
        .unwrap_or(eff);
    format!("Extrair: {short}")
}

fn make_delete_download_entry(item: &DownloadItem) -> DeleteDownloadEntry {
    let torrent_file_count = item
        .torrent_info
        .as_ref()
        .map_or(0, |ti| ti.files.len());
    DeleteDownloadEntry {
        id: item.id,
        filename: item.filename.clone(),
        file_path: item.file_path.clone(),
        save_dir: item.save_dir.clone(),
        is_torrent_dir: item.kind == DownloadKind::Torrent && item.file_path == item.save_dir,
        torrent_file_count,
        is_active: item.status.is_active(),
    }
}

fn toggle_visible_selection<T: Eq + std::hash::Hash + Copy>(
    selected: &mut HashSet<T>,
    visible_ids: &[T],
    select: bool,
) {
    if select {
        for id in visible_ids {
            selected.insert(*id);
        }
    } else {
        for id in visible_ids {
            selected.remove(id);
        }
    }
}

