//! 每块屏幕的普通窗口共享一个桌面，最大化和全屏窗口按窗口身份独立切换。
#[cfg(test)]
use super::SwipeSeries;
use super::{on_screen, Candidates};
use crate::{monitor, taskbar::window_pid, win32::MonitorInfo};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 空句柄仅表示逻辑桌面，不传给窗口激活或最小化接口。
const DESKTOP: HWND = HWND(std::ptr::null_mut());

pub(super) struct Scan {
    mon: MonitorInfo,
    windows: Vec<(HWND, bool)>,
}

/// 启动时已经最小化的窗口没有历史记录，尝试读取系统的最大化还原标志和全屏还原范围。
pub(super) unsafe fn expanded(hwnd: HWND, mon: MonitorInfo) -> bool {
    if !IsIconic(hwnd).as_bool() {
        return monitor::expanded_window(hwnd, mon);
    }
    if monitor::expanded_source_offset(hwnd).is_some() {
        return true;
    }
    let mut p = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if GetWindowPlacement(hwnd, &mut p).is_err() {
        return false;
    }
    let r = p.rcNormalPosition;
    p.flags.contains(WPF_RESTORETOMAXIMIZED)
        || (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0 == 0
            && r.right - r.left == mon.width()
            && r.bottom - r.top == mon.height())
}

/// 保留本屏 Z 序，同一程序的多个最大化窗口不合并。
unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    let scan = &mut *(data.0 as *mut Scan);
    if IsWindowVisible(hwnd).as_bool() && on_screen(hwnd, scan.mon.hmonitor.0 as isize) {
        let large = expanded(hwnd, scan.mon);
        if monitor::is_space_window(hwnd, large) {
            scan.windows.push((hwnd, large));
        }
    }
    true.into()
}

/// 将所有普通窗口的最近使用时间归入桌面。没有普通窗口也保留一个空桌面。
unsafe fn candidates(
    scan: &Scan,
    owner: HWND,
) -> (Vec<(String, HWND)>, HWND, Vec<(HWND, Instant)>) {
    let mut items = HashMap::new();
    let mut entries = Vec::new();
    let mut active = None;
    for &(hwnd, large) in &scan.windows {
        let key = (hwnd.0 as isize, window_pid(hwnd));
        let item = if large { hwnd } else { DESKTOP };
        // 异步收起窗口时 Windows 可能暂时保留原前台句柄，它只能作为下一次还原的目标。
        if !IsIconic(hwnd).as_bool() && (hwnd == owner || active.is_none()) {
            active = Some(item);
        }
        items.insert(key, item);
        if large {
            entries.push((format!("{}:{}", key.0, key.1), hwnd));
        }
    }
    entries.push(("desktop".into(), DESKTOP));
    (
        entries,
        active.unwrap_or(DESKTOP),
        super::foreground_visits(&items),
    )
}

/// 切到桌面仅收起本屏铺满的窗口。自底向上处理，避免依次激活中间窗口打乱最近使用顺序。
unsafe fn show_desktop(scan: &Scan, fg: HWND) {
    let owner = GetAncestor(fg, GA_ROOTOWNER);
    let screen = scan.mon.hmonitor.0 as isize;
    for &(hwnd, large) in scan.windows.iter().rev() {
        if large
            && hwnd != owner
            && on_screen(hwnd, screen)
            && !IsIconic(hwnd).as_bool()
            && monitor::expanded_window(hwnd, scan.mon)
        {
            let _ = ShowWindowAsync(hwnd, SW_SHOWMINNOACTIVE);
        }
    }
    // 激活本屏已有的普通窗口，不把原本最小化的普通窗口拉出来。
    if let Some(&(front, _)) = scan
        .windows
        .iter()
        .find(|&&(h, large)| !large && !IsIconic(h).as_bool())
    {
        if on_screen(front, screen) && GetForegroundWindow() == fg {
            super::activate_visible(front, fg, true);
        }
    }
    if scan.windows.contains(&(owner, true))
        && on_screen(owner, screen)
        && monitor::expanded_window(owner, scan.mon)
    {
        if GetForegroundWindow() == fg {
            crate::dock::items::minimize_window(owner);
        } else {
            let _ = ShowWindowAsync(owner, SW_SHOWMINNOACTIVE);
        }
    }
}

/// 选择阶段只读取窗口状态，保留桌面候选，松手确认后才允许收起窗口。
pub(super) unsafe fn scan(mon: MonitorInfo, fg: HWND) -> Option<Candidates> {
    let mut scan = Scan {
        mon,
        windows: Vec::new(),
    };
    EnumWindows(Some(collect), LPARAM(&mut scan as *mut _ as isize)).ok()?;
    let (entries, active, recent) = candidates(&scan, GetAncestor(fg, GA_ROOTOWNER));
    Some(Candidates {
        apps: entries,
        active,
        recent,
        desktop: Some(scan),
    })
}

/// 仅提交时执行，回拉取消不会改变桌面或焦点。
pub(super) unsafe fn commit_desktop(scan: Scan, fg: HWND, next: bool) {
    let mon = scan.mon;
    if GetForegroundWindow() == fg {
        // 收起窗口前保留本屏画面，避免最小化导致滑出的缩略图中途消失。
        // 常驻模式只截取中间工作区，其他模式让顶栏随旧页一起滑出。
        let owner = GetAncestor(fg, GA_ROOTOWNER);
        let source = scan.windows.contains(&(owner, true)).then_some(owner);
        let frame = super::backdrop::Backdrop::capture_app(
            windows::Win32::Foundation::RECT {
                top: if super::pages::fixed(mon.hmonitor.0 as isize) {
                    mon.work.top
                } else {
                    mon.rect.top
                },
                ..mon.work
            },
            source,
        );
        if GetForegroundWindow() != fg {
            return;
        }
        // 最小化前先接管托盘，避免新桌面出现时同时触发纵向上浮。
        let dock = frame
            .as_ref()
            .and_then(|_| super::pages::DockPage::request(mon, true, true));
        // 等待主线程绘制期间若用户切走，不再收起原来的窗口。
        if GetForegroundWindow() != fg {
            return;
        }
        show_desktop(&scan, fg);
        // 多个窗口异步收起时，系统可能短暂激活中间窗口。以收起完成为连滑计时起点，
        // 不将交接期间的系统事件当成手动切换。无响应窗口最多等待 150ms。
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline
            && scan
                .windows
                .iter()
                .any(|&(h, large)| large && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool())
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(frame) = frame {
            let bar = super::pages::handoff(true)
                .and_then(|(area, data)| super::backdrop::Backdrop::strip(area, &data));
            frame.reveal_desktop(next, bar, dock);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实顶层窗口会短暂占据屏幕，仅在交互桌面单独执行。
    #[test]
    #[ignore]
    fn native_group_maximized_fullscreen_and_desktop() {
        use windows::core::w;
        struct Fixture(Vec<HWND>);
        impl Drop for Fixture {
            fn drop(&mut self) {
                for &h in &self.0 {
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
            }
        }
        let _lock = crate::win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        let mon = crate::win32::primary_monitor().unwrap();
        let mut fixture = Fixture(Vec::new());
        unsafe {
            let mut create = |popup: bool| {
                let h = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    w!("STATIC"),
                    w!("横滑测试"),
                    if popup { WS_POPUP } else { WS_OVERLAPPEDWINDOW },
                    mon.rect.left,
                    mon.rect.top,
                    if popup { mon.width() } else { 480 },
                    if popup { mon.height() } else { 320 },
                    None,
                    None,
                    crate::win32::hinstance(),
                    None,
                )
                .unwrap();
                fixture.0.push(h);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let ordinary = create(false);
            let second = create(false);
            let first = create(false);
            let full = create(true);
            let _ = ShowWindow(first, SW_MAXIMIZE);
            let _ = ShowWindow(second, SW_MAXIMIZE);
            let _ = ShowWindow(second, SW_MINIMIZE);
            assert!(expanded(first, mon) && expanded(second, mon) && expanded(full, mon));
            assert!(!expanded(ordinary, mon));
            let scan = Scan {
                mon,
                windows: vec![
                    (ordinary, false),
                    (first, true),
                    (second, true),
                    (full, true),
                ],
            };
            let (entries, active, _) = candidates(&scan, second);
            // 最小化后仍被系统报告为前台的窗口不能成为当前项。
            assert_eq!(active, DESKTOP);
            assert_eq!(entries.len(), 4);
            assert_eq!(entries.iter().filter(|(_, h)| *h == DESKTOP).count(), 1);
            let _ = ShowWindow(second, SW_RESTORE);
            assert!(IsZoomed(second).as_bool());
            let _ = ShowWindow(second, SW_RESTORE);
            let _ = ShowWindow(second, SW_MINIMIZE);
            assert!(!expanded(second, mon));
        }
    }

    #[test]
    fn empty_desktop_is_not_a_switch_target_by_itself() {
        let entries = vec![("desktop".into(), DESKTOP)];
        let mut series = SwipeSeries::default();
        for next in [true, false] {
            assert_eq!(
                series.select(&entries, DESKTOP, &[], next, Instant::now()),
                None
            );
        }
    }
}
