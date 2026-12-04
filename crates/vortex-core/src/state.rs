use crate::model::{AppSettings, DownloadItem, DownloadKind, DownloadPackage, DownloadStatus};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static STATE_SAVE_LOCK: Mutex<()> = Mutex::new(());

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

pub fn app_data_dir() -> PathBuf {
    if let Some(root) = portable_root_dir() {
        return root.join("data");
    }
    let base = dirs::data_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VortexDL")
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

pub fn load_settings() -> AppSettings {
    let path = settings_path();
    if let Some(raw) = read_to_string_with_retry(&path) {
        if let Ok(parsed) = serde_json::from_str::<AppSettings>(&raw) {
            return parsed;
        }
    }
    AppSettings::default()
}

pub fn save_settings(settings: &AppSettings) -> Result<()> {
    let dir = app_data_dir();
    std::fs::create_dir_all(&dir)?;
    let path = settings_path();
    let tmp = dir.join(format!("settings.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(settings)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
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

pub fn load_state() -> PersistedState {
    let path = state_path();
    if let Some(raw) = read_to_string_with_retry(&path) {
        if let Ok(mut parsed) = serde_json::from_str::<PersistedState>(&raw) {
            recover_interrupted_downloads(&mut parsed);
            return parsed;
        }
    }
    PersistedState::default()
}

pub fn save_state(state: &PersistedState) -> Result<()> {
    let _guard = STATE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = app_data_dir();
    std::fs::create_dir_all(&dir)?;
    let path = state_path();
    let tmp = dir.join(format!("state.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(state)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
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
}
