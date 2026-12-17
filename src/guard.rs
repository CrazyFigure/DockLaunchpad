//! 极简 Watchdog 守护进程（`--guard --parent-pid <pid>`）。
//!
//! 只链接最小 kernel32/user32：不初始化 COM/GDI/WIC/Shell。持有主进程句柄
//! `WaitForSingleObject`，监听 UI 心跳（命名自动重置事件）与紧急恢复快捷键。
//! 正常路径零干预；仅在主进程崩溃、强杀、卡死超时或触发紧急快捷键时，
//! 立即读取恢复记录还原 Windows 任务栏与工作区。

use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HANDLE, HWND, LPARAM, LRESULT, WAIT_EVENT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, SYNCHRONIZATION_ACCESS_RIGHTS,
    PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Store;
use crate::hotkey::{self, HotkeySpec};
use crate::taskbar::{RecoveryRecord, WM_APP_TASKBAR_RESHOW};

/// EVENT_SYNCHRONIZE（0x00100000）：等待事件 signaling 的访问权。
const EVENT_SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

pub const HEARTBEAT_TIMEOUT_MS: u32 = 10_000;
/// 只有心跳超时允许主程序自行重建守护。恢复是否已经完成不改变触发原因。
pub const HANG_EXIT: i32 = 0x444c01;
const HOTKEY_ID: i32 = 7101;

pub fn heartbeat_event_name(pid: u32) -> String {
    format!("Local\\DockLaunchpad-Heartbeat-{pid}")
}

pub struct Heartbeat {
    event: HANDLE,
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        if !self.event.is_invalid() && !self.event.0.is_null() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.event);
            }
        }
    }
}

impl Heartbeat {
    /// UI 线程持有命名事件，仅在处理消息时发送心跳。
    pub fn create(pid: u32) -> Option<Self> {
        let name = crate::win32::wide(heartbeat_event_name(pid));
        unsafe {
            let event = CreateEventW(None, false, true, windows::core::PCWSTR(name.as_ptr())).ok()?;
            Some(Self { event })
        }
    }

    pub fn signal(&self) {
        unsafe {
            let _ = windows::Win32::System::Threading::SetEvent(self.event);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    /// 主进程正常退出（恢复记录已被主进程清除）
    CleanExit,
    /// 主进程已正常退出，Explorer 的恢复操作尚未完成。
    PendingRestore,
    /// 主进程异常退出
    Crash,
    /// 心跳超时
    Hang,
    /// 用户触发紧急恢复快捷键
    Hotkey,
}

/// 任务栏残留记录也可能是正常退出时的主动交接。卡死和紧急热键仍独立处理。
fn exit_reason(pending: Option<bool>, has_promotions: bool) -> Reason {
    match pending {
        Some(true) => Reason::PendingRestore,
        Some(false) => Reason::Crash,
        None if has_promotions => Reason::Crash,
        None => Reason::CleanExit,
    }
}

/// 区分守护主动交接和手动恢复、异常退出，避免普通错误码触发自动隐藏。
fn recovery_exit(reason: Reason, restored: bool) -> i32 {
    if reason == Reason::Hang { HANG_EXIT } else { i32::from(!restored) }
}

struct GuardCtx {
    reason: Option<Reason>,
}

/// 守护进程主循环。返回进程退出码。
pub fn run(parent_pid: u32, hotkey: Option<HotkeySpec>) -> i32 {
    crate::log::init(&crate::win32::data_dir(), "guard");
    let store = Store::open();
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) else {
            crate::touchpad::recover(Some(parent_pid));
            // 主进程已不存在：仅在恢复记录确属该父进程时修复后退出，避免误清重启后的新实例记录。
            if let Some(rec) = RecoveryRecord::load(&store).filter(|rec| rec.main_pid == parent_pid) {
                if rec.restore() {
                    RecoveryRecord::clear(&store);
                }
            }
            crate::topbar::tray_registry::recover_promotions_for_pid(&store, parent_pid);
            return 0;
        };
        // 等待主进程创建心跳事件（最多 3 秒）
        let name = crate::win32::wide(heartbeat_event_name(parent_pid));
        let mut heartbeat: Option<HANDLE> = None;
        for _ in 0..30 {
            if let Ok(h) = OpenEventW(EVENT_SYNCHRONIZE, BOOL::from(false), windows::core::PCWSTR(name.as_ptr())) {
                heartbeat = Some(h);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let hinst = crate::win32::hinstance();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(guard_wnd_proc),
            hInstance: hinst,
            lpszClassName: w!("DockLaunchpadGuard"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("DockLaunchpadGuard"),
            w!("DockLaunchpadGuard"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        let ctx = Box::new(GuardCtx { reason: None });
        let ctx_ptr = Box::into_raw(ctx) as isize;
        let mut awaiting_beat = false;
        if !hwnd.is_invalid() {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr);
            // 重新接管时必须等心跳和已配置的紧急快捷键都就绪，不能只看窗口是否创建。
            awaiting_beat = hotkey.is_none_or(|spec| hotkey::register(hwnd, HOTKEY_ID, spec));
        }

        let mut last_beat = std::time::Instant::now();
        let reason = loop {
            let handles: Vec<HANDLE> = {
                let mut v = vec![proc];
                if let Some(h) = heartbeat {
                    v.push(h);
                }
                v
            };
            let r = MsgWaitForMultipleObjects(Some(&handles), false, 250, QS_ALLINPUT);
            // 先把窗口消息（含热键）处理掉
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
            let fired = (*(ctx_ptr as *mut GuardCtx)).reason;
            if fired == Some(Reason::Hotkey) {
                break Reason::Hotkey;
            }
            if r == WAIT_OBJECT_0 {
                let pending = RecoveryRecord::load(&store).filter(|rec| rec.main_pid == parent_pid)
                    .map(|rec| rec.exit_restore_pending);
                break exit_reason(pending, crate::topbar::tray_registry::has_promotion_recovery_for_pid(&store, parent_pid));
            }
            if heartbeat.is_some() && r == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                // 心跳到达，重置计时
                if awaiting_beat {
                    awaiting_beat = SetWindowTextW(hwnd, w!("DockLaunchpadGuardReady")).is_err();
                }
                last_beat = std::time::Instant::now();
                continue;
            }
            if last_beat.elapsed() > Duration::from_millis(HEARTBEAT_TIMEOUT_MS as u64) {
                crate::log::log(&format!("guard: 主进程 {parent_pid} 心跳超时，间隔 {}ms", last_beat.elapsed().as_millis()));
                break Reason::Hang;
            }
        };
        // 已进入恢复流程的窗口即使仍在显示提示，也不能再通过主程序的握手。
        let _ = SetWindowTextW(hwnd, w!("DockLaunchpadGuardStopping"));
        // 即使任务栏没有恢复记录，触控板仍可能处于接管状态。
        crate::touchpad::recover(Some(parent_pid));
        match reason {
            Reason::CleanExit => 0,
            Reason::PendingRestore | Reason::Crash | Reason::Hang | Reason::Hotkey => {
                crate::topbar::tray_registry::recover_promotions_for_pid(&store, parent_pid);
                let rec = RecoveryRecord::load(&store).filter(|rec| rec.main_pid == parent_pid);
                match rec {
                    Some(mut rec) => {
                        if reason != Reason::PendingRestore {
                            rec.abnormal_pause = true;
                            rec.save(&store);
                        }
                        if !rec.restore() {
                            crate::log::log("guard: Windows 任务栏尚未完成恢复，保留记录");
                            return recovery_exit(reason, false);
                        }
                        // 恢复耗时期间可能已有新实例接管，不能清除新会话的记录。
                        if reason == Reason::PendingRestore && !rec.abnormal_pause
                            && RecoveryRecord::load(&store).is_some_and(|current| current.session_id == rec.session_id)
                        {
                            RecoveryRecord::clear(&store);
                        }
                        crate::log::log(&format!("guard: 触发任务栏恢复 ({reason:?})"));
                        // 超时后必须立即退出交接，模态提示会让已恢复的主程序一直等不到退出信号。
                        if reason == Reason::Hotkey {
                            notify("已按紧急恢复快捷键恢复 Windows 任务栏。");
                        }
                        recovery_exit(reason, true)
                    }
                    // 未隐藏任务栏时也要恢复守护能力，例如触控板接管。
                    None => recovery_exit(reason, true),
                }
            }
        }
    }
}

fn notify(text: &str) {
    let m = crate::win32::wide(text);
    unsafe {
        let _ = MessageBoxW(
            None,
            windows::core::PCWSTR(m.as_ptr()),
            w!("DockLaunchpad 守护进程"),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

unsafe extern "system" fn guard_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY && wparam.0 as i32 == HOTKEY_ID {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr != 0 {
            (*(ptr as *mut GuardCtx)).reason = Some(Reason::Hotkey);
        }
        return LRESULT(0);
    }
    if msg == WM_APP_TASKBAR_RESHOW {
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod exit_tests {
    use super::*;

    #[test]
    fn only_heartbeat_timeout_allows_rearming() {
        for restored in [false, true] {
            assert_eq!(recovery_exit(Reason::Hang, restored), HANG_EXIT);
            for reason in [Reason::Hotkey, Reason::PendingRestore, Reason::Crash, Reason::CleanExit] {
                assert_ne!(recovery_exit(reason, restored), HANG_EXIT);
            }
        }
    }

    #[test]
    fn normal_restore_handoff_does_not_trigger_crash_pause() {
        assert_eq!(exit_reason(Some(true), false), Reason::PendingRestore);
        assert_eq!(exit_reason(Some(true), true), Reason::PendingRestore);
        assert_eq!(exit_reason(Some(false), false), Reason::Crash);
        assert_eq!(exit_reason(None, true), Reason::Crash);
        assert_eq!(exit_reason(None, false), Reason::CleanExit);
    }
}
