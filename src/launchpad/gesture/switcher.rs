//! 右键横划切换应用。独立线程串行驱动 DWM，不移动真实窗口，也不阻塞鼠标回放。
mod backdrop;
mod spaces;

use crate::{monitor, win32};
use std::collections::HashMap;
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 快速连划只保留一个待执行动作，避免用户停止后仍连续切换。
pub(super) fn request(screen: isize, next: bool, spaces: bool) {
    static TX: OnceLock<mpsc::SyncSender<(isize, bool, bool)>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("gesture-switch".into())
            .spawn(move || {
                let mut orders = HashMap::new();
                while let Ok((screen, next, spaces)) = rx.recv() {
                    switch(&mut orders, screen, next, spaces);
                }
            });
        tx
    });
    let _ = tx.try_send((screen, next, spaces));
}

/// 屏幕归属按窗口与屏幕的最大重叠面积判断，最小化窗口使用还原前的位置。
fn on_screen(hwnd: HWND, screen: isize) -> bool {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).0 as isize == screen }
}

struct Scan {
    screen: isize,
    apps: Vec<(String, HWND)>,
}

/// 先按屏幕筛选再合并同一应用，避免另一个屏幕上的同程序窗口抢占名额。
unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    let scan = &mut *(data.0 as *mut Scan);
    if IsWindowVisible(hwnd).as_bool()
        && on_screen(hwnd, scan.screen)
        && monitor::is_restorable_app_window(hwnd)
    {
        let (_, exe, _) = monitor::resolve_window_process(hwnd);
        if !exe.is_empty() {
            if let Some((_, existing)) = scan.apps.iter_mut().find(|(key, _)| *key == exe) {
                // 同一程序有多个窗口时优先选已展开且 Z 序靠前的窗口。
                if IsIconic(*existing).as_bool() && !IsIconic(hwnd).as_bool() {
                    *existing = hwnd;
                }
            } else {
                scan.apps.push((exe, hwnd));
            }
        }
    }
    true.into()
}

/// 每屏仅在连续横滑期间固定顺序，让反向滑动可以沿原路返回。
#[derive(Default)]
struct SwipeSeries {
    order: Vec<String>,
    last: Option<(HWND, Instant)>,
}

impl SwipeSeries {
    /// 停顿两秒或手动切换应用后，按本屏最近使用顺序重新开始。
    /// 即使用户离开后又切回了上次目标，也要识别中间使用过的应用。
    fn select(
        &mut self,
        apps: &[(String, HWND)],
        active: HWND,
        recent: &HashMap<isize, Instant>,
        next: bool,
        now: Instant,
    ) -> Option<HWND> {
        let continuing = self.last.is_some_and(|(target, start)| {
            target == active
                && now.duration_since(start) < Duration::from_secs(2)
                && !recent
                    .iter()
                    .any(|(&h, &at)| h != active.0 as isize && at > start)
        });
        if !continuing {
            // 当前应用为起点，没有前台记录的应用沿用原始 Z 序。
            self.order.clear();
            let mut ranked = apps.iter().collect::<Vec<_>>();
            ranked.sort_by_key(|(_, h)| {
                std::cmp::Reverse((*h == active, recent.get(&(h.0 as isize)).copied()))
            });
            self.order
                .extend(ranked.into_iter().map(|(exe, _)| exe.clone()));
        }
        let current = apps
            .iter()
            .find(|(_, h)| *h == active)
            .map_or("", |(exe, _)| exe.as_str());
        let target = choose(&mut self.order, apps, current, next);
        self.last = target.map(|h| (h, now));
        target
    }
}

/// 连滑时仅移除已关闭的应用、追加新应用，避免每次置前后在两个应用间反复跳转。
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
        // 全部最小化时从刚用过的应用开始，无窗口则不触发。
        None if n == 0 => return None,
        None => 0,
    };
    apps.iter().find(|a| a.0 == order[index]).map(|a| a.1)
}

/// 原有应用模式按可执行文件合并，保留每屏最近使用顺序。
unsafe fn select_app(
    series: &mut SwipeSeries,
    screen: isize,
    owner: HWND,
    next: bool,
) -> Option<(HWND, HWND)> {
    let mut scan = Scan {
        screen,
        apps: Vec::new(),
    };
    if EnumWindows(Some(collect), LPARAM(&mut scan as *mut _ as isize)).is_err() {
        return None;
    }
    // 焦点可能留在另一屏。此时从本屏最上方的普通窗口继续，不借用别屏的同名应用。
    let apps = &scan.apps;
    // 只取本屏候选窗口的记录，另一屏的手动操作不会打断本屏连滑。
    let history = monitor::recent_foregrounds();
    let recent: HashMap<_, _> = apps
        .iter()
        .filter_map(|&(_, h)| {
            let key = (h.0 as isize, crate::taskbar::window_pid(h));
            history.get(&key).map(|&at| (h.0 as isize, at))
        })
        .collect();
    let active = apps
        .iter()
        .find(|(_, h)| *h == owner)
        .or_else(|| apps.iter().find(|(_, h)| !IsIconic(*h).as_bool()))
        .map_or(HWND::default(), |(_, h)| *h);
    let target = series.select(apps, active, &recent, next, Instant::now())?;
    Some((active, target))
}

/// 在动画末帧交接焦点。用户中途切走或目标关闭时，取消此次置前。
fn switch(
    orders: &mut HashMap<(isize, bool), SwipeSeries>,
    screen: isize,
    next: bool,
    spaces: bool,
) {
    // 热插拔后丢弃已移除屏幕的历史，不将排队中的手势转给主屏。
    let monitors = win32::all_monitors();
    let connected = |id| monitors.iter().any(|m| m.hmonitor.0 as isize == id);
    orders.retain(|(id, mode), _| *mode == spaces && connected(*id));
    let Some(mon) = monitors.iter().find(|m| m.hmonitor.0 as isize == screen) else {
        return;
    };
    let series = orders.entry((screen, spaces)).or_default();
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return;
        }
        let owner = GetAncestor(fg, GA_ROOTOWNER);
        let selection = if spaces {
            spaces::select(series, *mon, fg, next)
        } else {
            select_app(series, screen, owner, next)
        };
        let Some((active, target)) = selection else {
            return;
        };
        if (target == owner && !IsIconic(target).as_bool())
            || GetForegroundWindow() != fg
            || !on_screen(target, screen)
        {
            return;
        }
        // 在首帧下还原目标，等实际尺寸可用再挂接实时缩略图，避免先闪出真实窗口。
        let restoring = IsIconic(target).as_bool();
        let backdrop = if restoring {
            let frame = backdrop::Backdrop::capture(mon.work);
            if GetForegroundWindow() != fg {
                return;
            }
            if crate::dock::items::activate_window(target, false) {
                let deadline = Instant::now() + Duration::from_millis(300);
                while IsIconic(target).as_bool() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            frame
        } else {
            None
        };
        // 还原可能异步取得焦点，仅允许原前台与目标窗口之间的正常交接。
        if IsIconic(target).as_bool() || !on_screen(target, screen) {
            return;
        }
        let overlay = if !restoring || backdrop.is_some() {
            Slide::new(active, target).and_then(|slide| {
                slide.play(next, fg, restoring.then_some(target)).then_some(slide)
            })
        } else {
            None
        };
        if GetForegroundWindow() == fg
            && IsWindowVisible(target).as_bool()
            && !IsIconic(target).as_bool()
            && on_screen(target, screen)
            && if spaces {
                monitor::is_space_window(target, true)
            } else {
                monitor::is_restorable_app_window(target)
            }
        {
            activate_visible(target, fg, overlay.is_some());
        }
    }
}

/// 桌面和独立窗口使用同一套焦点交接规则，避免后台切屏后焦点留在已最小化的旧窗口。
unsafe fn activate_visible(target: HWND, fg: HWND, wait_frame: bool) {
    crate::dock::items::activate_visible_window(target);
    if wait_frame {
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

impl Host {
    /// 两类过渡层都限制在当前屏工作区，且不参与焦点切换。
    unsafe fn new(area: RECT, style: WINDOW_EX_STYLE) -> Option<Self> {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        Some(Self(
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST
                    | style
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
        ))
    }
}

impl Slide {
    /// 两个窗口均铺满工作区时同步推走旧画面。浮动窗口仅滑入目标，保留原有桌面背景。
    unsafe fn new(old: HWND, target: HWND) -> Option<Self> {
        let area = win32::monitor_of_window(target)?.work;
        let width = area.right - area.left;
        let host = Host::new(area, WS_EX_NOREDIRECTIONBITMAP)?;
        let covers = |r: RECT| {
            r.left <= area.left
                && r.right >= area.right
                && r.top <= area.top
                && r.bottom >= area.bottom
        };
        let outgoing = if !old.is_invalid()
            && covers(monitor::visible_window_rect(old))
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

    /// 在首帧定位完成后再显示，避免目标在原位闪现。
    unsafe fn play(&self, next: bool, fg: HWND, restoring: Option<HWND>) -> bool {
        let mut first = true;
        animate(self.width, next, |incoming, outgoing| {
            let current = GetForegroundWindow();
            if current != fg
                && !restoring.is_some_and(|h| crate::dock::items::window_is_active(h, current))
            {
                return false;
            }
            if !self.incoming.translate(incoming)
                || self
                    .outgoing
                    .as_ref()
                    .is_some_and(|layer| !layer.translate(outgoing))
            {
                return false;
            }
            if first {
                let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
                first = false;
            }
            true
        })
    }
}

/// 各条横滑路径使用同一节拍。首帧提交后才开始计时，避免建窗耗时吃掉前半段位移。
unsafe fn animate(width: i32, next: bool, mut frame: impl FnMut(i32, i32) -> bool) -> bool {
    let travel = if next { width } else { -width };
    if !frame(travel, 0) {
        return false;
    }
    let start = Instant::now();
    let duration = Duration::from_millis(220);
    loop {
        if DwmFlush().is_err() {
            return false;
        }
        let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
        // 平滑加速再减速，避免三次缓出在前几帧突进大半屏。
        let offset = (travel as f32 * (1.0 - t * t * (3.0 - 2.0 * t))).round() as i32;
        if !frame(offset, offset - travel) {
            return false;
        }
        if t >= 1.0 {
            return DwmFlush().is_ok();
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

    /// 使用固定的窗口层级，确保手动切换和停顿后的选择由使用时间决定。
    #[test]
    fn recent_usage_refreshes_after_manual_switch_round_trip_and_pause() {
        let mut series = SwipeSeries::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let h = |id: isize| HWND(id as _);
        let apps = vec![
            ("Edge".into(), h(1)),
            ("WPS".into(), h(2)),
            ("微信".into(), h(3)),
        ];
        let mut recent = HashMap::from([(2, at(0)), (3, at(100)), (1, at(200))]);
        assert_eq!(
            series.select(&apps, h(1), &recent, true, at(300)),
            Some(h(3))
        );
        // 连滑时微信置前不应将 Edge 重新排到下一位。
        recent.insert(3, at(550));
        assert_eq!(
            series.select(&apps, h(3), &recent, true, at(700)),
            Some(h(2))
        );
        recent.insert(2, at(950));
        // 通过其他方式切到微信又回到 WPS，不能继续沿旧顺序滑到 Edge。
        recent.insert(3, at(1100));
        recent.insert(2, at(1200));
        assert_eq!(
            series.select(&apps, h(2), &recent, true, at(1300)),
            Some(h(3))
        );
        recent.insert(3, at(1550));
        // 停顿后回到刚刚切出的 WPS。
        assert_eq!(
            series.select(&apps, h(3), &recent, true, at(3500)),
            Some(h(2))
        );
        recent.insert(2, at(3750));
        recent.insert(1, at(3900));
        assert_eq!(
            series.select(&apps, h(1), &recent, true, at(4050)),
            Some(h(2))
        );
        assert_eq!(
            series.select(&apps, HWND::default(), &recent, true, at(6500)),
            Some(h(1))
        );
    }

    /// 模拟实际激活后的 Z 序变化，两个屏幕共享部分程序，但各有独立窗口和顺序。
    #[test]
    fn consecutive_swipes_wrap_and_retrace_each_screen() {
        let mut orders = HashMap::<usize, SwipeSeries>::new();
        let mut history = [HashMap::new(), HashMap::new()];
        let mut now = Instant::now();
        let mut screens = [vec![1, 2, 3, 4], vec![3, 1, 5]];
        for next in [true, false] {
            for step in 0..12 {
                for (screen, ids) in screens.iter_mut().enumerate() {
                    let apps = ids
                        .iter()
                        .map(|id| (id.to_string(), HWND((screen * 10 + id) as _)))
                        .collect::<Vec<_>>();
                    now += Duration::from_millis(400);
                    let target = orders
                        .entry(screen)
                        .or_default()
                        .select(&apps, apps[0].1, &history[screen], next, now)
                        .unwrap();
                    history[screen].insert(target.0 as isize, now + Duration::from_millis(220));
                    let initial: &[usize] = if screen == 0 {
                        &[1, 2, 3, 4]
                    } else {
                        &[3, 1, 5]
                    };
                    let index = if next { step + 1 } else { 11 - step };
                    let expected = initial[index % initial.len()];
                    assert_eq!(target.0 as usize, screen * 10 + expected);
                    // 置前后其余窗口相对顺序保持不变。
                    let pos = ids.iter().position(|id| *id == expected).unwrap();
                    ids[..=pos].rotate_right(1);
                }
            }
        }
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
            let play = slide.play(false, GetForegroundWindow(), None);
            let after = [pixel(50), pixel(250)];
            drop(slide);
            // 触控板和右键横滑均由后台线程置前，测试同样走正式的焦点交接和重试路径。
            activate_visible(white, GetForegroundWindow(), true);
            let activated = GetForegroundWindow() == white;
            // 先固定白窗，再收起真实窗口。两次反向横滑都应有可见的中间帧。
            for (dx, sample) in [(200, 250), (-100, -50)] {
                let frame = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(white, SW_SHOWMINNOACTIVE);
                for _ in 0..4 {
                    DwmFlush().unwrap();
                }
                assert_eq!(pixel(50), 0xffffff);
                frame.present(dx).unwrap();
                for _ in 0..3 {
                    DwmFlush().unwrap();
                }
                assert_eq!(pixel(sample), 0xffffff);
                assert_eq!(pixel(50), before[0]);
                drop(frame);

                // 从最小化还原时，原前台交给目标也不能打断滑入。
                let fg = GetForegroundWindow();
                let cover = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(white, SW_RESTORE);
                // 测试窗与动画同线程，没有独立消息循环处理还原后的重绘。
                let _ = UpdateWindow(white);
                let restored = Slide::new(HWND::default(), white).unwrap();
                assert!(restored.play(dx < 0, fg, Some(white)));
                assert_eq!(pixel(50), 0xffffff);
                drop(restored);
                drop(cover);
                DwmFlush().unwrap();
            }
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
