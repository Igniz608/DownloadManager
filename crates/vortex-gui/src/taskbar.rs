use vortex_core::model::{DownloadItem, DownloadStatus, ThemeConfig};

#[derive(Debug, Clone, Default)]
pub struct WindowThemeDiag {
    pub apply_count: u64,
    pub hwnd_found: bool,
    pub lookup_method: String,
    pub is_visible: bool,
    pub borderless_glass: bool,
    pub dark_mode: bool,
    pub gwl_style: u32,
    pub gwl_exstyle: u32,
    pub hr_dark_mode_20: i32,
    pub hr_dark_mode_19: Option<i32>,
    pub hr_corner_pref: i32,
    pub hr_caption_color: Option<i32>,
    pub hr_text_color: Option<i32>,
    pub hr_border_color: i32,
    pub set_window_pos_ok: bool,
    pub redraw_window_ok: bool,
}

static LAST_WINDOW_THEME_DIAG: std::sync::Mutex<Option<WindowThemeDiag>> =
    std::sync::Mutex::new(None);
static WINDOW_THEME_APPLY_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn last_window_theme_diag() -> Option<WindowThemeDiag> {
    LAST_WINDOW_THEME_DIAG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarProgress {
    None,
    Indeterminate,
    Normal(u16),
    Paused(u16),
}

pub fn compute_taskbar_progress(downloads: &[DownloadItem]) -> TaskbarProgress {
    let mut active_count = 0usize;
    let mut active_known_count = 0usize;
    let mut active_sum = 0.0f64;

    let mut paused_count = 0usize;
    let mut paused_sum = 0.0f64;

    for item in downloads {
        match item.status {
            DownloadStatus::Queued
            | DownloadStatus::Probing
            | DownloadStatus::Downloading
            | DownloadStatus::Merging
            | DownloadStatus::Extracting => {
                active_count += 1;
                let (known, frac) = match item.status {
                    DownloadStatus::Extracting => match item.extraction_progress {
                        Some(p) => (true, p.clamp(0.0, 1.0) as f64),
                        None => (false, 0.0),
                    },
                    DownloadStatus::Merging => match item.total_bytes {
                        Some(t) if t > 0 => (true, item.progress_fraction() as f64),
                        _ => (true, 1.0),
                    },
                    _ => match item.total_bytes {
                        Some(t) if t > 0 => (true, item.progress_fraction() as f64),
                        _ => (false, 0.0),
                    },
                };
                if known {
                    active_known_count += 1;
                }
                active_sum += frac.clamp(0.0, 1.0);
            }
            DownloadStatus::Paused => {
                paused_count += 1;
                paused_sum += (item.progress_fraction() as f64).clamp(0.0, 1.0);
            }
            DownloadStatus::Seeding | DownloadStatus::Completed | DownloadStatus::Failed(_) => {}
        }
    }

    if active_count > 0 {
        if active_known_count == 0 {
            return TaskbarProgress::Indeterminate;
        }
        let avg = (active_sum / active_count as f64).clamp(0.0, 1.0);
        let permille = (avg * 1000.0).round().clamp(0.0, 1000.0) as u16;
        return TaskbarProgress::Normal(permille);
    }

    if paused_count > 0 {
        let avg = (paused_sum / paused_count as f64).clamp(0.0, 1.0);
        let permille = (avg * 1000.0).round().clamp(0.0, 1000.0) as u16;
        return TaskbarProgress::Paused(permille);
    }

    TaskbarProgress::None
}

#[cfg(windows)]
pub struct TaskbarProgressController {
    taskbar: *mut ITaskbarList3,
    hwnd: isize,
    last_sent: Option<TaskbarProgress>,
    com_initialized: bool,
}

#[cfg(windows)]
impl TaskbarProgressController {
    pub fn new() -> Self {
        Self {
            taskbar: std::ptr::null_mut(),
            hwnd: 0,
            last_sent: None,
            com_initialized: false,
        }
    }

    pub fn update(&mut self, progress: TaskbarProgress) {
        if self.last_sent == Some(progress) {
            return;
        }
        if !self.ensure_hwnd() || !self.ensure_taskbar() {
            return;
        }

        let ok = unsafe {
            let vtbl = &*(*self.taskbar).vtbl;
            match progress {
                TaskbarProgress::None => (vtbl.set_progress_state)(self.taskbar, self.hwnd, TBPF_NOPROGRESS) >= 0,
                TaskbarProgress::Indeterminate => {
                    (vtbl.set_progress_state)(self.taskbar, self.hwnd, TBPF_INDETERMINATE) >= 0
                }
                TaskbarProgress::Normal(val) => {
                    let s = (vtbl.set_progress_state)(self.taskbar, self.hwnd, TBPF_NORMAL);
                    let v = (vtbl.set_progress_value)(self.taskbar, self.hwnd, val as u64, 1000);
                    s >= 0 && v >= 0
                }
                TaskbarProgress::Paused(val) => {
                    // Per Win32 ITaskbarList3 docs, SetProgressValue must precede SetProgressState(TBPF_PAUSED).
                    let v = (vtbl.set_progress_value)(self.taskbar, self.hwnd, val as u64, 1000);
                    let s = (vtbl.set_progress_state)(self.taskbar, self.hwnd, TBPF_PAUSED);
                    v >= 0 && s >= 0
                }
            }
        };

        if ok {
            self.last_sent = Some(progress);
        } else {
            self.hwnd = 0;
        }
    }

    fn ensure_hwnd(&mut self) -> bool {
        if self.hwnd != 0 && unsafe { IsWindow(self.hwnd) != 0 } {
            return true;
        }
        self.hwnd = find_main_window_hwnd();
        self.hwnd != 0
    }

    fn ensure_taskbar(&mut self) -> bool {
        if !self.taskbar.is_null() {
            return true;
        }
        unsafe {
            if !self.com_initialized {
                let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
                // S_OK (0) or S_FALSE (1) means we should balance with CoUninitialize; RPC_E_CHANGED_MODE means already initialized.
                self.com_initialized = hr == 0 || hr == 1;
            }
            let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ITASKBAR_LIST3,
                &mut ptr,
            );
            if hr < 0 || ptr.is_null() {
                return false;
            }
            let tb = ptr as *mut ITaskbarList3;
            let hr_init = ((*(*tb).vtbl).hr_init)(tb);
            if hr_init < 0 {
                ((*(*tb).vtbl).release)(tb);
                return false;
            }
            self.taskbar = tb;
            true
        }
    }
}

#[cfg(windows)]
impl Drop for TaskbarProgressController {
    fn drop(&mut self) {
        unsafe {
            if !self.taskbar.is_null() {
                ((*(*self.taskbar).vtbl).release)(self.taskbar);
                self.taskbar = std::ptr::null_mut();
            }
            if self.com_initialized {
                CoUninitialize();
                self.com_initialized = false;
            }
        }
    }
}

#[cfg(not(windows))]
pub struct TaskbarProgressController;

#[cfg(not(windows))]
impl TaskbarProgressController {
    pub fn new() -> Self {
        Self
    }

    pub fn update(&mut self, _progress: TaskbarProgress) {}
}

#[cfg(windows)]
const TBPF_NOPROGRESS: u32 = 0x0;
#[cfg(windows)]
const TBPF_INDETERMINATE: u32 = 0x1;
#[cfg(windows)]
const TBPF_NORMAL: u32 = 0x2;
#[cfg(windows)]
const TBPF_PAUSED: u32 = 0x8;
#[cfg(windows)]
const COINIT_APARTMENTTHREADED: u32 = 0x2;
#[cfg(windows)]
const CLSCTX_INPROC_SERVER: u32 = 0x1;

#[cfg(windows)]
#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[cfg(windows)]
const CLSID_TASKBAR_LIST: Guid = Guid {
    data1: 0x56fdf344,
    data2: 0xfd6d,
    data3: 0x11d0,
    data4: [0x95, 0x8a, 0x00, 0x60, 0x97, 0xc9, 0xa0, 0x90],
};

#[cfg(windows)]
const IID_ITASKBAR_LIST3: Guid = Guid {
    data1: 0xea1afb91,
    data2: 0x9e28,
    data3: 0x4b86,
    data4: [0x90, 0xe9, 0x9e, 0x9f, 0x8a, 0x5e, 0xef, 0xaf],
};

#[cfg(windows)]
#[repr(C)]
struct ITaskbarList3 {
    vtbl: *const ITaskbarList3Vtbl,
}

#[cfg(windows)]
#[repr(C)]
struct ITaskbarList3Vtbl {
    query_interface: unsafe extern "system" fn(
        *mut ITaskbarList3,
        *const Guid,
        *mut *mut std::ffi::c_void,
    ) -> i32,
    add_ref: unsafe extern "system" fn(*mut ITaskbarList3) -> u32,
    release: unsafe extern "system" fn(*mut ITaskbarList3) -> u32,
    hr_init: unsafe extern "system" fn(*mut ITaskbarList3) -> i32,
    add_tab: unsafe extern "system" fn(*mut ITaskbarList3, isize) -> i32,
    delete_tab: unsafe extern "system" fn(*mut ITaskbarList3, isize) -> i32,
    activate_tab: unsafe extern "system" fn(*mut ITaskbarList3, isize) -> i32,
    set_active_alt: unsafe extern "system" fn(*mut ITaskbarList3, isize) -> i32,
    mark_fullscreen_window: unsafe extern "system" fn(*mut ITaskbarList3, isize, i32) -> i32,
    set_progress_value: unsafe extern "system" fn(*mut ITaskbarList3, isize, u64, u64) -> i32,
    set_progress_state: unsafe extern "system" fn(*mut ITaskbarList3, isize, u32) -> i32,
}

#[cfg(windows)]
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(pvReserved: *mut std::ffi::c_void, dwCoInit: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        pUnkOuter: *mut std::ffi::c_void,
        dwClsContext: u32,
        riid: *const Guid,
        ppv: *mut *mut std::ffi::c_void,
    ) -> i32;
}

#[cfg(windows)]
unsafe extern "system" {
    fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> isize;
    fn IsWindow(hWnd: isize) -> i32;
    fn IsWindowVisible(hWnd: isize) -> i32;
    fn EnumWindows(
        lpEnumFunc: unsafe extern "system" fn(isize, isize) -> i32,
        lParam: isize,
    ) -> i32;
    fn GetWindowThreadProcessId(hWnd: isize, lpdwProcessId: *mut u32) -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetWindow(hWnd: isize, uCmd: u32) -> isize;
    fn GetWindowTextLengthW(hWnd: isize) -> i32;
    fn GetWindowLongW(hWnd: isize, nIndex: i32) -> i32;
    fn SetWindowPos(
        hWnd: isize,
        hWndInsertAfter: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        uFlags: u32,
    ) -> i32;
    fn RedrawWindow(
        hWnd: isize,
        lprcUpdate: *const std::ffi::c_void,
        hrgnUpdate: isize,
        flags: u32,
    ) -> i32;
}

#[cfg(windows)]
fn find_main_window_hwnd_with_method() -> (isize, &'static str) {
    let title: Vec<u16> = "VortexDL — Next-Gen Rust Download Manager"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let by_title = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if by_title != 0 {
        return (by_title, "FindWindowW");
    }

    #[repr(C)]
    struct EnumCtx {
        pid: u32,
        visible_titled: isize,
        visible_any: isize,
        any_titled: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: isize, lparam: isize) -> i32 {
        const GW_OWNER: u32 = 4;
        unsafe {
            let ctx = &mut *(lparam as *mut EnumCtx);
            let mut win_pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut win_pid);
            if win_pid == ctx.pid && GetWindow(hwnd, GW_OWNER) == 0 {
                let visible = IsWindowVisible(hwnd) != 0;
                let has_title = GetWindowTextLengthW(hwnd) > 0;
                if visible && has_title && ctx.visible_titled == 0 {
                    ctx.visible_titled = hwnd;
                    return 0;
                }
                if visible && ctx.visible_any == 0 {
                    ctx.visible_any = hwnd;
                }
                if has_title && ctx.any_titled == 0 {
                    ctx.any_titled = hwnd;
                }
            }
            1
        }
    }

    let mut ctx = EnumCtx {
        pid: unsafe { GetCurrentProcessId() },
        visible_titled: 0,
        visible_any: 0,
        any_titled: 0,
    };
    unsafe {
        let _ = EnumWindows(enum_proc, (&mut ctx as *mut EnumCtx) as isize);
    }
    if ctx.visible_titled != 0 {
        (ctx.visible_titled, "EnumWindows_visible_titled")
    } else if ctx.visible_any != 0 {
        (ctx.visible_any, "EnumWindows_visible_any")
    } else if ctx.any_titled != 0 {
        (ctx.any_titled, "EnumWindows_any_titled")
    } else {
        (0, "none")
    }
}

#[cfg(windows)]
fn find_main_window_hwnd() -> isize {
    find_main_window_hwnd_with_method().0
}

#[allow(dead_code)]
fn rgb_to_colorref(c: [u8; 4]) -> u32 {
    (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16)
}

#[cfg(windows)]
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        dwAttribute: u32,
        pvAttribute: *const std::ffi::c_void,
        cbAttribute: u32,
    ) -> i32;
}

#[cfg(windows)]
fn apply_window_theme_diag(
    hwnd: isize,
    lookup_method: &str,
    theme: &ThemeConfig,
    borderless_glass: bool,
) -> (bool, WindowThemeDiag) {
    let apply_count = WINDOW_THEME_APPLY_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let mut diag = WindowThemeDiag {
        apply_count,
        hwnd_found: hwnd != 0,
        lookup_method: lookup_method.to_string(),
        borderless_glass,
        dark_mode: theme.dark_mode,
        ..Default::default()
    };
    if hwnd == 0 {
        return (false, diag);
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWCP_DEFAULT: i32 = 0;
    const DWMWCP_ROUND: i32 = 2;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    const RDW_INVALIDATE: u32 = 0x0001;
    const RDW_FRAME: u32 = 0x0400;

    let dark: i32 = if theme.dark_mode { 1 } else { 0 };
    let caption_color = rgb_to_colorref(theme.bg_secondary);
    let text_color = rgb_to_colorref(theme.text_primary);
    let border_color = rgb_to_colorref(theme.border);

    unsafe {
        diag.is_visible = IsWindowVisible(hwnd) != 0;
        diag.gwl_style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        diag.gwl_exstyle = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;

        diag.hr_dark_mode_20 = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        if diag.hr_dark_mode_20 < 0 {
            diag.hr_dark_mode_19 = Some(DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1,
                (&dark as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            ));
        }
        if borderless_glass {
            diag.hr_corner_pref = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&DWMWCP_ROUND as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            diag.hr_border_color = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&DWMWA_COLOR_NONE as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        } else {
            diag.hr_corner_pref = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&DWMWCP_DEFAULT as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            diag.hr_caption_color = Some(DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            ));
            diag.hr_text_color = Some(DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&text_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            ));
            diag.hr_border_color = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
        diag.set_window_pos_ok = SetWindowPos(
            hwnd,
            0,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) != 0;
        diag.redraw_window_ok =
            RedrawWindow(hwnd, std::ptr::null(), 0, RDW_FRAME | RDW_INVALIDATE) != 0;
    }
    (true, diag)
}

#[cfg(windows)]
pub fn apply_window_theme(hwnd: isize, theme: &ThemeConfig, borderless_glass: bool) -> bool {
    let (ok, _) = apply_window_theme_diag(hwnd, "explicit_hwnd", theme, borderless_glass);
    ok
}

#[cfg(windows)]
pub fn apply_main_window_theme(theme: &ThemeConfig, borderless_glass: bool) -> bool {
    let (hwnd, method) = find_main_window_hwnd_with_method();
    let (_, diag) = apply_window_theme_diag(hwnd, method, theme, borderless_glass);
    let visible = diag.is_visible;
    *LAST_WINDOW_THEME_DIAG
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(diag);
    hwnd != 0 && visible
}

#[cfg(not(windows))]
pub fn apply_window_theme(_hwnd: isize, _theme: &ThemeConfig, _borderless_glass: bool) -> bool {
    true
}

#[cfg(not(windows))]
pub fn apply_main_window_theme(_theme: &ThemeConfig, _borderless_glass: bool) -> bool {
    true
}

#[cfg(windows)]
fn normalize_drag_path_for_shell(path: &std::path::Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = abs.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

/// Initiates an OS-level OLE file drag-and-drop (`DoDragDrop`) so the user
/// can drag a completed download directly into Explorer, browsers, or chat apps.
pub fn start_os_file_drag(path: &std::path::Path) -> bool {
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
    #[cfg(windows)]
    {
        if !path.exists() {
            return false;
        }
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicU32, Ordering};

        const S_OK: i32 = 0;
        const E_NOINTERFACE: i32 = -2147467262; // 0x80004002
        const DRAGDROP_S_DROP: i32 = 0x0004_0100;
        const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
        const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x0004_0102;
        const MK_LBUTTON: u32 = 0x0001;
        const DROPEFFECT_COPY: u32 = 1;
        const DROPEFFECT_LINK: u32 = 4;

        const IID_IUNKNOWN: Guid = Guid {
            data1: 0x0000_0000,
            data2: 0x0000,
            data3: 0x0000,
            data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
        };
        const IID_IDROP_SOURCE: Guid = Guid {
            data1: 0x0000_0121,
            data2: 0x0000,
            data3: 0x0000,
            data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
        };
        const IID_IDATA_OBJECT: Guid = Guid {
            data1: 0x0000_010E,
            data2: 0x0000,
            data3: 0x0000,
            data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
        };
        const IID_ISHELL_FOLDER: Guid = Guid {
            data1: 0x0002_14E6,
            data2: 0x0000,
            data3: 0x0000,
            data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
        };

        #[repr(C)]
        struct IUnknownVtbl {
            query_interface:
                unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
            add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
            release: unsafe extern "system" fn(*mut c_void) -> u32,
        }

        #[repr(C)]
        struct IShellFolder {
            vtbl: *const IShellFolderVtbl,
        }

        #[repr(C)]
        struct IShellFolderVtbl {
            query_interface:
                unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
            add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
            release: unsafe extern "system" fn(*mut c_void) -> u32,
            parse_display_name: *const c_void,
            enum_objects: *const c_void,
            bind_to_object: *const c_void,
            bind_to_storage: *const c_void,
            compare_ids: *const c_void,
            create_view_object: *const c_void,
            get_attributes_of: *const c_void,
            get_ui_object_of: unsafe extern "system" fn(
                *mut IShellFolder,
                isize,
                u32,
                *const *const c_void,
                *const Guid,
                *mut u32,
                *mut *mut c_void,
            ) -> i32,
            get_display_name_of: *const c_void,
            set_name_of: *const c_void,
        }

        #[repr(C)]
        struct DropSourceVtbl {
            query_interface:
                unsafe extern "system" fn(*mut DropSourceObj, *const Guid, *mut *mut c_void) -> i32,
            add_ref: unsafe extern "system" fn(*mut DropSourceObj) -> u32,
            release: unsafe extern "system" fn(*mut DropSourceObj) -> u32,
            query_continue_drag: unsafe extern "system" fn(*mut DropSourceObj, i32, u32) -> i32,
            give_feedback: unsafe extern "system" fn(*mut DropSourceObj, u32) -> i32,
        }

        #[repr(C)]
        struct DropSourceObj {
            vtbl: *const DropSourceVtbl,
            ref_count: AtomicU32,
        }

        fn guid_eq(a: &Guid, b: &Guid) -> bool {
            a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
        }

        unsafe extern "system" fn ds_query_interface(
            this: *mut DropSourceObj,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32 {
            unsafe {
                if ppv.is_null() || riid.is_null() {
                    return E_NOINTERFACE;
                }
                let r = &*riid;
                if guid_eq(r, &IID_IUNKNOWN) || guid_eq(r, &IID_IDROP_SOURCE) {
                    ds_add_ref(this);
                    *ppv = this.cast();
                    S_OK
                } else {
                    *ppv = std::ptr::null_mut();
                    E_NOINTERFACE
                }
            }
        }

        unsafe extern "system" fn ds_add_ref(this: *mut DropSourceObj) -> u32 {
            unsafe { (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1 }
        }

        unsafe extern "system" fn ds_release(this: *mut DropSourceObj) -> u32 {
            unsafe {
                let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this));
                }
                prev - 1
            }
        }

        unsafe extern "system" fn ds_query_continue_drag(
            _this: *mut DropSourceObj,
            f_escape_pressed: i32,
            grf_key_state: u32,
        ) -> i32 {
            if f_escape_pressed != 0 {
                DRAGDROP_S_CANCEL
            } else if (grf_key_state & MK_LBUTTON) == 0 {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        unsafe extern "system" fn ds_give_feedback(
            _this: *mut DropSourceObj,
            _dw_effect: u32,
        ) -> i32 {
            DRAGDROP_S_USEDEFAULTCURSORS
        }

        static DROP_SOURCE_VTBL: DropSourceVtbl = DropSourceVtbl {
            query_interface: ds_query_interface,
            add_ref: ds_add_ref,
            release: ds_release,
            query_continue_drag: ds_query_continue_drag,
            give_feedback: ds_give_feedback,
        };

        #[link(name = "ole32")]
        unsafe extern "system" {
            fn OleInitialize(pvReserved: *mut c_void) -> i32;
            fn OleUninitialize();
            fn CoTaskMemFree(pv: *mut c_void);
            fn DoDragDrop(
                pDataObj: *mut c_void,
                pDropSource: *mut c_void,
                dwOKEffects: u32,
                pdwEffect: *mut u32,
            ) -> i32;
        }

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SHParseDisplayName(
                pszName: *const u16,
                pbc: *mut c_void,
                ppidl: *mut *mut c_void,
                sfgaoIn: u32,
                psfgaoOut: *mut u32,
            ) -> i32;
            fn SHBindToParent(
                pidl: *const c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
                ppidlLast: *mut *const c_void,
            ) -> i32;
        }

        let norm = normalize_drag_path_for_shell(path);
        let wide: Vec<u16> = norm.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let ole_hr = OleInitialize(std::ptr::null_mut());
            let mut pidl: *mut c_void = std::ptr::null_mut();
            let hr = SHParseDisplayName(
                wide.as_ptr(),
                std::ptr::null_mut(),
                &mut pidl,
                0,
                std::ptr::null_mut(),
            );
            if hr != S_OK || pidl.is_null() {
                if ole_hr >= 0 {
                    OleUninitialize();
                }
                return false;
            }

            let mut psf_raw: *mut c_void = std::ptr::null_mut();
            let mut pidl_child: *const c_void = std::ptr::null();
            let hr_bind =
                SHBindToParent(pidl, &IID_ISHELL_FOLDER, &mut psf_raw, &mut pidl_child);
            if hr_bind != S_OK || psf_raw.is_null() {
                CoTaskMemFree(pidl);
                if ole_hr >= 0 {
                    OleUninitialize();
                }
                return false;
            }

            let psf: *mut IShellFolder = psf_raw.cast();
            let mut data_obj: *mut c_void = std::ptr::null_mut();
            let hr_ui = ((*(*psf).vtbl).get_ui_object_of)(
                psf,
                0,
                1,
                &pidl_child,
                &IID_IDATA_OBJECT,
                std::ptr::null_mut(),
                &mut data_obj,
            );

            let mut ok = false;
            if hr_ui == S_OK && !data_obj.is_null() {
                let drop_source = Box::into_raw(Box::new(DropSourceObj {
                    vtbl: &DROP_SOURCE_VTBL,
                    ref_count: AtomicU32::new(1),
                }));
                let mut effect = 0u32;
                let dd_hr = DoDragDrop(
                    data_obj,
                    drop_source.cast(),
                    DROPEFFECT_COPY | DROPEFFECT_LINK,
                    &mut effect,
                );
                ok = dd_hr == DRAGDROP_S_DROP;
                ds_release(drop_source);
                let unk_vtbl = *(data_obj as *const *const IUnknownVtbl);
                ((*unk_vtbl).release)(data_obj);
            }

            let sf_vtbl = *(psf_raw as *const *const IUnknownVtbl);
            ((*sf_vtbl).release)(psf_raw);
            CoTaskMemFree(pidl);
            if ole_hr >= 0 {
                OleUninitialize();
            }
            ok
        }
    }
}

pub fn is_printable_file(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "pdf"
            | "txt"
            | "md"
            | "rtf"
            | "doc"
            | "docx"
            | "odt"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "csv"
            | "log"
            | "json"
            | "xml"
            | "html"
            | "htm"
            | "png"
            | "jpg"
            | "jpeg"
            | "bmp"
            | "webp"
            | "gif"
            | "tiff"
    )
}

pub fn open_file_with(path: &std::path::Path) -> bool {
    if !path.exists() {
        return false;
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct OpenAsInfo {
            pcsz_file: *const u16,
            pcsz_class: *const u16,
            oaif_in_flags: u32,
        }
        const OAIF_ALLOW_REGISTRATION: u32 = 0x0000_0001;
        const OAIF_REGISTER_EXT: u32 = 0x0000_0002;
        const OAIF_EXEC: u32 = 0x0000_0004;

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SHOpenWithDialog(hwndParent: isize, poainfo: *const OpenAsInfo) -> i32;
        }

        let norm = normalize_drag_path_for_shell(path);
        let file_w: Vec<u16> = norm.encode_utf16().chain(std::iter::once(0)).collect();
        let info = OpenAsInfo {
            pcsz_file: file_w.as_ptr(),
            pcsz_class: std::ptr::null(),
            oaif_in_flags: OAIF_ALLOW_REGISTRATION | OAIF_REGISTER_EXT | OAIF_EXEC,
        };
        let hr = unsafe { SHOpenWithDialog(0, &info) };
        hr >= 0 || hr == -2147023673 // HRESULT_FROM_WIN32(ERROR_CANCELLED)
    }
    #[cfg(not(windows))]
    {
        open::that(path).is_ok()
    }
}

#[cfg(any(windows, test))]
fn build_cf_hdrop_payload(paths: &[String]) -> Vec<u8> {
    // DROPFILES struct = 20 bytes: pFiles(u32=20), pt.x(i32=0), pt.y(i32=0), fNC(i32=0), fWide(i32=1)
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&20u32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&1i32.to_le_bytes());
    for p in paths {
        for u in p.encode_utf16() {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf
}

/// Copies or cuts (`cut = true`) one or more files to the OS clipboard (`CF_HDROP` +
/// `Preferred DropEffect` on Windows) so the user can paste them into Explorer/apps.
pub fn copy_files_to_clipboard(paths: &[std::path::PathBuf], cut: bool) -> bool {
    let existing: Vec<&std::path::PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if existing.is_empty() {
        return false;
    }
    #[cfg(not(windows))]
    {
        let _ = cut;
        let text = existing
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if let Ok(mut cb) = arboard::Clipboard::new() {
            return cb.set_text(text).is_ok();
        }
        false
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        const CF_HDROP: u32 = 15;
        const GMEM_MOVEABLE: u32 = 0x0002;
        const GMEM_ZEROINIT: u32 = 0x0040;
        const DROPEFFECT_COPY: u32 = 1;
        const DROPEFFECT_MOVE: u32 = 2;

        #[link(name = "user32")]
        unsafe extern "system" {
            fn OpenClipboard(hWndNewOwner: isize) -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(uFormat: u32, hMem: *mut c_void) -> *mut c_void;
            fn CloseClipboard() -> i32;
            fn RegisterClipboardFormatW(lpszFormat: *const u16) -> u32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalAlloc(uFlags: u32, dwBytes: usize) -> *mut c_void;
            fn GlobalLock(hMem: *mut c_void) -> *mut u8;
            fn GlobalUnlock(hMem: *mut c_void) -> i32;
            fn GlobalFree(hMem: *mut c_void) -> *mut c_void;
        }

        let norm_paths: Vec<String> = existing
            .iter()
            .map(|p| normalize_drag_path_for_shell(p))
            .collect();
        let hdrop_bytes = build_cf_hdrop_payload(&norm_paths);
        let effect_bytes: [u8; 4] = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY }.to_le_bytes();

        unsafe fn alloc_global_bytes(
            data: &[u8],
            alloc_fn: unsafe extern "system" fn(u32, usize) -> *mut c_void,
            lock_fn: unsafe extern "system" fn(*mut c_void) -> *mut u8,
            unlock_fn: unsafe extern "system" fn(*mut c_void) -> i32,
        ) -> *mut c_void {
            unsafe {
                let h = alloc_fn(GMEM_MOVEABLE | GMEM_ZEROINIT, data.len());
                if h.is_null() {
                    return std::ptr::null_mut();
                }
                let ptr = lock_fn(h);
                if ptr.is_null() {
                    return std::ptr::null_mut();
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                unlock_fn(h);
                h
            }
        }

        unsafe {
            if OpenClipboard(0) == 0 {
                return false;
            }
            let _ = EmptyClipboard();

            let h_drop = alloc_global_bytes(&hdrop_bytes, GlobalAlloc, GlobalLock, GlobalUnlock);
            if h_drop.is_null() {
                CloseClipboard();
                return false;
            }
            if SetClipboardData(CF_HDROP, h_drop).is_null() {
                GlobalFree(h_drop);
                CloseClipboard();
                return false;
            }

            let fmt_name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
            let fmt_id = RegisterClipboardFormatW(fmt_name.as_ptr());
            if fmt_id != 0 {
                let h_eff = alloc_global_bytes(&effect_bytes, GlobalAlloc, GlobalLock, GlobalUnlock);
                if !h_eff.is_null() && SetClipboardData(fmt_id, h_eff).is_null() {
                    GlobalFree(h_eff);
                }
            }

            CloseClipboard();
            true
        }
    }
}

pub fn print_file(path: &std::path::Path) -> bool {
    if !path.exists() {
        return false;
    }
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                lpOperation: *const u16,
                lpFile: *const u16,
                lpParameters: *const u16,
                lpDirectory: *const u16,
                nShowCmd: i32,
            ) -> isize;
        }
        let norm = normalize_drag_path_for_shell(path);
        let verb: Vec<u16> = "print\0".encode_utf16().collect();
        let file_w: Vec<u16> = norm.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe {
            ShellExecuteW(
                0,
                verb.as_ptr(),
                file_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        h > 32
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("lp")
            .arg(path)
            .spawn()
            .is_ok()
    }
}

pub fn show_file_properties(path: &std::path::Path) -> bool {
    if !path.exists() {
        return false;
    }
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SHObjectProperties(
                hwnd: isize,
                shopObjectType: u32,
                pszObjectName: *const u16,
                pszPropertyPage: *const u16,
            ) -> i32;
        }
        const SHOP_FILEPATH: u32 = 0x0000_0002;
        let norm = normalize_drag_path_for_shell(path);
        let file_w: Vec<u16> = norm.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { SHObjectProperties(0, SHOP_FILEPATH, file_w.as_ptr(), std::ptr::null()) != 0 }
    }
    #[cfg(not(windows))]
    {
        if let Some(parent) = path.parent() {
            return open::that(parent).is_ok();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use uuid::Uuid;
    use vortex_core::model::{DownloadKind, FileCategory};

    fn make_item(
        status: DownloadStatus,
        downloaded: u64,
        total: Option<u64>,
        extraction_progress: Option<f32>,
    ) -> DownloadItem {
        DownloadItem {
            id: Uuid::new_v4(),
            package_id: None,
            part_index: None,
            part_total: None,
            kind: DownloadKind::Http,
            status,
            url: "https://example.com/file.bin".into(),
            filename: "file.bin".into(),
            save_dir: PathBuf::from("."),
            file_path: PathBuf::from("file.bin"),
            category: FileCategory::Other,
            total_bytes: total,
            downloaded_bytes: downloaded,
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
            extraction_progress,
            created_at: Utc::now(),
            completed_at: None,
            error: None,
            priority: 0,
        }
    }

    #[test]
    fn single_and_multiple_active_downloads_use_arithmetic_mean() {
        let one = vec![make_item(DownloadStatus::Downloading, 250, Some(1000), None)];
        assert_eq!(compute_taskbar_progress(&one), TaskbarProgress::Normal(250));

        // 80% + 20% => 50% average regardless of total file sizes.
        let two = vec![
            make_item(DownloadStatus::Downloading, 8_000_000, Some(10_000_000), None),
            make_item(DownloadStatus::Downloading, 200, Some(1000), None),
            make_item(DownloadStatus::Completed, 1000, Some(1000), None),
        ];
        assert_eq!(compute_taskbar_progress(&two), TaskbarProgress::Normal(500));

        // 1 downloading at 60% + 1 queued at 0% => 30% average.
        let with_queued = vec![
            make_item(DownloadStatus::Downloading, 60, Some(100), None),
            make_item(DownloadStatus::Queued, 0, Some(100), None),
        ];
        assert_eq!(
            compute_taskbar_progress(&with_queued),
            TaskbarProgress::Normal(300)
        );
    }

    #[test]
    fn handles_indeterminate_paused_extracting_and_idle() {
        let unknown = vec![make_item(DownloadStatus::Probing, 0, None, None)];
        assert_eq!(
            compute_taskbar_progress(&unknown),
            TaskbarProgress::Indeterminate
        );

        let paused = vec![
            make_item(DownloadStatus::Paused, 40, Some(100), None),
            make_item(DownloadStatus::Paused, 80, Some(100), None),
        ];
        assert_eq!(
            compute_taskbar_progress(&paused),
            TaskbarProgress::Paused(600)
        );

        let extracting = vec![make_item(DownloadStatus::Extracting, 100, Some(100), Some(0.75))];
        assert_eq!(
            compute_taskbar_progress(&extracting),
            TaskbarProgress::Normal(750)
        );

        let finished_and_seeding = vec![
            make_item(DownloadStatus::Completed, 100, Some(100), None),
            make_item(DownloadStatus::Seeding, 100, Some(100), None),
        ];
        assert_eq!(
            compute_taskbar_progress(&finished_and_seeding),
            TaskbarProgress::None
        );
    }

    #[test]
    fn rgb_to_colorref_packs_bgr_order() {
        assert_eq!(rgb_to_colorref([0x18, 0x18, 0x25, 0xFF]), 0x0025_1818);
        assert_eq!(rgb_to_colorref([0x12, 0x34, 0x56, 0xFF]), 0x0056_3412);
    }

    #[cfg(windows)]
    #[test]
    fn normalize_drag_path_strips_extended_prefix() {
        let p = std::env::temp_dir();
        let norm = normalize_drag_path_for_shell(&p);
        assert!(!norm.starts_with(r"\\?\"), "unexpected prefix: {norm}");
    }

    #[test]
    fn printable_file_detection_covers_docs_and_images_only() {
        assert!(is_printable_file(std::path::Path::new("relatorio.pdf")));
        assert!(is_printable_file(std::path::Path::new("texto.DOCX")));
        assert!(is_printable_file(std::path::Path::new("notas.txt")));
        assert!(is_printable_file(std::path::Path::new("foto.png")));
        assert!(!is_printable_file(std::path::Path::new("video.mp4")));
        assert!(!is_printable_file(std::path::Path::new("arquivo.zip")));
        assert!(!is_printable_file(std::path::Path::new("setup.exe")));
    }

    #[test]
    fn cf_hdrop_payload_has_valid_header_and_double_nul_terminator() {
        let payload = build_cf_hdrop_payload(&[r"C:\Temp\a.txt".into(), r"C:\Temp\b.txt".into()]);
        assert_eq!(u32::from_le_bytes(payload[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(payload[16..20].try_into().unwrap()), 1); // fWide = 1
        assert!(payload.ends_with(&[0, 0, 0, 0])); // double NUL UTF-16
    }
}
