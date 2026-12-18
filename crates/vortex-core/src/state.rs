use crate::model::{AppSettings, DownloadItem, DownloadKind, DownloadPackage, DownloadStatus};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static STATE_SAVE_LOCK: Mutex<()> = Mutex::new(());
static SETTINGS_SAVE_LOCK: Mutex<()> = Mutex::new(());
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_SETTINGS_IO_DIAG: Mutex<Option<SettingsIoDiag>> = Mutex::new(None);
static APP_DATA_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_app_data_dir_override(dir: PathBuf) {
    let _ = APP_DATA_DIR_OVERRIDE.set(dir);
}

#[derive(Debug, Clone, Default)]
pub struct SettingsIoDiag {
    pub last_load_outcome: String,
    pub last_save_outcome: String,
    pub portable_detected: bool,
    pub portable_writable: Option<bool>,
    pub resolved_dir_kind: String,
}

pub fn last_settings_io_diag() -> SettingsIoDiag {
    LAST_SETTINGS_IO_DIAG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

fn update_settings_diag(f: impl FnOnce(&mut SettingsIoDiag)) {
    let mut g = LAST_SETTINGS_IO_DIAG
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let d = g.get_or_insert_with(SettingsIoDiag::default);
    f(d);
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedState {
    pub downloads: Vec<DownloadItem>,
    pub packages: Vec<DownloadPackage>,
}

pub fn portable_root_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let dir = exe_path.parent()?;
    if dir.join("portable.flag").is_file() || dir.join("data").join("settings.json").is_file() {
        Some(dir.to_path_buf())
    } else {
        None
    }
}

pub fn portable_root_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    portable_root_from_exe(&exe)
}

pub fn is_portable_mode() -> bool {
    portable_root_dir().is_some()
}

pub fn is_dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(".vortex_write_probe.{}.{}", std::process::id(), seq));
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

pub fn resolve_app_data_dir(portable_root: Option<&Path>, fallback_base: &Path) -> PathBuf {
    if let Some(root) = portable_root {
        let candidate = root.join("data");
        if is_dir_writable(&candidate) {
            update_settings_diag(|d| {
                d.portable_detected = true;
                d.portable_writable = Some(true);
                d.resolved_dir_kind = "portable_data".to_string();
            });
            return candidate;
        }
        update_settings_diag(|d| {
            d.portable_detected = true;
            d.portable_writable = Some(false);
            d.resolved_dir_kind = "portable_fallback_appdata".to_string();
        });
        tracing::warn!(
            "Diretório portátil {:?} sem permissão de escrita; usando AppData para configurações.",
            candidate
        );
    } else {
        update_settings_diag(|d| {
            d.portable_detected = false;
            d.portable_writable = None;
            d.resolved_dir_kind = "appdata".to_string();
        });
    }
    fallback_base.join("VortexDL")
}

pub fn app_data_dir() -> PathBuf {
    if let Some(dir) = APP_DATA_DIR_OVERRIDE.get() {
        return dir.clone();
    }
    let fallback_base = dirs::data_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    resolve_app_data_dir(portable_root_dir().as_deref(), &fallback_base)
}

pub fn bin_dir() -> PathBuf {
    if let Some(root) = portable_root_dir() {
        return root.join("data").join("bin");
    }
    let base = dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VortexDL").join("bin")
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn state_path() -> PathBuf {
    app_data_dir().join("state.json")
}

#[cfg_attr(not(test), allow(dead_code))]
fn read_to_string_with_retry(path: &Path) -> Option<String> {
    for attempt in 0..8 {
        match std::fs::read_to_string(path) {
            Ok(raw) => return Some(raw),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) if attempt < 7 => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(_) => return None,
        }
    }
    None
}

fn load_json_with_retry<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    for attempt in 0..8 {
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                if let Ok(parsed) = serde_json::from_str::<T>(&raw) {
                    return Some(parsed);
                }
                if attempt < 7 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) if attempt < 7 => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(_) => return None,
        }
    }
    None
}

fn write_file_atomic_with_retry(path: &Path, contents: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let tmp = path.with_file_name(format!("{stem}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }

    for attempt in 0..8 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 7 => {
                std::thread::sleep(std::time::Duration::from_millis(35));
            }
            Err(rename_err) => {
                let _ = std::fs::remove_file(&tmp);
                for direct_attempt in 0..4 {
                    match std::fs::write(path, contents) {
                        Ok(()) => return Ok(()),
                        Err(_) if direct_attempt < 3 => {
                            std::thread::sleep(std::time::Duration::from_millis(35));
                        }
                        Err(_) => return Err(rename_err.into()),
                    }
                }
                return Err(rename_err.into());
            }
        }
    }
    Ok(())
}

pub fn load_settings() -> AppSettings {
    let path = settings_path();
    let mut loaded: Option<AppSettings> = None;
    let mut outcome = String::new();
    for attempt in 0..8 {
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<AppSettings>(&raw) {
                Ok(parsed) => {
                    outcome = format!("ok(bytes={},attempt={})", raw.len(), attempt + 1);
                    loaded = Some(parsed);
                    break;
                }
                Err(_) if attempt < 7 => {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Err(_) => {
                    outcome = format!("parse_err(bytes={},attempt={})", raw.len(), attempt + 1);
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                outcome = "not_found_using_default".to_string();
                break;
            }
            Err(_) if attempt < 7 => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(e) => {
                outcome = format!("io_err({:?},code={:?})", e.kind(), e.raw_os_error());
            }
        }
    }
    update_settings_diag(|d| d.last_load_outcome = outcome);
    loaded.unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) -> Result<()> {
    let _guard = SETTINGS_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = settings_path();
    let json = serde_json::to_string_pretty(settings)?;
    let res = write_file_atomic_with_retry(&path, &json);
    update_settings_diag(|d| {
        d.last_save_outcome = match &res {
            Ok(()) => format!("ok(bytes={})", json.len()),
            Err(e) => format!("err({e})"),
        };
    });
    res
}

pub fn recover_interrupted_downloads(parsed: &mut PersistedState) {
    for item in &mut parsed.downloads {
        match item.status {
            DownloadStatus::Probing | DownloadStatus::Downloading | DownloadStatus::Merging => {
                if item.kind != DownloadKind::Torrent {
                    item.status = DownloadStatus::Queued;
                } else {
                    item.status = DownloadStatus::Paused;
                }
                item.speed_bps = 0;
                item.upload_speed_bps = 0;
                item.eta_seconds = None;
            }
            DownloadStatus::Extracting => {
                item.status = DownloadStatus::Completed;
                item.speed_bps = 0;
                item.upload_speed_bps = 0;
                item.eta_seconds = None;
                if item.extraction_status.is_none() {
                    item.extraction_status =
                        Some("Extração interrompida ao fechar — clique em Extrair".to_string());
                }
            }
            DownloadStatus::Seeding => {
                item.status = DownloadStatus::Paused;
                item.speed_bps = 0;
                item.upload_speed_bps = 0;
                item.eta_seconds = None;
            }
            _ => {}
        }
    }
}

pub fn redact_completed_secrets(state: &mut PersistedState) {
    for item in &mut state.downloads {
        if item.status == DownloadStatus::Completed {
            item.headers.retain(|k, _| {
                !matches!(
                    k.to_ascii_lowercase().as_str(),
                    "cookie" | "authorization" | "proxy-authorization"
                )
            });
            let needs_password = item
                .extraction_status
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("senha"));
            if !needs_password {
                item.extract_password = None;
            }
        }
    }
}

pub fn load_state_from_path(path: &Path) -> PersistedState {
    if let Some(mut parsed) = load_json_with_retry::<PersistedState>(path) {
        recover_interrupted_downloads(&mut parsed);
        return parsed;
    }
    PersistedState::default()
}

pub fn save_state_to_path(path: &Path, state: &PersistedState) -> Result<()> {
    let _guard = STATE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut clean = state.clone();
    redact_completed_secrets(&mut clean);
    let json = serde_json::to_string_pretty(&clean)?;
    write_file_atomic_with_retry(path, &json)
}

pub fn load_state() -> PersistedState {
    let path = state_path();
    load_state_from_path(&path)
}

pub fn save_state(state: &PersistedState) -> Result<()> {
    let path = state_path();
    save_state_to_path(&path, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_root_detects_flag_or_existing_data_settings() {
        let base = std::env::temp_dir().join(format!("vortex_portable_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let fake_exe = base.join("vortex-gui.exe");

        assert!(portable_root_from_exe(&fake_exe).is_none());

        std::fs::write(base.join("portable.flag"), b"").unwrap();
        assert_eq!(portable_root_from_exe(&fake_exe), Some(base.clone()));

        std::fs::remove_file(base.join("portable.flag")).unwrap();
        assert!(portable_root_from_exe(&fake_exe).is_none());

        std::fs::create_dir_all(base.join("data")).unwrap();
        std::fs::write(base.join("data").join("settings.json"), b"{}").unwrap();
        assert_eq!(portable_root_from_exe(&fake_exe), Some(base.clone()));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_interrupted_downloads_requeues_active_http_and_keeps_manual_pause() {
        let mk_item = |kind: DownloadKind, status: DownloadStatus| DownloadItem {
            id: uuid::Uuid::new_v4(),
            package_id: None,
            part_index: None,
            part_total: None,
            kind,
            status,
            url: "https://example.com/file.rar".into(),
            filename: "file.rar".into(),
            save_dir: PathBuf::from("."),
            file_path: PathBuf::from("file.rar"),
            category: crate::model::FileCategory::Archive,
            total_bytes: Some(1000),
            downloaded_bytes: 500,
            uploaded_bytes: 0,
            speed_bps: 1234,
            upload_speed_bps: 99,
            eta_seconds: Some(5),
            connections: 4,
            supports_ranges: true,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: Default::default(),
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
        };

        let mut state = PersistedState {
            downloads: vec![
                mk_item(DownloadKind::Http, DownloadStatus::Downloading),
                mk_item(DownloadKind::Http, DownloadStatus::Paused),
                mk_item(DownloadKind::Http, DownloadStatus::Extracting),
                mk_item(DownloadKind::Torrent, DownloadStatus::Downloading),
            ],
            packages: Vec::new(),
        };

        recover_interrupted_downloads(&mut state);

        assert_eq!(state.downloads[0].status, DownloadStatus::Queued);
        assert_eq!(state.downloads[0].speed_bps, 0);
        assert_eq!(state.downloads[0].eta_seconds, None);
        assert_eq!(state.downloads[1].status, DownloadStatus::Paused);
        assert_eq!(state.downloads[2].status, DownloadStatus::Completed);
        assert!(state.downloads[2].extraction_status.is_some());
        assert_eq!(state.downloads[3].status, DownloadStatus::Paused);
    }

    #[test]
    fn read_to_string_with_retry_reads_existing_and_handles_missing() {
        let dir = std::env::temp_dir().join(format!("vortex_state_retry_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("state.json");
        std::fs::write(&existing, "{\"downloads\":[]}").unwrap();
        let missing = dir.join("missing.json");

        assert_eq!(
            read_to_string_with_retry(&existing).as_deref(),
            Some("{\"downloads\":[]}")
        );
        assert_eq!(read_to_string_with_retry(&missing), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_file_atomic_with_retry_and_load_json_with_retry_roundtrip() {
        let dir = std::env::temp_dir().join(format!("vortex_atomic_rw_{}", uuid::Uuid::new_v4()));
        let file = dir.join("settings.json");

        let mut settings = AppSettings::default();
        settings.ui_style = crate::model::UiStyle::LiquidGlass;
        settings.theme = crate::model::ThemeConfig::liquid_glass_dark();

        let json = serde_json::to_string_pretty(&settings).unwrap();
        write_file_atomic_with_retry(&file, &json).unwrap();

        let loaded: AppSettings = load_json_with_retry(&file).expect("should deserialize saved settings");
        assert_eq!(loaded.ui_style, crate::model::UiStyle::LiquidGlass);
        assert_eq!(loaded.theme.preset_id, "liquid_glass_dark");

        // Overwrite existing file cleanly without leaving tmp leftovers
        settings.theme = crate::model::ThemeConfig::catppuccin_mocha();
        let json2 = serde_json::to_string_pretty(&settings).unwrap();
        write_file_atomic_with_retry(&file, &json2).unwrap();
        let loaded2: AppSettings = load_json_with_retry(&file).unwrap();
        assert_eq!(loaded2.theme.preset_id, "catppuccin_mocha");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_app_data_dir_uses_writable_portable_or_falls_back() {
        let base = std::env::temp_dir().join(format!("vortex_data_resolve_{}", uuid::Uuid::new_v4()));
        let portable = base.join("portable");
        let fallback = base.join("appdata");
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();

        // Writable portable dir -> uses portable/data
        assert_eq!(
            resolve_app_data_dir(Some(&portable), &fallback),
            portable.join("data")
        );

        // No portable root -> uses fallback/VortexDL
        assert_eq!(resolve_app_data_dir(None, &fallback), fallback.join("VortexDL"));

        // Non-dir (file blocking data creation) -> falls back to fallback/VortexDL
        let blocked = base.join("blocked");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("data"), b"not a dir").unwrap();
        assert_eq!(
            resolve_app_data_dir(Some(&blocked), &fallback),
            fallback.join("VortexDL")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn settings_io_diag_records_save_outcome() {
        let _ = save_settings(&load_settings());
        let diag = last_settings_io_diag();
        assert!(!diag.resolved_dir_kind.is_empty());
        assert!(!diag.last_load_outcome.is_empty());
        assert!(!diag.last_save_outcome.is_empty());
    }
}
