//! 非常驻 Dock 随所属页面横移。主线程绘制一次，动画线程只更新副本的位置和裁剪。
use super::*;

struct Request {
    screen: isize,
    desktop: bool,
    captured: bool,
    reply: mpsc::Sender<(BarPixels, bool, bool)>,
}

static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

pub(in crate::launchpad::gesture::switcher) struct DockPage {
    outgoing: Option<Backdrop>,
    incoming: Option<Backdrop>,
}

impl DockPage {
    /// 桌面截图已包含滑出的 Dock 时不再叠加副本。智能隐藏的最大化页不带 Dock。
    pub(in crate::launchpad::gesture::switcher) unsafe fn request(
        mon: win32::MonitorInfo,
        desktop: bool,
        captured: bool,
    ) -> Option<Self> {
        let screen = mon.hmonitor.0 as isize;
        if fixed(screen) {
            return None;
        }
        let (reply, rx) = mpsc::channel();
        *REQUEST.lock().unwrap() = Some(Request {
            screen,
            desktop,
            captured,
            reply,
        });
        let result = post(RENDER_DOCK)
            .then(|| rx.recv_timeout(Duration::from_millis(40)).ok())
            .flatten();
        REQUEST.lock().unwrap().take();
        let ((area, pixels), outgoing, incoming) = result?;
        let layer = || Backdrop::dock(area, &pixels, mon.rect);
        Some(Self {
            outgoing: if outgoing { Some(layer()?) } else { None },
            incoming: if incoming { Some(layer()?) } else { None },
        })
    }

    /// 两个相邻的普通窗口都带 Dock 时，半程能同时看见两侧裁剪后的托盘。
    pub(in crate::launchpad::gesture::switcher) unsafe fn present(
        &self,
        dx: i32,
        old: i32,
    ) -> bool {
        self.outgoing
            .as_ref()
            .is_none_or(|d| d.present(old).is_ok())
            && self.incoming.as_ref().is_none_or(|d| d.present(dx).is_ok())
    }
}

/// 智能模式跟随普通桌面，自动隐藏仅移动手势开始时已经唤出的 Dock。
pub(crate) fn render_dock(app: &mut App) {
    let Some(Request {
        screen,
        desktop,
        captured,
        reply,
    }) = REQUEST.lock().unwrap().take()
    else {
        return;
    };
    if ACTIVE.load(Ordering::Acquire) != screen
        || fixed(screen)
        || !app.dock_visible
        || !app.config.dock.enabled
    {
        return;
    }
    let Some(i) = app
        .docks
        .iter()
        .position(|d| d.monitor.hmonitor.0 as isize == screen)
    else {
        return;
    };
    let dock = &mut app.docks[i];
    let visible = dock.window_visible && dock.show_t > 0.0;
    let incoming = desktop && app.config.dock.hide_mode == "smart_maximized";
    if !visible && !incoming && !dock.swipe_hidden {
        return;
    }
    dock.swipe_hidden = true;
    if visible {
        unsafe {
            let _ = ShowWindow(dock.hwnd_overlay, SW_HIDE);
        }
        dock.window_visible = false;
    }
    let outgoing = visible && !captured;
    if !outgoing && !incoming {
        return;
    }
    if !visible {
        // 仍有旧页遮罩时不能从屏幕取色，液态玻璃先使用本屏壁纸。
        dock.show_t = 1.0;
        dock.dirty = true;
        if app.config.appearance.dock_material == "liquid_glass" {
            let strip =
                color_sync::dock_wallpaper_glass_strip(dock.monitor.rect, dock.glass_zone_rect());
            dock.apply_glass_strip(Some(strip), &app.config.appearance);
        }
        app.render_dock(i);
    }
    let dock = &app.docks[i];
    let (w, h) = dock.win_size;
    let target = &dock.target;
    if w <= 0 || h <= 0 || target.ptr.is_null() || target.w < w || target.h < h {
        return;
    }
    // DIB 可复用更大的容量，行跨度不一定等于当前窗口宽度。
    let mut pixels = Vec::with_capacity((w * h) as usize);
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        for y in 0..h {
            let row = target.ptr.cast::<u32>().add((y * target.w) as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(row, w as usize));
        }
    }
    let _ = reply.send(((dock.win_rect, pixels), outgoing, incoming));
}

/// 成功、取消和失焦均按最终桌面状态恢复。连划时按消息顺序先恢复上一页，避免下一页截到空白。
pub(crate) fn restore_docks(app: &mut App) {
    for i in 0..app.docks.len() {
        if !app.docks[i].swipe_hidden {
            continue;
        }
        let (want, hidden) = app.dock_state(i);
        let dock = &mut app.docks[i];
        dock.swipe_hidden = false;
        dock.set_want_visible(want);
        dock.update_trigger(hidden);
        dock.show_t = if want { 1.0 } else { 0.0 };
        dock.dirty = true;
        if want {
            app.render_dock(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实分层窗口检查双向位移及裁剪，负坐标由每屏绝对边界决定。
    #[test]
    #[ignore = "需要交互桌面"]
    fn native_dock_page_tracks_both_directions() {
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        crate::app::tests::with_test_dock(|app| unsafe {
            let mon = app.docks[0].monitor;
            let screen = mon.hmonitor.0 as isize;
            let session = Session::begin(screen);
            let request = |app: &mut App, desktop, captured| {
                let (reply, rx) = mpsc::channel();
                *REQUEST.lock().unwrap() = Some(Request {
                    screen,
                    desktop,
                    captured,
                    reply,
                });
                render_dock(app);
                rx.recv().ok()
            };
            app.config.dock.hide_mode = "auto".into();
            sync_fixed(app);
            assert!(request(app, true, false).is_none());
            assert!(!app.docks[0].swipe_hidden);
            app.config.dock.hide_mode = "smart_maximized".into();
            let ((area, pixels), outgoing, incoming) = request(app, true, true).unwrap();
            assert!(!outgoing && incoming && app.docks[0].swipe_hidden);
            assert!(!app.docks[0].window_visible);
            let layer = Backdrop::dock(area, &pixels, mon.rect).unwrap();
            let w = (area.right - area.left) as usize;
            // 取完全不透明的图标像素，避免壁纸颜色影响预期。
            let index = pixels.iter().position(|p| p >> 24 == 255).unwrap();
            let rgb = pixels[index].swap_bytes() >> 8;
            for left in [true, false] {
                for progress in [0.25, 0.75, 1.0, 0.75, 0.0] {
                    let (dx, _) = offsets(mon.width(), left, progress);
                    layer.present(dx).unwrap();
                    for _ in 0..3 {
                        DwmFlush().unwrap();
                    }
                    let x = area.left + (index % w) as i32 + dx;
                    if (mon.rect.left..mon.rect.right).contains(&x) {
                        let dc = GetDC(None);
                        let actual = GetPixel(dc, x, area.top + (index / w) as i32).0;
                        ReleaseDC(None, dc);
                        assert_eq!(actual, rgb, "方向 {left} 进度 {progress}");
                    }
                }
            }
            drop(layer);
            drop(session);
            restore_docks(app);
            assert!(!app.docks[0].swipe_hidden);
            assert!(app.docks[0].window_visible);
            assert_eq!(app.docks[0].show_t, 1.0);
            // 普通页互切时两侧都带 Dock，取消后不能留下隐藏状态。
            let session = Session::begin(screen);
            let (_, outgoing, incoming) = request(app, true, false).unwrap();
            assert!(outgoing && incoming);
            drop(session);
            // 下一次反向滑动可能先于主线程处理上一划的结束消息。
            let next = Session::begin(screen);
            restore_docks(app);
            assert!(app.docks[0].window_visible);
            assert!(!app.docks[0].swipe_hidden);
            drop(next);
        });
    }
}
