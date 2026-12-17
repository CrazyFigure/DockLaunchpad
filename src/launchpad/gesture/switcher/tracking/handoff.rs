//! 窗口还原是异步的，前台、最小化标记和画面就绪可能分别出现在不同帧。
use super::*;
use crate::dock::items::window_is_active;

#[derive(Default)]
struct Stable {
    since: Option<Instant>,
    frames: u32,
}

impl Stable {
    /// 连续就绪后才开始计算保护期。途中回到原应用、短暂失焦或窗口再次收起都要重算。
    fn update(&mut self, now: Instant, ready: bool, hold: Duration) -> bool {
        if !ready {
            *self = Self::default();
            return false;
        }
        let first = *self.since.get_or_insert(now);
        self.frames += 1;
        self.frames >= 2 && now.duration_since(first) >= hold
    }
}

/// 普通切换只等待前台和合成器同步。还原时另等应用处理完激活消息及系统过渡。
/// 显式切走、关闭窗口时立即让出画面；无响应时有界退出，不阻塞输入线程。
pub(super) unsafe fn wait(
    target: HWND,
    previous: HWND,
    screen: isize,
    restoring: bool,
    queued: impl Fn() -> bool,
) -> bool {
    let start = Instant::now();
    let limit = Duration::from_millis(if restoring { 1200 } else { 350 });
    let mut stable = Stable::default();
    let mut requested = false;
    while start.elapsed() < limit && IsWindow(target).as_bool() {
        let fg = GetForegroundWindow();
        let iconic = IsIconic(target).as_bool();
        let active = window_is_active(target, fg);
        if !active && !fg.is_invalid() && fg != previous && GetAncestor(fg, GA_ROOTOWNER) != target
        {
            return false;
        }
        if !iconic && IsWindowVisible(target).as_bool() && fg == previous && !requested {
            requested = true;
            activate_visible(target, previous, true);
            continue;
        }
        let ready = active
            && IsWindowVisible(target).as_bool()
            && on_screen(target, screen)
            && !monitor::window_cloaked(target)
            && (!restoring || win32::window_responsive(target, 20));
        let hold = if restoring {
            Duration::from_millis(if queued() { 180 } else { 240 })
        } else {
            Duration::ZERO
        };
        if stable.update(Instant::now(), ready, hold) {
            return true;
        }
        if !ready || DwmFlush().is_err() {
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    window_is_active(target, GetForegroundWindow()) && on_screen(target, screen)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 让目标窗口所属线程延迟处理异步还原，覆盖原先 300ms 超时后露出旧页的情况。
    #[test]
    #[ignore]
    fn native_waits_through_delayed_restore() {
        use windows::Win32::Graphics::Gdi::*;
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let mon = win32::primary_monitor().unwrap();
            let screen = mon.hmonitor.0 as isize;
            let initial = GetForegroundWindow();
            let r = RECT {
                left: mon.work.left + 80,
                top: mon.work.top + 80,
                right: mon.work.left + 480,
                bottom: mon.work.top + 380,
            };
            let make = |style| {
                Host(
                    CreateWindowExW(
                        WS_EX_APPWINDOW,
                        w!("STATIC"),
                        None,
                        WS_POPUP | WINDOW_STYLE(style),
                        r.left,
                        r.top,
                        400,
                        300,
                        None,
                        None,
                        win32::hinstance(),
                        None,
                    )
                    .unwrap(),
                )
            };
            let target = make(6);
            let old = make(4);
            let sample = || {
                let dc = GetDC(None);
                let value = GetPixel(dc, r.left + 200, r.top + 150).0;
                ReleaseDC(None, dc);
                value
            };
            let _ = ShowWindow(target.0, SW_SHOW);
            // 单独运行时先确保白窗已在前台完成绘制，避免最小化缓存到其他应用的画面。
            activate_visible(target.0, initial, true);
            let _ = UpdateWindow(target.0);
            let deadline = Instant::now() + Duration::from_secs(2);
            while sample() != 0xffffff && Instant::now() < deadline {
                DwmFlush().unwrap();
            }
            assert_eq!(GetForegroundWindow(), target.0);
            assert_eq!(sample(), 0xffffff);
            let _ = ShowWindow(target.0, SW_MINIMIZE);
            let _ = ShowWindow(old.0, SW_SHOW);
            let _ = UpdateWindow(old.0);
            activate_visible(old.0, GetForegroundWindow(), true);
            assert_eq!(GetForegroundWindow(), old.0);
            let slide = Slide::new(old.0, target.0).unwrap();
            assert!(slide.present(true, 1.0));
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
            let cover = backdrop::Backdrop::capture(r).unwrap();
            drop(slide);
            let dest = target.0 .0 as isize;
            let previous = GetForegroundWindow().0 as isize;
            let (send, recv) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let target = HWND(dest as *mut _);
                assert!(ShowWindowAsync(target, SW_RESTORE).as_bool());
                send.send(()).unwrap();
                wait(target, HWND(previous as *mut _), screen, true, || false)
            });
            recv.recv_timeout(Duration::from_secs(2)).unwrap();
            std::thread::sleep(Duration::from_millis(410));
            let delayed = !worker.is_finished();
            let mut colors = vec![sample()];
            while !worker.is_finished() {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
                colors.push(sample());
                std::thread::sleep(Duration::from_millis(12));
            }
            let activated = worker.join().unwrap();
            drop(cover);
            DwmFlush().unwrap();
            let _ = SetForegroundWindow(initial);
            assert!(delayed && activated);
            assert!(
                colors.len() > 3 && colors.iter().all(|c| *c == 0xffffff),
                "{colors:?}"
            );
        }
    }

    #[test]
    fn delayed_restore_needs_stable_frames_after_focus_returns() {
        let t = Instant::now();
        let mut state = Stable::default();
        let mut check = |ms, ready| {
            state.update(
                t + Duration::from_millis(ms),
                ready,
                Duration::from_millis(240),
            )
        };
        assert!(!check(0, false));
        assert!(!check(320, true));
        assert!(!check(350, false));
        assert!(!check(460, true));
        assert!(!check(680, true));
        assert!(check(700, true));
    }
    #[test]
    fn visible_switch_does_not_wait_for_restore_delay() {
        let mut state = Stable::default();
        let t = Instant::now();
        assert!(!state.update(t, true, Duration::ZERO));
        assert!(state.update(t + Duration::from_millis(16), true, Duration::ZERO));
    }
}
