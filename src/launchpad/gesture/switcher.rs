//! 右键横划切换应用。独立线程串行驱动 DWM，不移动真实窗口，也不阻塞鼠标回放。
use crate::{monitor, win32};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 快速连划只保留一个待执行动作，避免用户停止后仍连续切换。
pub(super) fn request(next: bool) {
    static TX: OnceLock<mpsc::SyncSender<bool>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("gesture-switch".into())
            .spawn(move || {
                let mut order = Vec::new();
                while let Ok(next) = rx.recv() {
                    switch(&mut order, next);
                }
            });
        tx
    });
    let _ = tx.try_send(next);
}

/// 按 Z 序为每个程序选取最靠前的普通窗口，跳过其他桌面、工具窗和最小化窗口。
unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd).as_bool()
        && !IsIconic(hwnd).as_bool()
        && monitor::is_restorable_app_window(hwnd)
    {
        let apps = &mut *(data.0 as *mut Vec<(String, HWND)>);
        let (_, exe, _) = monitor::resolve_window_process(hwnd);
        if !exe.is_empty() && !apps.iter().any(|(key, _)| *key == exe) {
            apps.push((exe, hwnd));
        }
    }
    true.into()
}

/// 首次按 Z 序建环，后续仅移除已关闭的应用、追加新应用，避免置前后在两个应用间反复跳转。
fn choose(
    order: &mut Vec<String>,
    apps: &[(String, HWND)],
    current: &str,
    next: bool,
) -> Option<HWND> {
    order.retain(|key| apps.iter().any(|(exe, _)| exe == key));
    for (exe, _) in apps {
        if !order.contains(exe) {
            order.push(exe.clone());
        }
    }
    let n = order.len();
    let index = match order.iter().position(|exe| exe == current) {
        Some(_) if n < 2 => return None,
        Some(i) if next => (i + 1) % n,
        Some(i) => (i + n - 1) % n,
        None => return apps.first().map(|a| a.1),
    };
    apps.iter().find(|a| a.0 == order[index]).map(|a| a.1)
}

/// 在动画末帧交接焦点。用户中途切走或目标关闭时，取消此次置前。
fn switch(order: &mut Vec<String>, next: bool) {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return;
        }
        let owner = GetAncestor(fg, GA_ROOTOWNER);
        let mut apps = Vec::<(String, HWND)>::new();
        if EnumWindows(Some(collect), LPARAM(&mut apps as *mut _ as isize)).is_err() {
            return;
        }
        let current = monitor::resolve_window_process(owner).1;
        let Some(target) = choose(order, &apps, &current, next) else {
            return;
        };
        if target == owner || GetForegroundWindow() != fg {
            return;
        }
        // DWM 不可用时只做原生激活，绝不误发虚拟桌面快捷键。
        let overlay =
            Slide::new(owner, target).and_then(|slide| slide.play(next, fg).then_some(slide));
        if GetForegroundWindow() == fg
            && IsWindowVisible(target).as_bool()
            && !IsIconic(target).as_bool()
            && monitor::is_restorable_app_window(target)
        {
            crate::dock::items::activate_visible_window(target);
            if overlay.is_some() {
                let _ = DwmFlush();
            }
            // 后台线程的置前请求可能被系统拒绝。仅原窗口仍持有焦点时，
            // 以零位移输入续接本次鼠标操作并重试一次，不触碰修饰键或移动光标。
            if GetForegroundWindow() == fg && !crate::dock::items::window_is_active(target, fg) {
                use windows::Win32::UI::Input::KeyboardAndMouse::*;
                let mut input = INPUT {
                    r#type: INPUT_MOUSE,
                    ..Default::default()
                };
                input.Anonymous.mi.dwFlags = MOUSEEVENTF_MOVE;
                input.Anonymous.mi.dwExtraInfo = super::MAGIC_EXTRA;
                if SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1
                    && GetForegroundWindow() == fg
                {
                    crate::dock::items::activate_visible_window(target);
                    let _ = DwmFlush();
                }
            }
        }
    }
}

/// 透明宿主只承载合成器缩略图，坐标限于目标屏工作区，跨屏时不会扫过旁边的屏幕。
struct Slide {
    width: i32,
    incoming: Layer,
    outgoing: Option<Layer>,
    // 字段按声明顺序释放，最后销毁宿主。
    host: Host,
}

struct Host(HWND);

struct Layer {
    handle: isize,
    rect: RECT,
}

impl Layer {
    /// 用系统报告的原始尺寸定位缩略图，保留最大化窗口的屏外边框。
    unsafe fn new(host: HWND, source: HWND, area: RECT) -> Option<Self> {
        let r = win32::window_rect(source)?;
        let mut layer = Self {
            handle: DwmRegisterThumbnail(host, source).ok()?,
            rect: RECT::default(),
        };
        let size = DwmQueryThumbnailSourceSize(layer.handle).ok()?;
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        let left = r.left - area.left + (r.right - r.left - size.cx) / 2;
        let top = r.top - area.top + (r.bottom - r.top - size.cy) / 2;
        layer.rect = RECT {
            left,
            top,
            right: left + size.cx,
            bottom: top + size.cy,
        };
        Some(layer)
    }

    /// 每帧仅更新合成位置，不在 CPU 上复制屏幕像素。
    unsafe fn translate(&self, dx: i32) -> bool {
        let mut dest = self.rect;
        dest.left += dx;
        dest.right += dx;
        DwmUpdateThumbnailProperties(
            self.handle,
            &DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                rcDestination: dest,
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            },
        )
        .is_ok()
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.handle);
        }
    }
}

impl Slide {
    /// 两个窗口均铺满工作区时同步推走旧画面。浮动窗口仅滑入目标，保留原有桌面背景。
    unsafe fn new(old: HWND, target: HWND) -> Option<Self> {
        let area = win32::monitor_of_window(target)?.work;
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let host = Host(
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST
                    | WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                area.left,
                area.top,
                width,
                height,
                None,
                None,
                win32::hinstance(),
                None,
            )
            .ok()?,
        );
        let covers = |r: RECT| {
            r.left <= area.left
                && r.right >= area.right
                && r.top <= area.top
                && r.bottom >= area.bottom
        };
        let outgoing = if covers(monitor::visible_window_rect(old))
            && covers(monitor::visible_window_rect(target))
        {
            Layer::new(host.0, old, area)
        } else {
            None
        };
        let incoming = Layer::new(host.0, target, area)?;
        Some(Self {
            host,
            width,
            incoming,
            outgoing,
        })
    }

    /// 以合成器刷新为节拍，按实际经过时间缓出，低刷新率也不会延长动画。
    unsafe fn play(&self, next: bool, fg: HWND) -> bool {
        let start = Instant::now();
        let duration = Duration::from_millis(220);
        let travel = if next { self.width } else { -self.width };
        let mut first = true;
        loop {
            if GetForegroundWindow() != fg {
                return false;
            }
            let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
            let offset = (travel as f32 * (1.0 - t).powi(3)).round() as i32;
            if !self.incoming.translate(offset)
                || self
                    .outgoing
                    .as_ref()
                    .is_some_and(|layer| !layer.translate(offset - travel))
            {
                return false;
            }
            if first {
                let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
                first = false;
            }
            if DwmFlush().is_err() {
                return false;
            }
            if t >= 1.0 {
                return true;
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ring_survives_activation_closing_and_new_apps() {
        let mut order = Vec::new();
        let app = |i: usize| (i.to_string(), HWND(i as _));
        let pick = |order: &mut Vec<String>, ids: &[usize], current, next| {
            let apps = ids.iter().copied().map(app).collect::<Vec<_>>();
            choose(order, &apps, current, next).map(|h| h.0 as usize)
        };
        assert_eq!(pick(&mut order, &[], "1", true), None);
        assert_eq!(pick(&mut order, &[1], "1", true), None);
        assert_eq!(pick(&mut order, &[1, 2, 3], "1", true), Some(2));
        assert_eq!(pick(&mut order, &[2, 1, 3], "2", true), Some(3));
        assert_eq!(pick(&mut order, &[3, 2, 1], "3", true), Some(1));
        assert_eq!(pick(&mut order, &[1, 3, 2], "1", false), Some(3));
        assert_eq!(pick(&mut order, &[3, 1, 4], "3", false), Some(1));
        assert_eq!(pick(&mut order, &[1, 3, 4], "1", false), Some(4));
    }

    /// 仅在交互式 Windows 桌面运行。用黑白测试窗采样，确认中间帧不是空白宿主。
    #[test]
    #[ignore]
    fn native_slide_pixels() {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let area = win32::primary_monitor().unwrap().work;
            let x = area.left + 100;
            let y = area.top + 100;
            let make = |style, width| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    w!("STATIC"),
                    w!("Test"),
                    WS_POPUP | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    120,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap()
            };
            let prev = GetForegroundWindow();
            // STATIC 的 SS_WHITERECT 和 SS_BLACKRECT 由系统配色决定，底色以实测为准。
            let white = make(6, 100);
            let black = make(4, 500);
            let _ = UpdateWindow(white);
            let _ = UpdateWindow(black);

            let pixel = |dx| {
                let dc = GetDC(None);
                let color = GetPixel(dc, x + dx, y + 60).0;
                ReleaseDC(None, dc);
                color
            };
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
            let before = [pixel(50), pixel(250)];
            let slide = Slide::new(black, white).unwrap();
            assert!(slide.incoming.translate(200));
            let _ = ShowWindow(slide.host.0, SW_SHOWNOACTIVATE);
            for _ in 0..5 {
                DwmFlush().unwrap();
            }
            let during = [pixel(50), pixel(250)];
            // 部分移出左边界时仍应保留可见部分，不能被拉伸或整窗消失。
            assert!(slide.incoming.translate(-125));
            for _ in 0..3 {
                DwmFlush().unwrap();
            }
            let clipped = [pixel(-50), pixel(50)];
            let host = slide.host.0;
            let play = slide.play(false, GetForegroundWindow());
            let after = [pixel(50), pixel(250)];
            drop(slide);
            crate::dock::items::activate_visible_window(white);
            let activated = GetForegroundWindow() == white;
            let _ = DestroyWindow(white);
            let _ = DestroyWindow(black);
            let _ = SetForegroundWindow(prev);
            assert!(!IsWindow(host).as_bool());
            assert!(play && activated);
            assert_eq!(before[0], before[1]);
            assert_ne!(before[0], 0xffffff);
            assert_eq!(during, [before[0], 0xffffff]);
            assert_eq!(clipped, [0xffffff, before[0]]);
            assert_eq!(after, [0xffffff, before[0]]);
        }
    }
}
