use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jint, jstring, JNI_FALSE, JNI_TRUE};
use jni::EnvUnowned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;
use uuid::Uuid;
use vortex_core::manager::DownloadManager;
use vortex_core::model::{DownloadKind, DownloadStatus, NewDownloadRequest};

struct AndroidCoreState {
    _runtime: Runtime,
    manager: Arc<DownloadManager>,
}

static CORE: OnceLock<AndroidCoreState> = OnceLock::new();

fn core() -> Option<&'static AndroidCoreState> {
    CORE.get()
}

fn get_string(env: &mut jni::Env<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    s.try_to_string(env).ok()
}

fn to_jstring(env: &mut EnvUnowned<'_>, s: &str) -> jstring {
    env.with_env(|env| -> jni::errors::Result<jstring> {
        Ok(env.new_string(s)?.into_raw())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidDownloadDto {
    id: String,
    filename: String,
    url: String,
    kind: String,
    status: String,
    status_label: String,
    error: Option<String>,
    total_bytes: Option<u64>,
    downloaded_bytes: u64,
    speed_bps: u64,
    eta_secs: Option<u64>,
    save_dir: String,
    file_path: String,
    priority: i32,
    connections: usize,
    is_active: bool,
    is_finished: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidGrabbedDto {
    id: String,
    url: String,
    filename: String,
    total_bytes: Option<u64>,
    category: String,
    selected: bool,
    probing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidNoticeDto {
    id: String,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidSnapshotDto {
    downloads: Vec<AndroidDownloadDto>,
    grabbed_links: Vec<AndroidGrabbedDto>,
    grabber_probing: bool,
    total_download_bps: u64,
    total_upload_bps: u64,
    active_count: usize,
    notifications: Vec<AndroidNoticeDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AndroidSettingsDto {
    default_download_dir: String,
    max_concurrent_downloads: usize,
    default_connections: usize,
    speed_limit_kbps: u64,
    auto_extract_archives: bool,
    language: String,
}

fn status_code(status: &DownloadStatus) -> (&'static str, Option<String>) {
    match status {
        DownloadStatus::Queued => ("queued", None),
        DownloadStatus::Probing => ("probing", None),
        DownloadStatus::Downloading => ("downloading", None),
        DownloadStatus::Paused => ("paused", None),
        DownloadStatus::Merging => ("merging", None),
        DownloadStatus::Extracting => ("extracting", None),
        DownloadStatus::Seeding => ("seeding", None),
        DownloadStatus::Completed => ("completed", None),
        DownloadStatus::Failed(err) => ("failed", Some(err.clone())),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_init<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
    data_dir: JString<'local>,
    default_download_dir: JString<'local>,
) -> jboolean {
    let parsed: Option<(String, String)> = env
        .with_env(|env| -> jni::errors::Result<Option<(String, String)>> {
            #[cfg(target_os = "android")]
            {
                if !context.is_null() {
                    if let Ok(cls) = env.get_object_class(&context) {
                        if let Ok(loader) = cls.get_class_loader(env) {
                            let vm = env.get_java_vm()?;
                            let ctx_ref = env.new_global_ref(&context)?;
                            let loader_ref = env.new_global_ref(&loader)?;
                            rustls_platform_verifier::android::init_with_refs(
                                vm,
                                ctx_ref,
                                loader_ref,
                            );
                        }
                    }
                }
            }
            #[cfg(not(target_os = "android"))]
            let _ = &context;

            let Some(dd) = get_string(env, &data_dir) else {
                return Ok(None);
            };
            let dl = get_string(env, &default_download_dir).unwrap_or_else(|| dd.clone());
            Ok(Some((dd, dl)))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();

    let Some((data_dir_str, dl_dir_str)) = parsed else {
        return JNI_FALSE;
    };

    vortex_core::state::set_app_data_dir_override(PathBuf::from(&data_dir_str));
    let _ = std::fs::create_dir_all(&data_dir_str);
    let _ = std::fs::create_dir_all(&dl_dir_str);

    let _ = CORE.get_or_init(|| {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(4)
            .build()
            .expect("tokio runtime");
        let manager = DownloadManager::new(runtime.handle().clone());
        {
            let mut settings = manager.settings.write();
            let current = settings.default_download_dir.to_string_lossy();
            if current.is_empty() || current == "." || !settings.default_download_dir.exists() {
                settings.default_download_dir = PathBuf::from(&dl_dir_str);
            }
        }
        let _ = manager.save_current_settings();
        AndroidCoreState {
            _runtime: runtime,
            manager,
        }
    });

    JNI_TRUE
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_getSnapshotJson<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jstring {
    let Some(c) = core() else {
        return to_jstring(&mut env, "{}");
    };
    let snap = c.manager.snapshot();
    let downloads = snap
        .downloads
        .into_iter()
        .map(|d| {
            let (code, err) = status_code(&d.status);
            let is_active = d.status.is_active();
            let is_finished = d.status.is_finished();
            let status_label = d.status.label().to_string();
            let kind = match d.kind {
                DownloadKind::Http => "http",
                DownloadKind::Media => "media",
                DownloadKind::Torrent => "torrent",
            }
            .to_string();
            AndroidDownloadDto {
                id: d.id.to_string(),
                filename: d.filename,
                url: d.url,
                kind,
                status: code.to_string(),
                status_label,
                error: err,
                total_bytes: d.total_bytes,
                downloaded_bytes: d.downloaded_bytes,
                speed_bps: d.speed_bps,
                eta_secs: d.eta_seconds,
                save_dir: d.save_dir.to_string_lossy().to_string(),
                file_path: d.file_path.to_string_lossy().to_string(),
                priority: d.priority,
                connections: d.connections,
                is_active,
                is_finished,
            }
        })
        .collect();

    let grabbed_links = snap
        .grabbed_links
        .into_iter()
        .map(|g| AndroidGrabbedDto {
            id: g.id.to_string(),
            url: g.url,
            filename: g.filename,
            total_bytes: g.size_bytes,
            category: g.category.label().to_string(),
            selected: g.selected,
            probing: g.probing,
        })
        .collect();

    let notifications = snap
        .notifications
        .into_iter()
        .map(|n| AndroidNoticeDto {
            id: n.id.to_string(),
            message: n.message,
        })
        .collect();

    let dto = AndroidSnapshotDto {
        downloads,
        grabbed_links,
        grabber_probing: snap.grabber_probing,
        total_download_bps: snap.total_download_bps,
        total_upload_bps: snap.total_upload_bps,
        active_count: snap.active_count,
        notifications,
    };

    let json = serde_json::to_string(&dto).unwrap_or_else(|_| "{}".to_string());
    to_jstring(&mut env, &json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_addDownload<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JString<'local>,
    filename: JString<'local>,
    save_dir: JString<'local>,
    connections: jint,
) -> jstring {
    let Some(c) = core() else {
        return to_jstring(&mut env, "ERROR:Core not initialized");
    };
    let args = env
        .with_env(|env| -> jni::errors::Result<(Option<String>, Option<String>, Option<String>)> {
            Ok((
                get_string(env, &url),
                get_string(env, &filename),
                get_string(env, &save_dir),
            ))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();

    let Some(url_str) = args.0 else {
        return to_jstring(&mut env, "ERROR:Invalid URL");
    };
    let trimmed = url_str.trim().to_string();
    if trimmed.is_empty() {
        return to_jstring(&mut env, "ERROR:Empty URL");
    }

    let save_path = args
        .2
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);

    if trimmed.starts_with("magnet:") || trimmed.to_lowercase().ends_with(".torrent") {
        let target_dir =
            save_path.unwrap_or_else(|| c.manager.settings.read().default_download_dir.clone());
        let res = match c.manager.add_torrent_async(&trimmed, target_dir) {
            Ok(id) => id.to_string(),
            Err(e) => format!("ERROR:{e}"),
        };
        return to_jstring(&mut env, &res);
    }

    let req = NewDownloadRequest {
        url: trimmed,
        filename: args.1.filter(|s| !s.trim().is_empty()),
        save_dir: save_path,
        connections: if connections > 0 {
            Some(connections as usize)
        } else {
            None
        },
        headers: HashMap::new(),
        checksum: None,
        auto_extract: None,
        extractor_override: None,
        extract_password: None,
        start_immediately: Some(true),
    };

    let res = match c.manager.add_http_download(req) {
        Ok(id) => id.to_string(),
        Err(e) => format!("ERROR:{e}"),
    };
    to_jstring(&mut env, &res)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_probeUrls<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) -> jboolean {
    let Some(c) = core() else {
        return JNI_FALSE;
    };
    let raw = env
        .with_env(|env| -> jni::errors::Result<Option<String>> { Ok(get_string(env, &text)) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
    let Some(raw) = raw else {
        return JNI_FALSE;
    };
    c.manager.probe_text_into_grabber(raw, HashMap::new());
    JNI_TRUE
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_toggleGrabbedSelection<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
) {
    let Some(c) = core() else { return };
    let id_str = env
        .with_env(|env| -> jni::errors::Result<Option<String>> { Ok(get_string(env, &id)) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
    let Some(Ok(uuid)) = id_str.map(|s| Uuid::parse_str(&s)) else {
        return;
    };
    let mut links = c.manager.grabbed_links.write();
    if let Some(link) = links.iter_mut().find(|l| l.id == uuid) {
        link.selected = !link.selected;
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_startSelectedGrabbed<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jint {
    let Some(c) = core() else { return 0 };
    let selected: Vec<_> = {
        let mut links = c.manager.grabbed_links.write();
        let mut picked = Vec::new();
        links.retain(|l| {
            if l.selected {
                picked.push(l.clone());
                false
            } else {
                true
            }
        });
        picked
    };

    let mut started = 0;
    for link in selected {
        let req = NewDownloadRequest {
            url: link.url,
            filename: Some(link.filename),
            save_dir: None,
            connections: None,
            headers: link.headers,
            checksum: None,
            auto_extract: None,
            extractor_override: None,
            extract_password: None,
            start_immediately: Some(true),
        };
        if c.manager.add_http_download(req).is_ok() {
            started += 1;
        }
    }
    started
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_clearGrabber<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    if let Some(c) = core() {
        c.manager.grabbed_links.write().clear();
    }
}

fn read_uuid(env: &mut EnvUnowned<'_>, id: &JString<'_>) -> Option<Uuid> {
    let s = env
        .with_env(|env| -> jni::errors::Result<Option<String>> { Ok(get_string(env, id)) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()?;
    Uuid::parse_str(&s).ok()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_pauseDownload<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
) {
    if let (Some(c), Some(uuid)) = (core(), read_uuid(&mut env, &id)) {
        c.manager.pause_download(uuid);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_resumeDownload<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
) {
    if let (Some(c), Some(uuid)) = (core(), read_uuid(&mut env, &id)) {
        c.manager.resume_download(uuid);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_pauseAll<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    if let Some(c) = core() {
        c.manager.pause_all();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_resumeAll<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    if let Some(c) = core() {
        c.manager.resume_all();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_removeDownload<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
    delete_file: jboolean,
) {
    if let (Some(c), Some(uuid)) = (core(), read_uuid(&mut env, &id)) {
        c.manager.remove_download(uuid, delete_file == JNI_TRUE);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_adjustPriority<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
    delta: jint,
) {
    if let (Some(c), Some(uuid)) = (core(), read_uuid(&mut env, &id)) {
        let _ = c.manager.adjust_download_priority(uuid, delta);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_dismissNotice<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: JString<'local>,
) {
    if let (Some(c), Some(uuid)) = (core(), read_uuid(&mut env, &id)) {
        c.manager.dismiss_notice(uuid);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_getSettingsJson<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jstring {
    let Some(c) = core() else {
        return to_jstring(&mut env, "{}");
    };
    let s = c.manager.settings.read();
    let dto = AndroidSettingsDto {
        default_download_dir: s.default_download_dir.to_string_lossy().to_string(),
        max_concurrent_downloads: s.max_concurrent_downloads,
        default_connections: s.default_connections,
        speed_limit_kbps: s.speed_limit_kbps,
        auto_extract_archives: s.auto_extract_archives,
        language: format!("{:?}", s.language),
    };
    let json = serde_json::to_string(&dto).unwrap_or_else(|_| "{}".to_string());
    to_jstring(&mut env, &json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_updateSettingsJson<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    json: JString<'local>,
) -> jboolean {
    let Some(c) = core() else { return JNI_FALSE };
    let raw = env
        .with_env(|env| -> jni::errors::Result<Option<String>> { Ok(get_string(env, &json)) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
    let Some(raw) = raw else { return JNI_FALSE };
    let Ok(dto) = serde_json::from_str::<AndroidSettingsDto>(&raw) else {
        return JNI_FALSE;
    };
    {
        let mut s = c.manager.settings.write();
        if !dto.default_download_dir.trim().is_empty() {
            s.default_download_dir = PathBuf::from(&dto.default_download_dir);
        }
        s.max_concurrent_downloads = dto.max_concurrent_downloads.clamp(1, 12);
        s.default_connections = dto.default_connections.clamp(1, 32);
        s.speed_limit_kbps = dto.speed_limit_kbps;
        s.auto_extract_archives = dto.auto_extract_archives;
    }
    let _ = c.manager.save_current_settings();
    c.manager.pump_queue();
    JNI_TRUE
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_igniz608_vortexdl_core_VortexBridge_persistState<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    if let Some(c) = core() {
        c.manager.persist_on_exit();
    }
}
