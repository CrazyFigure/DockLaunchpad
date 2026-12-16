//! 右键横划切换应用。独立线程串行驱动 DWM，不移动真实窗口，也不阻塞鼠标回放。
mod backdrop;
mod tracking;
pub(crate) use tracking::{cancel, drag, release, Source};
mod spaces;

use crate::{monitor, win32};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
use windows::Win32::UI::WindowsAndMessaging::*;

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
#[derive(Clone, Default)]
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
    floating: bool,
    incoming: Layer,
    outgoing: Option<Layer>,
    // 字段按声明顺序释放，最后销毁宿主。
    host: Host,
}

struct Host(HWND);

struct Layer {
    handle: isize,
    rect: RECT,
    bounds: RECT,
}

impl Layer {
    /// 用系统报告的原始尺寸定位缩略图，保留最大化窗口的屏外边框。
    unsafe fn new(host: HWND, source: HWND, area: RECT) -> Option<Self> {
        let r = win32::window_rect(source)?;
        let mut layer = Self {
            handle: DwmRegisterThumbnail(host, source).ok()?,
            rect: RECT::default(),
            bounds: RECT {
                left: 0,
                top: 0,
                right: area.right - area.left,
                bottom: area.bottom - area.top,
            },
        };
        let size = DwmQueryThumbnailSourceSize(layer.handle).ok()?;
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        // 最小化窗口常被系统放在 -32000，预览使用 DWM 保存的最后画面，松手前不还原。
        if IsIconic(source).as_bool() {
            let width = area.right - area.left;
            let height = area.bottom - area.top;
            let x = (width - size.cx) / 2;
            let y = (height - size.cy) / 2;
            layer.rect = RECT {
                left: x,
                top: y,
                right: x + size.cx,
                bottom: y + size.cy,
            };
            return Some(layer);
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

    /// 两个应用共用一条分界线。显式裁掉屏外区域和最大化边框，源与目标始终等大，
    /// 避免合成器把负坐标、跨屏或超大目标当成整窗不可见。
    unsafe fn translate(&self, dx: i32) -> bool {
        let mut dest = self.rect;
        dest.left = (dest.left + dx).max(0);
        dest.right = (dest.right + dx).min(self.bounds.right);
        dest.top = dest.top.max(0);
        dest.bottom = dest.bottom.min(self.bounds.bottom);
        let mut props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE,
            ..Default::default()
        };
        if dest.left < dest.right && dest.top < dest.bottom {
            props.dwFlags |= DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY;
            props.rcDestination = dest;
            props.rcSource = RECT {
                left: dest.left - self.rect.left - dx,
                right: dest.right - self.rect.left - dx,
                top: dest.top - self.rect.top,
                bottom: dest.bottom - self.rect.top,
            };
            props.opacity = 255;
            props.fVisible = true.into();
        }
        DwmUpdateThumbnailProperties(self.handle, &props).is_ok()
    }

    /// 浮窗以自身边缘起滑，在半程时两窗贴近屏幕中线，避免小窗口要到末段才入屏。
    fn shift(&self, left: bool, fraction: f32) -> i32 {
        let width = self.bounds.right;
        let edge = if left {
            self.rect.right.min(width)
        } else {
            width - self.rect.left.max(0)
        };
        let middle = edge - width / 2;
        let distance = if fraction < 0.5 {
            middle as f32 * fraction * 2.0
        } else {
            middle as f32 + (edge - middle) as f32 * (fraction * 2.0 - 1.0)
        };
        (if left { -distance } else { distance }).round() as i32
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
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | style | WS_EX_TRANSPARENT,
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
    /// 每个应用各注册一张实时缩略图。浮窗在滑动时淡入深色底，遮住未移动的真实窗口。
    unsafe fn new(old: HWND, target: HWND) -> Option<Self> {
        let area = win32::monitor_of_window(target)?.work;
        let covers = |r: RECT| {
            r.left <= area.left + 1
                && r.right >= area.right - 1
                && r.top <= area.top + 1
                && r.bottom >= area.bottom - 1
        };
        let floating = !old.is_invalid()
            && !(covers(monitor::visible_window_rect(old))
                && (IsIconic(target).as_bool() || covers(monitor::visible_window_rect(target))));
        let host = Host::new(
            area,
            if floating {
                WS_EX_LAYERED
            } else {
                WS_EX_NOREDIRECTIONBITMAP
            },
        )?;
        if floating {
            // STATIC 的 SS_BLACKRECT，无需自行分配屏幕大小的像素缓冲。
            SetWindowLongPtrW(host.0, GWL_STYLE, (WS_POPUP.0 | 4) as isize);
        }
        let outgoing = if old.is_invalid() {
            None
        } else {
            Layer::new(host.0, old, area)
        };
        let incoming = Layer::new(host.0, target, area)?;
        Some(Self {
            host,
            floating,
            incoming,
            outgoing,
        })
    }

    /// 跟手和松手动画共用相同的两页坐标，进度为零时原窗口完全可见。
    unsafe fn present(&self, next: bool, progress: f32) -> bool {
        let (mut incoming, mut outgoing) = offsets(self.incoming.bounds.right, next, progress);
        if self.floating {
            incoming = self.incoming.shift(!next, 1.0 - progress);
            if let Some(layer) = &self.outgoing {
                outgoing = layer.shift(next, progress);
            }
        }
        if !self.incoming.translate(incoming)
            || self
                .outgoing
                .as_ref()
                .is_some_and(|layer| !layer.translate(outgoing))
        {
            return false;
        }
        if self.floating {
            let opacity = (progress.min(1.0 - progress) * 5.0).clamp(0.0, 1.0);
            if SetLayeredWindowAttributes(
                self.host.0,
                windows::Win32::Foundation::COLORREF(0),
                (opacity * 255.0) as u8,
                LWA_ALPHA,
            )
            .is_err()
            {
                return false;
            }
        }
        if !IsWindowVisible(self.host.0).as_bool() {
            let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
        }
        true
    }

    /// 直接从最后一帧完成或回弹，不重新播放整段动画。
    unsafe fn settle(&self, next: bool, from: f32, commit: bool, fg: HWND) -> bool {
        animate(from, if commit { 1.0 } else { 0.0 }, |p| {
            GetForegroundWindow() == fg && self.present(next, p)
        })
    }
}

/// 两页始终相差一个屏宽，避免分别取整产生一像素裂缝。
fn offsets(width: i32, next: bool, progress: f32) -> (i32, i32) {
    let travel = if next { width } else { -width };
    let outgoing = -(travel as f32 * progress).round() as i32;
    (travel + outgoing, outgoing)
}

/// 首帧就位后开始计时。行程越短，松手后等待时间越短。
unsafe fn animate(from: f32, to: f32, mut frame: impl FnMut(f32) -> bool) -> bool {
    if !frame(from) {
        return false;
    }
    let start = Instant::now();
    let duration = 0.08 + 0.14 * (to - from).abs();
    loop {
        if DwmFlush().is_err() {
            return false;
        }
        let t = (start.elapsed().as_secs_f32() / duration).min(1.0);
        if !frame(from + (to - from) * t * t * (3.0 - 2.0 * t)) {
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

    /// 方向反转和非整数像素进度下，两页不能错开或依次离场。
    #[test]
    fn live_pages_share_an_edge_and_reverse_without_drift() {
        for width in [1365, 1920, 3840] {
            for left in [true, false] {
                let mut positions = Vec::new();
                for step in 0..=100 {
                    let (incoming, outgoing) = offsets(width, left, step as f32 / 100.0);
                    assert_eq!((incoming - outgoing).abs(), width);
                    assert_eq!(incoming.abs() + outgoing.abs(), width);
                    assert!((outgoing.abs() * 100 - width * step).abs() <= 50);
                    positions.push((incoming, outgoing));
                }
                for step in (0..=100).rev() {
                    assert_eq!(offsets(width, left, step as f32 / 100.0), positions[step]);
                }
            }
        }
    }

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

    /// 连续创建和释放预览，在同一帧左右取样，验证双向半滑、回弹、浮窗及最小化目标。
    #[test]
    #[ignore]
    fn native_two_page_preview() {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::System::{ProcessStatus::*, Threading::*};
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let area = win32::primary_monitor().unwrap().work;
            let width = area.right - area.left;
            let height = area.bottom - area.top;
            let make = |style| {
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    None,
                    WS_POPUP | WS_VISIBLE | WINDOW_STYLE(style),
                    area.left,
                    area.top,
                    width,
                    height,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap();
                let _ = UpdateWindow(hwnd);
                hwnd
            };
            let white = make(6);
            let black = make(4);
            let sample = || {
                for _ in 0..4 {
                    DwmFlush().unwrap();
                }
                let dc = GetDC(None);
                let colors = [-1, 1].map(|side| {
                    GetPixel(
                        dc,
                        area.left + width / 2 + side * width / 8,
                        area.top + height / 2,
                    )
                    .0
                });
                ReleaseDC(None, dc);
                colors
            };
            let resources = || {
                let mut counters = PROCESS_MEMORY_COUNTERS::default();
                GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    &mut counters,
                    size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                )
                .unwrap();
                (
                    GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
                    GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
                    counters.WorkingSetSize,
                )
            };
            let before = sample();
            let fg = GetForegroundWindow();
            let mut records = Vec::new();
            for mode in 0..3 {
                if mode == 1 {
                    let _ = ShowWindow(white, SW_SHOWMINNOACTIVE);
                } else if mode == 2 {
                    let _ = ShowWindow(white, SW_SHOWNOACTIVATE);
                    for h in [white, black] {
                        SetWindowPos(
                            h,
                            HWND_TOPMOST,
                            area.left + width / 4,
                            area.top + height / 4,
                            width / 2,
                            height / 2,
                            SWP_NOACTIVATE,
                        )
                        .unwrap();
                        let _ = UpdateWindow(h);
                    }
                }
                for left in [true, false] {
                    let slide = Slide::new(black, white).unwrap();
                    assert!(slide.outgoing.is_some());
                    // 停在不同进度逐帧取样，确认未松手时分界线随行程移动。
                    if mode == 0 {
                        for (progress, color) in
                            [(0.25, before[0]), (0.75, 0xffffff), (0.25, before[0])]
                        {
                            assert!(slide.present(left, progress));
                            assert_eq!(sample(), [color; 2]);
                        }
                    }
                    assert!(slide.present(left, 0.5));
                    let mid = sample();
                    assert!(slide.settle(left, 0.5, false, fg));
                    drop(slide);
                    let after = sample();
                    records.push((mode, left, mid, after));
                }
            }
            let start = resources();
            for _ in 0..30 {
                let slide = Slide::new(black, white).unwrap();
                assert!(slide.present(true, 0.5));
                DwmFlush().unwrap();
            }
            let end = resources();
            DestroyWindow(black).unwrap();
            DestroyWindow(white).unwrap();
            eprintln!(
                "半程及回弹取样 {records:?}，30 次预览前后 USER、GDI、工作集 {start:?} -> {end:?}"
            );
            assert_eq!((start.0, start.1), (end.0, end.1));
            for (mode, left, mid, after) in records {
                let mut expected = [before[0], 0xffffff];
                if !left {
                    expected.reverse();
                }
                assert_eq!(mid, expected, "模式 {mode}");
                assert_eq!(after, before);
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
            let slide = Slide::new(HWND::default(), white).unwrap();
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
            let play = slide.settle(false, 0.0, true, GetForegroundWindow());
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
                let cover = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(white, SW_RESTORE);
                // 测试窗与动画同线程，没有独立消息循环处理还原后的重绘。
                let _ = UpdateWindow(white);
                let restored = Slide::new(HWND::default(), white).unwrap();
                assert!(restored.settle(dx < 0, 0.0, true, GetForegroundWindow()));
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
