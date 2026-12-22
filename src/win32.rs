//! Win32 小工具：宽字符串、错误信息、路径、DPI、显示器、权限提权与消息参数拆分等。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{w, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    CreateFontW, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, HDC, HFONT, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_FROM_FLAGS, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Diagnostics::Debug::{
    FormatMessageW, FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS,
};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

/// Windows 文件管理器在 Dock、顶部栏和设置页中的统一显示名。
pub const FILE_MANAGER_NAME: &str = "文件管理器";

/// 只迁移 Explorer 入口曾经使用过的默认名称，保留自定义名称。
pub fn is_legacy_file_manager_label(target: &str, label: &str) -> bool {
    target
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|file| file.eq_ignore_ascii_case("explorer.exe"))
        && matches!(label, "访达" | "应用管理器")
}

/// 转为以 0 结尾的 UTF-16。
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// 从以 0 结尾的缓冲区取字符串。
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// 把静态字符串转为常驻的以 0 结尾 UTF-16 指针（窗口类名等需在调用后仍有效的场景，按内容缓存）。
pub fn wide_static(s: &'static str) -> PCWSTR {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<&'static str, &'static [u16]>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    PCWSTR(
        map.entry(s)
            .or_insert_with(|| Box::leak(wide(s).into_boxed_slice()))
            .as_ptr(),
    )
}

/// PWSTR -> String，并释放 Shell 分配的内存。
pub fn take_pwstr(p: PWSTR) -> String {
    let s = if p.0.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

/// 把系统错误码转成可读文本。
pub fn error_text(err: u32) -> String {
    unsafe {
        let mut buf: [u16; 1024] = [0; 1024];
        let n = FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            None,
            err,
            0,
            PWSTR(buf.as_mut_ptr()),
            buf.len() as u32,
            None,
        );
        if n == 0 {
            return format!("错误 {err}");
        }
        from_wide(&buf).trim().to_string()
    }
}

pub fn hresult_text(hr: HRESULT) -> String {
    if hr.is_ok() {
        return String::new();
    }
    let code = hr.0 as u32;
    if (code & 0xFFFF_0000) == 0x8007_0000 {
        error_text(code & 0xFFFF)
    } else {
        format!("HRESULT 0x{code:08X}")
    }
}

pub fn error_string(e: windows::core::Error) -> String {
    hresult_text(e.code())
}

pub fn last_error_text() -> String {
    error_text(unsafe { GetLastError().0 })
}

/// 当前模块实例句柄。
pub fn hinstance() -> HINSTANCE {
    HINSTANCE(
        unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }
            .map(|m| m.0)
            .unwrap_or(std::ptr::null_mut()),
    )
}

/// 当前可执行文件路径。
pub fn exe_path() -> PathBuf {
    unsafe {
        let mut buf = [0u16; 1024];
        let n = windows::Win32::System::LibraryLoader::GetModuleFileNameW(None, &mut buf);
        PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// %LOCALAPPDATA%
pub fn local_app_data() -> PathBuf {
    unsafe {
        match SHGetKnownFolderPath(&FOLDERID_LocalAppData, Default::default(), None) {
            Ok(p) => PathBuf::from(take_pwstr(p)),
            Err(_) => std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")),
        }
    }
}

/// 应用数据目录：%LOCALAPPDATA%\DockLaunchpad（全新合并应用独立目录，不迁移旧版配置）。
pub fn data_dir() -> PathBuf {
    local_app_data().join("DockLaunchpad")
}

/// 路径是否指向一个存在的普通文件。
#[allow(dead_code)]
pub fn is_file(path: &str) -> bool {
    !path.is_empty() && Path::new(path).is_file()
}

/// 创建 GDI 字体（像素高度 = -pt*dpi/72 取整）。
pub fn create_font(dpi: u32, pt: i32, bold: bool) -> HFONT {
    let px = -((pt as i64 * dpi as i64 + 36) / 72) as i32;
    unsafe {
        CreateFontW(
            px,
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Microsoft YaHei UI"),
        )
    }
}

/// 给控件设置字体。
pub fn set_control_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(font.0 as usize),
            LPARAM(1),
        );
    }
}

/// 读取窗口类名。
pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

/// 读取窗口标题。
pub fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

/// 取窗口 DPI（未就绪时回退 96）。
pub fn window_dpi(hwnd: HWND) -> u32 {
    let d = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if d == 0 {
        96
    } else {
        d
    }
}

/// 屏幕上某点的 DPI（取所在显示器）。
pub fn dpi_at_point(x: i32, y: i32) -> u32 {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dx = 96u32;
        let mut dy = 96u32;
        if windows::Win32::UI::HiDpi::GetDpiForMonitor(
            mon,
            windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dx,
            &mut dy,
        )
        .is_ok()
        {
            return dx;
        }
        96
    }
}

/// 鼠标所在显示器的缩放比例。
pub fn dpi_scale_at_cursor() -> f32 {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        dpi_at_point(pt.x, pt.y) as f32 / 96.0
    }
}

/// 由客户区尺寸推算窗口外框尺寸（含标题栏）。
#[allow(dead_code)]
pub fn outer_size(
    cw: i32,
    ch: i32,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    ex: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
) -> (i32, i32) {
    unsafe {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        let dpi = dpi_scale_at_cursor() * 96.0;
        let _ =
            windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, style, false, ex, dpi as u32);
        (r.right - r.left, r.bottom - r.top)
    }
}

/// 为无边框弹窗启用 Windows 11 原生圆角与阴影。
pub fn enable_rounded_window(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_ROUND,
    };
    use windows::Win32::UI::Controls::MARGINS;
    unsafe {
        let pref = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

/// 在当前进程仍持有前台权限时放行后续被启动或唤醒的进程切换前台窗口，避免新软件被旧窗口遮挡。
pub fn allow_foreground_handoff() {
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// 显示器信息。
#[derive(Clone, Copy, Debug)]
pub struct MonitorInfo {
    pub hmonitor: HMONITOR,
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
    pub dpi: u32,
}

impl MonitorInfo {
    pub fn width(&self) -> i32 {
        self.rect.right - self.rect.left
    }
    pub fn height(&self) -> i32 {
        self.rect.bottom - self.rect.top
    }
}

pub fn monitor_info(hmonitor: HMONITOR) -> Option<MonitorInfo> {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmonitor, &mut mi).as_bool() {
            return None;
        }
        let mut dx = 96u32;
        let mut dy = 96u32;
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(
            hmonitor,
            windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dx,
            &mut dy,
        );
        Some(MonitorInfo {
            hmonitor,
            rect: mi.rcMonitor,
            work: mi.rcWork,
            primary: mi.dwFlags & 1 != 0,
            dpi: dx,
        })
    }
}

/// 枚举所有显示器（按设备名顺序）。
pub fn all_monitors() -> Vec<MonitorInfo> {
    let mut out: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let ctx = &mut out as *mut Vec<MonitorInfo> as *mut _;
        let _ = windows::Win32::Graphics::Gdi::EnumDisplayMonitors(
            None,
            None,
            Some(enum_cb),
            LPARAM(ctx as isize),
        );
    }
    out
}

unsafe extern "system" fn enum_cb(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let out = &mut *(data.0 as *mut Vec<MonitorInfo>);
    if let Some(m) = monitor_info(hmonitor) {
        out.push(m);
    }
    BOOL::from(true)
}

/// 主显示器。
pub fn primary_monitor() -> Option<MonitorInfo> {
    let h = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST) };
    monitor_info(h)
}

/// 窗口所在显示器。
pub fn monitor_of_window(hwnd: HWND) -> Option<MonitorInfo> {
    let h = unsafe { MonitorFromWindow(hwnd, MONITOR_FROM_FLAGS(0)) };
    monitor_info(h)
}

/// 鼠标所在显示器。
pub fn monitor_at_cursor() -> Option<MonitorInfo> {
    let mut pt = POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        monitor_info(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST))
    }
}

/// dp -> 像素。
#[inline]
pub fn dp(v: i32, dpi: u32) -> i32 {
    ((v as i64 * dpi as i64 + 48) / 96) as i32
}

#[inline]
pub fn scale(dpi: u32) -> f32 {
    dpi as f32 / 96.0
}

// ---------- lParam / wParam 拆分 ----------

pub fn loword(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}
pub fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
}
pub fn get_x_lparam(l: isize) -> i32 {
    (l & 0xFFFF) as u16 as i16 as i32
}
pub fn get_y_lparam(l: isize) -> i32 {
    ((l >> 16) & 0xFFFF) as u16 as i16 as i32
}
pub fn get_wheel_delta(w: usize) -> i16 {
    hiword(w) as i16
}

/// 判断屏幕或客户区坐标点是否落在半开矩形 `[left, right) × [top, bottom)` 内。
#[inline]
pub fn rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 读取窗口在屏幕坐标系中的外框矩形（句柄无效或查询失败时返回 None）。
pub fn window_rect(hwnd: HWND) -> Option<RECT> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut r = RECT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r).ok()? };
    Some(r)
}

/// 找出当前 Z 序最上层的可见普通应用窗口。
pub fn topmost_visible_app_window() -> Option<HWND> {
    unsafe extern "system" fn scan(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let slot = lparam.0 as *mut Option<HWND>;
        if crate::monitor::is_restorable_app_window(hwnd) {
            unsafe { *slot = Some(hwnd) };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found: Option<HWND> = None;
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(scan),
            LPARAM(&mut found as *mut Option<HWND> as isize),
        );
    }
    found
}

/// 使用带超时的空消息判断目标是否仍能处理跨线程请求。
pub fn window_responsive(hwnd: HWND, timeout_ms: u32) -> bool {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::*;
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        if GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() {
            return true;
        }
        let mut result = 0usize;
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut result),
        )
        .0 != 0
    }
}

/// 请求 Windows 将焦点交给目标窗口，由系统处理跨线程激活及输入队列。
pub fn bring_to_front(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        IsWindow(hwnd).as_bool()
            && (GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd).as_bool())
    }
}

/// 仅当临时窗口仍在前台时才归还焦点，保留用户随后选中的窗口。
pub fn restore_foreground_if_owned(popup: HWND, prev_fg: HWND) {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::*;
        if popup.0.is_null() || prev_fg.0.is_null() || prev_fg == popup {
            return;
        }
        if GetForegroundWindow() == popup
            && IsWindow(prev_fg).as_bool()
            && IsWindowVisible(prev_fg).as_bool()
            && !IsIconic(prev_fg).as_bool()
        {
            let _ = SetForegroundWindow(prev_fg);
        }
    }
}

/// “此电脑”有独立的开窗命令，显式选用 Folder 类才能遵循默认文件管理器的开窗注册。
pub fn open_folder_window(target: &str) {
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_CLASSNAME, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    allow_foreground_handoff();
    let file = wide(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_CLASSNAME | SEE_MASK_FLAG_NO_UI,
        lpClass: w!("Folder"),
        lpVerb: w!("opennewwindow"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // 处理程序不支持单独开窗时，仍由系统按普通打开方式分派。
    if unsafe { ShellExecuteExW(&mut info) }.is_err() {
        let _ = open_shell_path("open", target, None);
    }
}

/// 通过 Windows Shell 打开文件、目录、虚拟位置或协议。
pub fn open_shell_path(verb: &str, file: &str, params: Option<&str>) -> bool {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    allow_foreground_handoff();
    unsafe {
        let wv = wide(verb);
        let wf = wide(file);
        let wp = params.map(wide);
        let r = ShellExecuteW(
            None,
            PCWSTR(wv.as_ptr()),
            PCWSTR(wf.as_ptr()),
            wp.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        r.0 as isize > 32
    }
}

/// 打开文件选择对话框（支持多选），返回所选路径；用户取消时为空。
pub fn pick_files(owner: HWND, filter: &str, title: &str) -> Vec<PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buf = vec![0u16; 16384];
    let title = wide(title);
    let wfilter: Vec<u16> = format!("{filter}\0\0").encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(wfilter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY,
        ..Default::default()
    };
    unsafe {
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return Vec::new();
        }
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    for i in 0..buf.len() {
        if buf[i] == 0 {
            if i == start {
                break;
            }
            parts.push(from_wide(&buf[start..i]));
            start = i + 1;
        }
    }
    match parts.len() {
        0 => Vec::new(),
        1 => vec![PathBuf::from(&parts[0])],
        _ => {
            let dir = PathBuf::from(&parts[0]);
            parts[1..].iter().map(|name| dir.join(name)).collect()
        }
    }
}

/// 打开多文件选择对话框，返回选中的 `.exe` / `.lnk` 路径列表。
pub fn pick_app_files(owner: HWND) -> Vec<PathBuf> {
    pick_files(owner, "程序 (*.exe;*.lnk)\0*.exe;*.lnk\0所有文件 (*.*)\0*.*", "选择要添加的程序")
}

/// 远控按进程文件名识别，不接收快捷方式名。
pub fn pick_remote_files(owner: HWND) -> Vec<PathBuf> {
    pick_files(owner, "程序 (*.exe)\0*.exe", "选择远程控制客户端")
}

/// 稳定的 FNV-1a 64 位哈希。
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 查询 Windows 系统浅/深色主题设置（优先 AppsUseLightTheme，缺失时回退 SystemUsesLightTheme）。
pub fn system_theme_dark() -> Option<bool> {
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, REG_VALUE_TYPE,
    };
    for value_name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
        let mut data = 0u32;
        let mut size = 4u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                value_name,
                RRF_RT_REG_DWORD,
                Some(&mut REG_VALUE_TYPE(0)),
                Some(&mut data as *mut u32 as *mut _),
                Some(&mut size),
            )
        };
        if r.is_ok() {
            return Some(data == 0);
        }
    }
    None
}

/// 系统深色模式（AppsUseLightTheme=0 即深色）。
pub fn system_uses_dark_theme() -> bool {
    system_theme_dark().unwrap_or(false)
}

/// 等待指定进程退出；若进程已退出或句柄不可打开则直接视为已退出。
pub fn wait_process(pid: u32, timeout: std::time::Duration) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, BOOL::from(false), pid) else {
            return true;
        };
        let ok = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32)
            == WAIT_OBJECT_0;
        let _ = CloseHandle(h);
        ok
    }
}

/// 重启切换权限时等待旧进程退出，避免单实例互斥锁竞态拦截新实例。
pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    let _ = wait_process(pid, std::time::Duration::from_millis(u64::from(timeout_ms)));
}

/// 检测当前进程是否处于管理员（高完整性级别）权限。
pub fn is_process_elevated() -> bool {
    use std::sync::OnceLock;
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        ok && elev.TokenIsElevated != 0
    })
}

/// 获取当前进程令牌对应的用户 SID 字符串（例如 `S-1-5-21-...`）。
pub fn current_user_sid() -> Option<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return None;
        }
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut need);
        if need == 0 {
            let _ = CloseHandle(tok);
            return None;
        }
        let mut buf = vec![0u8; need as usize];
        let ok = GetTokenInformation(
            tok,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            need,
            &mut need,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return None;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_pwstr = PWSTR::null();
        if ConvertSidToStringSidW(tu.User.Sid, &mut sid_pwstr).is_err() || sid_pwstr.0.is_null() {
            return None;
        }
        let sid = sid_pwstr.to_string().ok();
        let _ = LocalFree(HLOCAL(sid_pwstr.0 as *mut _));
        sid
    }
}

/// 当程序以管理员权限运行时，放行低权限进程（如资源管理器、Quicker）发来的指定窗口消息。
pub fn allow_uipi_messages(hwnd: HWND, msgs: &[u32]) {
    use windows::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW};

    if !is_process_elevated() || hwnd.is_invalid() {
        return;
    }
    unsafe {
        for &msg in msgs {
            if msg != 0 {
                let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
            }
        }
    }
}

/// 经由当前桌面 Explorer 进程启动目标程序，使已提权的 DockLaunchpad 仍能以普通权限打开应用或重启自身。
pub fn shell_execute_unelevated(
    file: &str,
    args: Option<&str>,
    dir: Option<&str>,
    verb: Option<&str>,
    show: i32,
) -> Result<(), String> {
    use windows::core::{Interface, BSTR, VARIANT};
    use windows::Win32::System::Com::{
        CoAllowSetForegroundWindow, CoCreateInstance, CoInitializeEx, CoUninitialize,
        IServiceProvider, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, IDispatch,
    };
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows,
        ShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    };

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let need_uninit = hr.is_ok();
        let res = (|| -> windows::core::Result<()> {
            let shell_windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            // 0 = CSIDL_DESKTOP，定位桌面 Shell 视图以便沿用 Explorer 的普通用户令牌
            let vt_loc = VARIANT::from(0i32);
            let vt_empty = VARIANT::default();
            let mut hwnd = 0i32;
            let disp = shell_windows.FindWindowSW(
                &vt_loc,
                &vt_empty,
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            let sp: IServiceProvider = disp.cast()?;
            let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
            let view: IShellView = browser.QueryActiveShellView()?;
            let bg: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
            let folder_view: IShellFolderViewDual = bg.cast()?;
            let app_disp = folder_view.Application()?;
            let shell_dispatch: IShellDispatch2 = app_disp.cast()?;
            // 通过 COM 代理向 Explorer 传递前台激活权限，避免拉起的程序被原窗口压在底层
            let _ = CoAllowSetForegroundWindow(&shell_dispatch, None);
            shell_dispatch.ShellExecute(
                &BSTR::from(file),
                &VARIANT::from(args.unwrap_or("")),
                &VARIANT::from(dir.unwrap_or("")),
                &VARIANT::from(verb.unwrap_or("")),
                &VARIANT::from(show),
            )
        })();
        if need_uninit {
            CoUninitialize();
        }
        res.map_err(error_string)
    }
}

/// 通过 UAC 请求以管理员身份重新启动当前程序。
pub fn relaunch_elevated(args: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = exe_path();
    let dir = exe.parent().map(|p| p.to_path_buf());
    let w_exe = wide(&exe);
    let w_args = wide(args);
    let w_dir = dir.as_ref().map(wide);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NO_CONSOLE,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(w_exe.as_ptr()),
        lpParameters: if args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(w_args.as_ptr())
        },
        lpDirectory: w_dir
            .as_ref()
            .map(|d| PCWSTR(d.as_ptr()))
            .unwrap_or(PCWSTR::null()),
        nShow: SW_SHOWNORMAL.0 as i32,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut sei).is_ok() {
            return Ok(());
        }
        let err = GetLastError();
        if err == ERROR_CANCELLED {
            Err("已取消管理员权限授权".into())
        } else {
            Err(error_text(err.0))
        }
    }
}

/// 从管理员进程降权以普通用户权限重新启动当前程序。
pub fn relaunch_unelevated(args: &str) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = exe_path();
    let exe_str = exe.to_string_lossy().into_owned();
    let dir_str = exe.parent().map(|p| p.to_string_lossy().into_owned());
    shell_execute_unelevated(
        &exe_str,
        (!args.is_empty()).then_some(args),
        dir_str.as_deref(),
        None,
        SW_SHOWNORMAL.0,
    )
}

/// 确保当前线程已初始化 COM，并在离开作用域时按需释放。
pub struct ComGuard(bool);

impl ComGuard {
    pub fn enter() -> Self {
        use windows::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// 快捷方式解析结果（目标路径与参数）。
#[derive(Clone, Debug, Default)]
pub struct LnkInfo {
    pub target: String,
    pub args: String,
}

/// 展开 `%ProgramFiles%` 等环境变量。
pub fn expand_env(s: &str) -> String {
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    if !s.contains('%') {
        return s.to_string();
    }
    unsafe {
        let w = wide(s);
        let mut buf = vec![0u16; 1024];
        let n = ExpandEnvironmentStringsW(PCWSTR(w.as_ptr()), Some(&mut buf));
        if n == 0 || n as usize > buf.len() {
            return s.to_string();
        }
        from_wide(&buf)
    }
}

/// 读取 `.lnk` 快捷方式的目标路径与参数（不解析网络路径）。
pub fn read_lnk(path: &Path) -> Option<LnkInfo> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};
    let _com = ComGuard::enter();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        if pf.Load(PCWSTR(wide(path).as_ptr()), STGM_READ).is_err() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let target = if link
            .GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .is_ok()
        {
            expand_env(from_wide(&buf).trim())
        } else {
            String::new()
        };
        let mut abuf = [0u16; 1024];
        let args = if link.GetArguments(&mut abuf).is_ok() {
            from_wide(&abuf).trim().to_string()
        } else {
            String::new()
        };
        Some(LnkInfo { target, args })
    }
}

/// 通过 Win32 目录项读取文件/目录在磁盘上的真实大小写名称。
pub fn real_file_name(path: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    let s = path.as_os_str();
    if s.is_empty() {
        return None;
    }
    let w = wide(s);
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe { FindFirstFileW(PCWSTR(w.as_ptr()), &mut data) }.ok()?;
    unsafe {
        let _ = FindClose(handle);
    }
    let name = from_wide(&data.cFileName);
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name)
    }
}

/// 逐级还原本地路径在磁盘上的真实大小写（保留目录连接点前缀，不引入 `\\?\`）。
pub fn real_path_case(path: &str) -> String {
    use std::path::Component;
    let p = Path::new(path);
    if !p.exists() {
        return path.to_string();
    }
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => {
                if matches!(pre.kind(), std::path::Prefix::Disk(_)) {
                    let s = pre.as_os_str().to_string_lossy();
                    out.push(s.to_ascii_uppercase());
                } else {
                    out.push(pre.as_os_str());
                }
            }
            Component::RootDir => {
                out.push(comp.as_os_str());
            }
            Component::Normal(part) => {
                let next = out.join(part);
                if let Some(real) = real_file_name(&next) {
                    out.push(real);
                } else {
                    out.push(part);
                }
            }
            _ => out.push(comp.as_os_str()),
        }
    }
    let s = out.to_string_lossy().to_string();
    if s.is_empty() {
        path.to_string()
    } else {
        s
    }
}

/// 判断文本中是否包含中文（CJK 统一汉字）字符。
pub fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{F900}'..='\u{FAFF}').contains(&c)
    })
}

/// 判断文本是否为纯 ASCII 且所有英文字母均是小写。
pub fn is_all_lowercase_ascii(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty()
        && trimmed.is_ascii()
        && trimmed.chars().any(|c| c.is_ascii_lowercase())
        && !trimmed.chars().any(|c| c.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_foreground_handles_null_and_self_safely() {
        restore_foreground_if_owned(HWND::default(), HWND::default());
        let pseudo = HWND(0x1234isize as *mut _);
        restore_foreground_if_owned(pseudo, HWND::default());
        restore_foreground_if_owned(pseudo, pseudo);
    }

    #[test]
    fn window_probe_never_blocks_on_invalid_handles() {
        assert!(!window_responsive(HWND::default(), 80));
        assert!(!window_responsive(HWND(0x1234isize as *mut _), 80));
        assert!(!bring_to_front(HWND::default()));
        assert!(!bring_to_front(HWND(0x1234isize as *mut _)));
    }

    #[test]
    fn own_window_counts_as_responsive() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe extern "system" fn probe_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        let class = wide_static("DockLaunchpadProbeTest");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(probe_wndproc),
            hInstance: hinstance(),
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND::default(),
                None,
                hinstance(),
                None,
            )
            .unwrap_or_default();
            if !hwnd.0.is_null() {
                assert!(window_responsive(hwnd, 80));
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    #[test]
    fn wait_process_zero_pid_returns_immediately() {
        assert!(wait_process(0, std::time::Duration::from_millis(10)));
    }

    #[test]
    fn data_dir_uses_docklaunchpad_folder() {
        assert!(data_dir().ends_with("DockLaunchpad"));
    }
}

#[cfg(test)]
pub static FOREGROUND_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
