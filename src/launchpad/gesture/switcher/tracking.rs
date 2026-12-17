//! 跟手阶段仅改变合成位置。松手后才交接焦点、还原窗口并更新每屏顺序。
use super::*;
mod handoff;
use crate::config::GesturesCfg;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Mouse,
    Pad,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Route {
    source: Source,
    screen: isize,
    left: bool,
    next: bool,
    spaces: bool,
}

impl Route {
    // 反转设置只改变选中哪个窗口，画面始终跟随手的方向。
    fn new(source: Source, screen: isize, left: bool, cfg: &GesturesCfg) -> Self {
        Self {
            source,
            screen,
            left,
            next: left ^ cfg.swap_lr,
            spaces: cfg.window_spaces,
        }
    }
}

enum Input {
    Drag(Route, f32),
    Release(Route),
    Cancel(Source),
    Refresh(bool),
}

/// 只合并未结束手势的移动帧。每次确认都对应一次循环切换，不能被后一次松手覆盖。
#[derive(Default)]
struct Pending {
    motion: Option<Input>,
    ends: VecDeque<Input>,
    // 高频窗口通知合并为最后一次模式，实际手势始终优先。
    refresh: Option<bool>,
    invalidate: bool,
}

impl Pending {
    fn push(&mut self, event: Input) {
        match event {
            Input::Refresh(spaces) => self.refresh = Some(spaces),
            Input::Drag(..) => self.motion = Some(event),
            Input::Release(_) => {
                self.motion = None;
                self.ends.push_back(event);
            }
            Input::Cancel(source) => {
                if matches!(self.motion, Some(Input::Drag(route, _)) if route.source == source) {
                    self.motion = None;
                }
                // 已确认的动作不受后续取消影响。连续未匹配的轨迹只需通知一次。
                if self.ends.iter().any(|end| match end {
                    Input::Release(_) => true,
                    Input::Cancel(last) => *last == source,
                    _ => false,
                }) {
                    return;
                }
                self.ends.push_back(event);
            }
        }
    }

    /// 连滑可能已经抬手，队列仅保留确认包时也应尽早交接。
    fn next_swipe(&self) -> bool {
        self.motion.is_some() || self.ends.iter().any(|e| matches!(e, Input::Release(_)))
    }

    /// 预热不能插入跟手过程或排到已到达的下一划之前。
    fn pop(&mut self, tracking: bool) -> Option<Input> {
        self.ends
            .pop_front()
            .or_else(|| self.motion.take())
            .or_else(|| {
                if tracking {
                    None
                } else {
                    self.refresh.take().map(Input::Refresh)
                }
            })
    }
}

static QUEUE: (Mutex<Pending>, Condvar) = (
    Mutex::new(Pending {
        motion: None,
        ends: VecDeque::new(),
        refresh: None,
        invalidate: false,
    }),
    Condvar::new(),
);
static WORKER: OnceLock<()> = OnceLock::new();

/// 前台变化和成员变更通知只排队，主线程不计算邻居。
pub(crate) fn refresh(cfg: &GesturesCfg, invalidate: bool) {
    if cfg.enabled || cfg.touchpad {
        submit(Input::Refresh(cfg.window_spaces), invalidate);
    }
}

fn submit(event: Input, invalidate: bool) {
    if matches!(event, Input::Cancel(_)) && WORKER.get().is_none() {
        return;
    }
    WORKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("gesture-switch".into())
            .spawn(run);
    });
    let (lock, wake) = &QUEUE;
    let mut pending = lock.lock().unwrap();
    pending.invalidate |= invalidate;
    pending.push(event);
    drop(pending);
    wake.notify_one();
}

pub(crate) fn drag(source: Source, screen: isize, left: bool, cfg: &GesturesCfg, progress: f32) {
    submit(
        Input::Drag(
            Route::new(source, screen, left, cfg),
            progress.clamp(0., 1.0),
        ),
        false,
    );
}

pub(crate) fn release(source: Source, screen: isize, left: bool, cfg: &GesturesCfg) {
    submit(Input::Release(Route::new(source, screen, left, cfg)), false);
}

pub(crate) fn cancel(source: Source) {
    submit(Input::Cancel(source), false);
}

type Orders = HashMap<(isize, bool), SwipeSeries>;
type Plans = HashMap<(isize, bool), prefetch::Prepared>;

/// 本屏只枚举一次。连滑已到达时停止预热其余屏幕，由实时路径接管。
unsafe fn prepare(orders: &Orders, plans: &mut Plans, spaces: bool) {
    plans.clear();
    let fg = GetForegroundWindow();
    if fg.is_invalid() {
        return;
    }
    for mon in win32::all_monitors() {
        if QUEUE.0.lock().unwrap().next_swipe() || GetForegroundWindow() != fg {
            break;
        }
        let key = (mon.hmonitor.0 as isize, spaces);
        if let Some(c) = Candidates::read(mon, fg, spaces) {
            let base = orders.get(&key).cloned().unwrap_or_default();
            plans.insert(key, prefetch::Prepared::build(&c, &base, fg, 2));
        }
    }
}

/// 低级钩子会吞掉右键按下，系统按键状态不能代表用户是否还在慢滑。
/// 保留长按预览，失去抬手包时仍有最终释放期限。
fn preview_expired(idle: Duration, mouse_tracking: bool) -> bool {
    idle >= Duration::from_secs(if mouse_tracking { 30 } else { 4 })
}

/// 每个合成帧检查一次，连划到达时让当前动画提前收尾。
pub(super) fn next_swipe() -> bool {
    QUEUE.0.lock().unwrap().next_swipe()
}

/// 合并输入可能让第一包已跨过半屏。先从边缘露出最多 5%，之后只平滑大跳变。
/// 正常小步和回拉直接跟手，大跨步按刷新间隔追赶，掉帧时也不跨过整个中段。
pub(super) fn drag_frame(current: f32, goal: f32, dt: f32) -> f32 {
    if goal <= current {
        return goal;
    }
    let step = if current == 0.0 {
        0.05
    } else {
        (dt * 6.5).clamp(0.01, 0.12)
    };
    goal.min(current + step)
}

struct Preview {
    route: Route,
    fg: HWND,
    target: HWND,
    desktop: Option<spaces::Scan>,
    series: SwipeSeries,
    slide: Option<Slide>,
    progress: f32,
    goal: f32,
    speed: f32,
    last_frame: Option<Instant>,
    // 所有画面释放后才恢复后台采样。
    _session: pages::Session,
}

impl Preview {
    /// 优先使用当前屏预选的相邻窗口，预测失效时实时枚举；只在交接成功后推进游标。
    unsafe fn begin(orders: &mut Orders, plans: &mut Plans, route: Route) -> Option<Self> {
        let Route {
            screen,
            spaces,
            next,
            ..
        } = route;
        let monitors = win32::all_monitors();
        orders.retain(|(id, mode), _| {
            *mode == spaces && monitors.iter().any(|m| m.hmonitor.0 as isize == *id)
        });
        let mon = monitors.iter().find(|m| m.hmonitor.0 as isize == screen)?;
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let key = (screen, spaces);
        let cached = plans
            .get_mut(&key)
            .and_then(|plan| plan.take(*mon, fg, next, spaces));
        let (choice, desktop) = if let Some(choice) = cached {
            (choice, None)
        } else {
            plans.remove(&key);
            let candidates = Candidates::read(*mon, fg, spaces)?;
            let series = orders.get(&key).cloned().unwrap_or_default();
            let choice = candidates.choose(series, next)?;
            let desktop = if choice.target.is_invalid() {
                candidates.desktop
            } else {
                None
            };
            (choice, desktop)
        };
        let prefetch::Choice {
            active,
            target,
            series,
            hint,
        } = choice;
        if GetForegroundWindow() != fg
            || (target == GetAncestor(fg, GA_ROOTOWNER) && !IsIconic(target).as_bool())
        {
            return None;
        }
        let session = pages::Session::begin(screen);
        let slide = if desktop.is_some() {
            None
        } else {
            if !on_screen(target, screen) {
                return None;
            }
            // 主线程可在 DWM 注册两张缩略图期间绘制顶栏。
            let bars = pages::Bars::request(*mon, target, hint);
            Slide::new(active, target).map(|mut slide| {
                slide.bars = bars.and_then(|rx| pages::Bars::receive(rx));
                if spaces && active.is_invalid() {
                    slide.prepare_desktop(*mon);
                }
                // 常驻模式只平移工作区内的缩略图，其他模式按目标页显隐合成 Dock。
                if !pages::fixed(screen) {
                    slide.dock = pages::DockPage::request(
                        *mon,
                        !spaces::expanded(target, *mon),
                        slide.desktop.is_some(),
                    );
                }
                slide
            })
        };
        Some(Self {
            _session: session,
            route,
            fg,
            target,
            desktop,
            series,
            slide,
            progress: 0.0,
            goal: 0.0,
            speed: 0.0,
            last_frame: None,
        })
    }

    /// 丢失焦点时停止预览，不能把另一个应用的输入当作本次手势的确认。
    unsafe fn valid(&self) -> bool {
        GetForegroundWindow() == self.fg
            && (self.desktop.is_some()
                || (IsWindowVisible(self.target).as_bool()
                    && on_screen(self.target, self.route.screen)))
    }

    /// 只追最新坐标。尚未到位时继续提交合成帧，松手、取消和新坐标优先。
    fn catching_up(&self) -> bool {
        self.slide.is_some() && self.progress != self.goal
    }

    unsafe fn update(&mut self) {
        if let Some(slide) = &self.slide {
            let now = Instant::now();
            let dt = self
                .last_frame
                .map_or(FIRST_STEP, |last| (now - last).as_secs_f32());
            let progress = drag_frame(self.progress, self.goal, dt);
            if slide.present(self.route.left, progress) && DwmFlush().is_ok() {
                self.speed = (progress - self.progress) / dt.max(0.001);
                self.progress = progress;
                self.last_frame = Some(now);
            } else {
                self.slide = None;
            }
        }
    }

    unsafe fn finish(mut self, orders: &mut Orders, plans: &mut Plans, commit: bool) {
        if !self.valid() {
            return;
        }
        let Route {
            screen,
            spaces,
            left,
            ..
        } = self.route;
        let target = self.target;
        if let Some(slide) = &self.slide {
            // 停住再松手时，之前的移动速度已失效。
            let speed = if self
                .last_frame
                .is_some_and(|at| at.elapsed() < Duration::from_millis(60))
            {
                self.speed
            } else {
                0.0
            };
            if !slide.settle(left, self.progress, speed, commit, self.fg) {
                self.slide = None;
            }
        }
        if !commit || !self.valid() {
            return;
        }
        if let Some(scan) = self.desktop {
            spaces::commit_desktop(scan, self.fg, left);
        } else {
            if !(if spaces {
                monitor::is_space_window(target, true)
            } else {
                monitor::is_restorable_app_window(target)
            }) {
                return;
            }
            let restoring = IsIconic(target).as_bool();
            let has_bar = self.slide.as_ref().is_some_and(|s| s.bars.is_some());
            // 先把已合成的末帧固定下来。窗口异步还原时，缩略图可能暂时为空或变成系统动画。
            let cover = if restoring {
                self.slide.as_ref().and_then(|s| {
                    let mut area = s.area;
                    if has_bar {
                        area.top = win32::monitor_of_window(target)?.rect.top;
                    }
                    backdrop::Backdrop::capture(area)
                })
            } else {
                None
            };
            if !self.valid() {
                return;
            }
            if restoring {
                if !crate::dock::items::activate_window(target, false) {
                    return;
                }
                if cover.is_some() {
                    self.slide = None;
                }
            }
            // 原窗口仍在前台或应用未完成重绘时，不因单次焦点波动撤走画面。
            if !handoff::wait(target, self.fg, screen, restoring, next_swipe) {
                return;
            }
            // 常驻模式没有顶栏副本，焦点交接仍需在原位置刷新应用名。
            if (has_bar || pages::fixed(screen) || self.slide.as_ref().is_some_and(|s| s.dock.is_some()))
                && crate::dock::items::window_is_active(target, GetForegroundWindow())
            {
                let _ = pages::handoff(false);
                let _ = DwmFlush();
            }
        }
        // 以交接完成为界，手势自身产生的前台事件不参与手动重排。
        if let Some((_, end)) = &mut self.series.last {
            *end = Instant::now();
        }
        orders.insert((screen, spaces), self.series);
        // 下一划已在队列里时直接使用第二个邻居，否则空闲后补齐两边。
        if let Some(plan) = plans.get_mut(&(screen, spaces)) {
            plan.advance(target);
        }
    }
}

/// 空闲时无限等待。持有宿主窗口时泵送消息，并在丢失抬手包后释放缩略图。
fn run() {
    let mut orders = Orders::new();
    let mut plans = Plans::new();
    let mut preview: Option<Preview> = None;
    let mut tracking = None;
    let mut last = Instant::now();
    loop {
        let (lock, wake) = &QUEUE;
        let (event, invalidate) = {
            let mut pending = lock.lock().unwrap();
            if pending.motion.is_none()
                && pending.ends.is_empty()
                && (tracking.is_some() || pending.refresh.is_none())
                && !preview.as_ref().is_some_and(Preview::catching_up)
            {
                pending = if tracking.is_some() {
                    wake.wait_timeout(pending, Duration::from_millis(60))
                        .unwrap()
                        .0
                } else {
                    wake.wait(pending).unwrap()
                };
            }
            (
                pending.pop(tracking.is_some()),
                std::mem::take(&mut pending.invalidate),
            )
        };
        // 释放旧预测时不占用鼠标或触控板输入队列的锁。
        if invalidate {
            plans.clear();
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = DispatchMessageW(&msg);
            }
            if preview.as_ref().is_some_and(|p| !p.valid()) {
                preview = None;
            }
            match event {
                Some(Input::Refresh(spaces)) => prepare(&orders, &mut plans, spaces),
                Some(Input::Drag(route, progress)) => {
                    last = Instant::now();
                    if tracking != Some(route) {
                        drop(preview.take());
                        preview = Preview::begin(&mut orders, &mut plans, route);
                        tracking = Some(route);
                    }
                    if let Some(p) = preview.as_mut() {
                        p.goal = progress;
                    }
                }
                Some(Input::Release(route)) => {
                    // 快划可能在首帧显示前就已松手，仍按原来的完整动画切换。
                    if tracking != Some(route) {
                        drop(preview.take());
                        preview = Preview::begin(&mut orders, &mut plans, route);
                    }
                    if let Some(p) = preview.take() {
                        p.finish(&mut orders, &mut plans, true);
                    }
                    QUEUE.0.lock().unwrap().refresh.get_or_insert(route.spaces);
                    tracking = None;
                }
                Some(Input::Cancel(source)) if tracking.is_some_and(|r| r.source == source) => {
                    if let Some(p) = preview.take() {
                        p.finish(&mut orders, &mut plans, false);
                    }
                    if let Some(route) = tracking {
                        QUEUE.0.lock().unwrap().refresh.get_or_insert(route.spaces);
                    }
                    tracking = None;
                }
                None if tracking.is_some_and(|r| {
                    let idle = last.elapsed();
                    idle >= Duration::from_secs(4)
                        && preview_expired(
                            idle,
                            r.source == Source::Mouse
                                && super::super::STATE.lock().is_ok_and(|state| state.tracking),
                        )
                }) =>
                {
                    preview = None;
                    if let Some(route) = tracking {
                        QUEUE.0.lock().unwrap().refresh.get_or_insert(route.spaces);
                    }
                    tracking = None;
                }
                _ => {}
            }
            if let Some(p) = preview.as_mut().filter(|p| p.catching_up()) {
                p.update();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手动从 A 切到 B 后，默认右滑应返回 A，即使 C 的窗口层级更高。
    #[test]
    fn swipe_back_returns_to_previous_app_for_mouse_and_pad() {
        let now = Instant::now();
        let (a, b, c) = (HWND(1 as _), HWND(2 as _), HWND(3 as _));
        let apps = [("B".into(), b), ("C".into(), c), ("A".into(), a)];
        let recent = [(c, now - Duration::from_secs(1)), (a, now)];
        for source in [Source::Mouse, Source::Pad] {
            for swap_lr in [false, true] {
                let cfg = GesturesCfg {
                    swap_lr,
                    ..Default::default()
                };
                for left in [false, true] {
                    let route = Route::new(source, 7, left, &cfg);
                    let target = SwipeSeries::default().select(&apps, b, &recent, route.next, now);
                    assert_eq!(target, Some(if left == swap_lr { a } else { c }));
                }
            }
        }
    }

    #[test]
    fn held_mouse_keeps_preview_until_timeout() {
        assert!(!preview_expired(Duration::from_secs(8), true));
        assert!(preview_expired(Duration::from_secs(8), false));
        assert!(preview_expired(Duration::from_secs(30), true));
    }

    /// 普通输入、整屏突跳和中途折返共用同一条路径，追赶不依赖后续输入包。
    #[test]
    fn merged_drag_starts_at_edge_and_catches_up() {
        for hz in [30, 60, 120, 144, 240] {
            let dt = 1.0 / hz as f32;
            assert_eq!(drag_frame(0.0, 0.02, dt), 0.02);
            let mut p = drag_frame(0.0, 1.0, dt);
            assert_eq!(p, 0.05);
            assert_eq!(drag_frame(p, 0.06, dt), 0.06);
            assert_eq!(drag_frame(p, 0.01, dt), 0.01);
            let mut frames = 0;
            while p < 1.0 {
                let next = drag_frame(p, 1.0, dt);
                assert!(next > p && next - p <= 0.121);
                p = next;
                frames += 1;
            }
            assert!(frames >= 8 && frames <= (hz / 6).max(8));
        }
        assert!(drag_frame(0.01, 0.9, 0.5) <= 0.13);
    }

    /// 模拟合成线程忙于交接时，同向连划、反向和取消交错到达。
    #[test]
    fn burst_preserves_every_confirmation_and_latest_drag() {
        for source in [Source::Mouse, Source::Pad] {
            let mut pending = Pending::default();
            let route = Route::new(source, 7, true, &GesturesCfg::default());
            let directions = [true, true, false, true, false, false];
            for left in directions {
                let r = Route { left, ..route };
                pending.push(Input::Drag(r, 0.7));
                pending.push(Input::Release(r));
                pending.push(Input::Cancel(source));
            }
            pending.push(Input::Drag(route, 0.9));
            pending.push(Input::Drag(route, 0.3));
            for left in directions {
                assert!(pending.next_swipe());
                assert!(matches!(pending.pop(false), Some(Input::Release(r)) if r.left == left));
            }
            assert!(matches!(pending.pop(false), Some(Input::Drag(_, 0.3))));
            assert!(!pending.next_swipe());
            assert!(pending.pop(false).is_none());
        }
    }

    /// 在独立测试窗口上走实际合成和焦点交接，第二划在第一划已开始后到达。
    #[test]
    #[ignore]
    fn native_swipe_interrupts_settle() {
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let mon = win32::primary_monitor().unwrap();
            let screen = mon.hmonitor.0 as isize;
            let initial = GetForegroundWindow();
            let make = |style| {
                let h = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    w!("STATIC"),
                    w!("横滑交接测试"),
                    WS_POPUP | WINDOW_STYLE(style),
                    mon.work.left,
                    mon.work.top,
                    mon.work.right - mon.work.left,
                    mon.work.bottom - mon.work.top,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap();
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                Host(h)
            };
            let windows = [make(4), make(6)];
            // 单独运行时测试进程可能还没有前台权限，沿用实际切窗的激活路径。
            activate_visible(windows[0].0, initial, true);
            let mut times = [Vec::new(), Vec::new()];
            for i in 0..12 {
                let old = windows[i % 2].0;
                let target = windows[1 - i % 2].0;
                assert_eq!(GetForegroundWindow(), old);
                let slide = Slide::new(old, target).unwrap();
                let left = i % 2 == 0;
                let queued = i % 4 >= 2;
                let mut arrival = None;
                let route = Route::new(Source::Pad, screen, i % 3 == 0, &GesturesCfg::default());
                let start = Instant::now();
                assert!(animate(0.0, 1.0, 0.0, |p| {
                    if queued && arrival.is_none() && p >= 0.15 {
                        arrival = Some(Instant::now());
                        QUEUE.0.lock().unwrap().push(Input::Drag(route, 0.4));
                    }
                    slide.present(left, p)
                }));
                assert!(handoff::wait(target, old, screen, false, next_swipe));
                times[queued as usize].push(arrival.unwrap_or(start).elapsed().as_millis());
                if queued {
                    assert!(
                        matches!(QUEUE.0.lock().unwrap().pop(false), Some(Input::Drag(r, 0.4)) if r == route)
                    );
                }
            }
            let _ = SetForegroundWindow(initial);
            for group in &mut times {
                group.sort_unstable();
            }
            eprintln!("普通起滑至交接、连划到达至交接(ms) {times:?}");
            assert!(times[1][3] < times[0][3]);
        }
    }

    /// 连划已到达时先切窗；跟手期间的多次设置变动只采用最终模式。
    #[test]
    fn queued_swipe_precedes_idle_refresh() {
        let mut pending = Pending::default();
        let route = Route::new(Source::Mouse, 7, false, &GesturesCfg::default());
        pending.push(Input::Refresh(false));
        pending.push(Input::Release(route));
        pending.push(Input::Refresh(true));
        assert!(matches!(pending.pop(false), Some(Input::Release(_))));
        assert!(pending.pop(true).is_none());
        assert!(matches!(pending.pop(false), Some(Input::Refresh(true))));
        assert!(pending.pop(false).is_none());
    }

    #[test]
    fn latest_motion_is_bounded_and_release_survives_next_drag() {
        let cfg = GesturesCfg::default();
        let route = Route::new(Source::Pad, 7, true, &cfg);
        let mut pending = Pending::default();
        for i in 0..1000 {
            pending.push(Input::Drag(route, i as f32));
        }
        assert!(matches!(pending.pop(false), Some(Input::Drag(_, 999.0))));
        pending.push(Input::Drag(route, 0.4));
        pending.push(Input::Release(route));
        assert!(pending.next_swipe());
        pending.push(Input::Drag(route, 0.2));
        assert!(matches!(pending.pop(false), Some(Input::Release(_))));
        assert!(matches!(pending.pop(false), Some(Input::Drag(_, 0.2))));
        assert!(pending.pop(false).is_none());
    }
}
