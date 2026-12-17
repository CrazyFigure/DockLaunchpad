//! 横滑期间只在主线程读取顶栏布局和图标。切换线程保留像素副本，不跨线程借用 App。
use super::{backdrop::Backdrop, *};
use crate::app::App;
use crate::topbar::{
    color_sync::{self, Rgb},
    ColorMode,
};
use std::sync::{
    atomic::{AtomicIsize, Ordering},
    mpsc, Mutex,
};
use windows::Win32::Foundation::WPARAM;

pub(crate) const WM_PAGES: u32 = WM_APP + 107;
// 主线程只接收状态通知，图像和回执均通过本进程的通道传递。
pub(crate) const SESSION_CHANGED: usize = 0;
pub(crate) const RENDER_BAR: usize = 1;
pub(crate) const HANDOFF_BAR: usize = 2;
static ACTIVE: AtomicIsize = AtomicIsize::new(0);
static DESKTOP: Mutex<Option<(isize, Instant)>> = Mutex::new(None);

/// 手势串行执行。守卫涵盖取消、焦点丢失、超时和正常结束。
pub(super) struct Session(isize);

impl Session {
    pub(super) fn begin(screen: isize) -> Self {
        // 已经过期的桌面等待不能因下一次无关手势重新生效。
        let _ = delay_dock(screen);
        ACTIVE.store(screen, Ordering::Release);
        post(SESSION_CHANGED);
        Self(screen)
    }

    /// 收起最大化窗口前先阻止智能 Dock 立即弹出。
    pub(super) fn desktop(&self) {
        *DESKTOP.lock().unwrap() = Some((self.0, Instant::now()));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // 把间隔从末帧开始算；下一次手势已接上时继续等待。
        if let Some((screen, until)) = DESKTOP.lock().unwrap().as_mut() {
            if *screen == self.0 {
                *until = Instant::now() + Duration::from_millis(220);
            }
        }
        ACTIVE.store(0, Ordering::Release);
        post(SESSION_CHANGED);
    }
}

pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire) != 0
}

/// 只推迟当前屏的自动出现，主动触边仍走正常唤出逻辑。
pub(crate) fn delay_dock(screen: isize) -> bool {
    let mut desktop = DESKTOP.lock().unwrap();
    let Some((id, until)) = *desktop else {
        return false;
    };
    if id != screen {
        return false;
    }
    if ACTIVE.load(Ordering::Acquire) == screen || Instant::now() < until {
        return true;
    }
    *desktop = None;
    false
}

fn post(id: usize) -> bool {
    crate::app::find_main_window().is_some_and(|main| unsafe {
        crate::taskbar::window_pid(main) == std::process::id()
            && PostMessageW(main, WM_PAGES, WPARAM(id), LPARAM(0)).is_ok()
    })
}

struct Request {
    target: isize,
    screen: isize,
    expanded: bool,
    reply: mpsc::Sender<(RECT, Vec<u32>)>,
}
// 在撤掉副本前让主线程处理前台事件并提交最新图标。超时不阻塞正常切换。
static HANDOFF: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);

pub(super) fn handoff() {
    let (tx, rx) = mpsc::channel();
    *HANDOFF.lock().unwrap() = Some(tx);
    if post(HANDOFF_BAR) {
        let _ = rx.recv_timeout(Duration::from_millis(60));
    }
    HANDOFF.lock().unwrap().take();
}

pub(crate) fn repaint(app: &mut App) {
    let Some(done) = HANDOFF.lock().unwrap().take() else {
        return;
    };
    let screen = ACTIVE.load(Ordering::Acquire);
    if app.snap.foreground != unsafe { GetForegroundWindow() }.0 as isize {
        app.on_monitor_event();
    }
    if let Some(bar) = app
        .topbars
        .iter_mut()
        .find(|b| b.visible && b.monitor.hmonitor.0 as isize == screen)
    {
        crate::topbar::render::paint_immediate(
            bar.hwnd,
            bar,
            &app.config.topbar,
            &app.config.appearance,
            &app.tray_icons,
        );
    }
    let _ = done.send(());
}

static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

pub(super) struct Bars {
    outgoing: Backdrop,
    incoming: Backdrop,
}

impl Bars {
    /// 请求超时仍允许窗口横移；消息中不携带指针，过期回调不能写入已释放的画面。
    pub(super) unsafe fn new(mon: win32::MonitorInfo, target: HWND) -> Option<Self> {
        if mon.work.top <= mon.rect.top
            || mon.work.left != mon.rect.left
            || mon.work.right != mon.rect.right
        {
            return None;
        }
        let (reply, rx) = mpsc::channel();
        *REQUEST.lock().unwrap() = Some(Request {
            target: target.0 as isize,
            screen: mon.hmonitor.0 as isize,
            expanded: spaces::expanded(target, mon),
            reply,
        });
        let result = post(RENDER_BAR)
            .then(|| rx.recv_timeout(Duration::from_millis(60)).ok())
            .flatten();
        REQUEST.lock().unwrap().take();
        let (area, pixels) = result?;
        Some(Self {
            outgoing: Backdrop::read(area)?,
            incoming: Backdrop::strip(area, &pixels)?,
        })
    }

    pub(super) unsafe fn present(&self, incoming: i32, outgoing: i32) -> bool {
        self.outgoing.present(outgoing).is_ok() && self.incoming.present(incoming).is_ok()
    }
}

// 复用上次已确认的应用颜色，首次切换使用系统标题栏提示，避免在动画线程等待 PrintWindow。
thread_local! {
    // 真实窗口接手时先用动画末帧的颜色，再由正常采样更新。
    static PREVIEW:std::cell::Cell<Option<(isize,isize,Rgb)>>=const{std::cell::Cell::new(None)};
    static COLORS: std::cell::RefCell<Vec<(isize,u32,Rgb)>> = const {std::cell::RefCell::new(Vec::new())};
}

pub(crate) fn preview_color(screen: isize, target: isize) -> Option<Rgb> {
    if ACTIVE.load(Ordering::Acquire) != screen {
        return None;
    }
    PREVIEW
        .get()
        .filter(|&(id, hwnd, _)| id == screen && hwnd == target)
        .map(|(_, _, rgb)| rgb)
}

pub(crate) fn clear_preview() {
    PREVIEW.set(None);
}

pub(crate) fn remember_color(hwnd: isize, rgb: Rgb) {
    let pid = crate::taskbar::window_pid(HWND(hwnd as *mut _));
    COLORS.with_borrow_mut(|colors| {
        colors.retain(|item| item.0 != hwnd);
        if colors.len() >= 32 {
            colors.remove(0);
        }
        colors.push((hwnd, pid, rgb));
    });
}

/// 同一主线程内完成离线布局与绘制。保留真实命中区、交互状态及正在播放的取色过渡。
pub(crate) fn render(app: &mut App) {
    let Some(req) = REQUEST.lock().unwrap().take() else {
        return;
    };
    let Some(bar) = app.topbars.iter_mut().find(|bar| {
        bar.monitor.hmonitor.0 as isize == req.screen && bar.visible && bar.drag.is_none()
    }) else {
        return;
    };
    let Some(area) = win32::window_rect(bar.hwnd) else {
        return;
    };
    let Some(window) = app
        .snap
        .windows
        .iter()
        .find(|w| w.hwnd.0 as isize == req.target)
    else {
        return;
    };
    let cfg = &app.config.topbar;
    let color = if req.expanded
        && cfg.adaptive_maximized_color
        && !color_sync::is_excluded(&window.exe, &cfg.adaptive_color_exclude)
    {
        COLORS
            .with_borrow(|colors| {
                colors
                    .iter()
                    .find(|item| item.0 == req.target && item.1 == window.pid)
                    .map(|item| item.2)
            })
            .or_else(|| color_sync::caption_color_fallback(window.hwnd))
    } else {
        None
    };
    let label = if window.display_name.is_empty() {
        crate::monitor::exe_display_name(&window.exe)
    } else {
        window.display_name.clone()
    };
    let old = (
        std::mem::replace(&mut bar.active_app, label),
        std::mem::take(&mut bar.hits),
        bar.hover.take(),
        bar.active_hit.take(),
        bar.mode,
        bar.cur_fused,
        bar.dark_text,
        bar.fused_from_desktop,
        std::mem::take(&mut bar.target),
    );
    bar.fused_from_desktop = false;
    bar.mode = if color.is_some() {
        ColorMode::Fused
    } else {
        ColorMode::Glass
    };
    bar.cur_fused = color.unwrap_or(bar.desktop_base);
    bar.dark_text = color.map_or(bar.desktop_dark_text, |rgb| rgb.use_dark_text());
    bar.layout(cfg);
    let data =
        crate::topbar::render::render_buffer(bar, cfg, &app.config.appearance, &app.tray_icons)
            .map(|(_, w, h)| unsafe {
                let _ = windows::Win32::Graphics::Gdi::GdiFlush();
                std::slice::from_raw_parts(bar.target.ptr.cast::<u32>(), (w * h) as usize).to_vec()
            });
    (
        bar.active_app,
        bar.hits,
        bar.hover,
        bar.active_hit,
        bar.mode,
        bar.cur_fused,
        bar.dark_text,
        bar.fused_from_desktop,
        bar.target,
    ) = old;
    if let Some(data) = data {
        if req.reply.send((area, data)).is_ok() {
            PREVIEW.set(color.map(|rgb| (req.screen, req.target, rgb)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        topbar::{tray_mirror::TrayItem, Hit, TopBar},
        ui::IconPixels,
    };
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

    /// 在真实分层窗口半程替换图标。旧帧、回拉和下一次绘制分别核对，不注册 AppBar。
    #[test]
    #[ignore]
    fn native_icon_refresh_and_reverse() {
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        crate::app::tests::with_test_dock(|app| unsafe {
            let mon = app.docks[0].monitor;
            let screen = mon.hmonitor.0 as isize;
            let _session = Session::begin(screen);
            app.config.topbar.adaptive_maximized_color = true;
            let target = app.hwnd.0 as isize;
            let caption = Rgb::new(45, 50, 65);
            remember_color(target, caption);
            let mut bar = TopBar::new(
                std::ptr::null_mut(),
                mon,
                &app.config.topbar,
                &app.config.appearance,
            )
            .unwrap();
            bar.visible = true;
            bar.active_app = "原窗口".into();
            let key = "test:swipe";
            bar.pinned = vec![key.into()];
            bar.tray_items.push(TrayItem {
                key: key.into(),
                name: "测试图标".into(),
                native_tip: None,
                uia_key: Some(key.into()),
                registration: None,
                legacy_slot: None,
                legacy_keys: vec![],
                overflow: false,
                app_exe: None,
                app_icon_key: None,
                owner_pid: None,
                app_hwnds: vec![],
                callback_hwnd: None,
                callback_uid: None,
                owner_pids: vec![],
            });
            bar.layout(&app.config.topbar);
            let hits = bar.hits.clone();
            let icon = bar.rect_of(&Hit::TrayIcon(key.into())).unwrap();
            let x = (icon.left + icon.right) / 2;
            let y = bar.height / 2;
            app.topbars.push(bar);
            app.snap.windows.push(monitor::WinInfo {
                hwnd: app.hwnd,
                pid: std::process::id(),
                title: "目标".into(),
                exe: "test.exe".into(),
                exe_raw: "test.exe".into(),
                aumid: None,
                display_name: "新的应用".into(),
                minimized: false,
            });
            let snapshot = |app: &mut App, color: [u8; 4], generation| {
                let px = IconPixels {
                    w: 16,
                    h: 16,
                    px: std::sync::Arc::new(color.repeat(256)),
                };
                assert!(app.tray_icons.insert_live_if_changed(key, px, generation));
                let (reply, rx) = mpsc::channel();
                *REQUEST.lock().unwrap() = Some(Request {
                    target: app.hwnd.0 as isize,
                    screen,
                    expanded: true,
                    reply,
                });
                render(app);
                let (area, data) = rx.recv().unwrap();
                assert_eq!(preview_color(screen, target), Some(caption));
                assert_eq!(preview_color(screen + 1, target), None);
                assert_eq!(preview_color(screen, target + 1), None);
                assert_eq!(app.topbars[0].hits, hits);
                assert_eq!(app.topbars[0].active_app, "原窗口");
                Backdrop::strip(area, &data).unwrap()
            };
            let old = snapshot(app, [0, 0, 255, 255], 1);
            let red = old.pixel(x, y);
            let bars = Bars {
                outgoing: old,
                incoming: snapshot(app, [0, 255, 0, 255], 2),
            };
            let green = bars.incoming.pixel(x, y);
            assert_ne!(red, green);
            let show = |left, progress: f32| {
                let (i, o) = offsets(mon.width(), left, progress);
                assert!(bars.present(i, o));
                for _ in 0..3 {
                    DwmFlush().unwrap();
                }
                let dc = GetDC(None);
                let pixel = GetPixel(
                    dc,
                    mon.rect.left + (x + o).rem_euclid(mon.width()),
                    mon.rect.top + y,
                )
                .0;
                ReleaseDC(None, dc);
                pixel
            };
            assert_eq!(show(true, 0.5), red);
            let refreshed = snapshot(app, [255, 0, 0, 255], 3);
            assert_ne!(refreshed.pixel(x, y), green);
            assert_eq!(show(true, 0.5), red);
            assert_eq!(show(true, 1.0), green);
            assert_eq!(show(true, 0.0), red);
            assert_eq!(show(false, 0.5), green);
            assert_eq!(show(false, 0.0), red);
            // 隐藏顶栏时请求必须立即返回，不能复用上次目标的条带。
            app.topbars[0].visible = false;
            let (reply, rx) = mpsc::channel();
            *REQUEST.lock().unwrap() = Some(Request {
                target,
                screen,
                expanded: true,
                reply,
            });
            render(app);
            assert!(rx.recv().is_err());
            app.topbars[0].destroy();
        });
    }

    /// 模拟到达桌面后紧接下一划，检查计时、跨屏隔离、手动唤出和常驻模式。
    #[test]
    #[ignore]
    fn native_desktop_dock_delay() {
        crate::app::tests::with_test_dock(|app| {
            let screen = app.docks[0].monitor.hmonitor.0 as isize;
            app.docks[0].want_visible = false;
            app.dock_revealed = false;
            app.config.dock.hide_mode = "smart_maximized".into();
            assert_eq!(app.dock_state(0), (true, false));
            let session = Session::begin(screen);
            session.desktop();
            assert_eq!(app.dock_state(0), (false, true));
            assert!(!delay_dock(screen + 1));
            drop(session);
            assert_eq!(app.dock_state(0), (false, true));
            let next = Session::begin(screen);
            std::thread::sleep(Duration::from_millis(240));
            assert_eq!(app.dock_state(0), (false, true));
            app.dock_revealed = true;
            assert_eq!(app.dock_state(0), (true, false));
            app.dock_revealed = false;
            app.config.dock.hide_mode = "always".into();
            assert_eq!(app.dock_state(0), (true, false));
            app.config.dock.hide_mode = "auto".into();
            assert_eq!(app.dock_state(0), (false, true));
            app.config.dock.hide_mode = "smart_maximized".into();
            drop(next);
            std::thread::sleep(Duration::from_millis(250));
            assert_eq!(app.dock_state(0), (true, false));
        });
    }
}
