//! 跟手阶段仅改变合成位置。松手后才交接焦点、还原窗口并更新每屏顺序。
use super::*;
mod handoff;
use crate::config::GesturesCfg;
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

/// 高频移动只保留最新坐标，最多额外保留一次松手，避免 DWM 繁忙时积压旧帧。
#[derive(Default)]
struct Pending {
    motion: Option<Input>,
    end: Option<Input>,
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
                self.end = Some(event);
            }
            Input::Cancel(source) => {
                if matches!(self.motion, Some(Input::Drag(route, _)) if route.source == source) {
                    self.motion = None;
                }
                if self.end.is_none() {
                    self.end = Some(event);
                }
            }
        }
    }

    /// 连滑可能已经抬手，队列仅保留确认包时也应尽早交接。
    fn next_swipe(&self) -> bool {
        self.motion.is_some() || matches!(self.end, Some(Input::Release(_)))
    }

    /// 预热不能插入跟手过程或排到已到达的下一划之前。
    fn pop(&mut self, tracking: bool) -> Option<Input> {
        self.end.take().or_else(|| self.motion.take()).or_else(|| {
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
        end: None,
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

/// 输入坐标可以合并或突跳，画面每秒最多移动三屏，掉帧后单帧最多追赶 8%。
fn advance(current: f32, goal: f32, seconds: f32) -> f32 {
    let limit = (seconds * DRAG_SPEED).min(0.08);
    goal.clamp(current - limit, current + limit)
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
    session: pages::Session,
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
                slide
            })
        };
        Some(Self {
            session,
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

    /// 输入停下后仍按合成帧追到目标位置，慢滑时直接跟手，松手或取消立即接管。
    fn catching_up(&self) -> bool {
        self.slide.is_some() && self.progress != self.goal
    }

    unsafe fn update(&mut self) {
        if let Some(slide) = &self.slide {
            let now = Instant::now();
            let dt = self
                .last_frame
                .map_or(FIRST_STEP, |last| (now - last).as_secs_f32());
            let progress = advance(self.progress, self.goal, dt);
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
            self.session.desktop();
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
            if !handoff::wait(target, self.fg, screen, restoring, || {
                QUEUE.0.lock().unwrap().next_swipe()
            }) {
                return;
            }
            if has_bar && crate::dock::items::window_is_active(target, GetForegroundWindow()) {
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
                && pending.end.is_none()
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

    /// 满屏停住后还能继续回拉，只有松手确认才交出前台。
    #[test]
    fn held_drag_can_reach_endpoint_and_reverse() {
        assert!(!preview_expired(Duration::from_secs(8), true));
        assert!(preview_expired(Duration::from_secs(8), false));
        assert!(preview_expired(Duration::from_secs(30), true));
        let end = advance(0.98, 1.0, 0.016);
        assert_eq!(end, 1.0);
        assert_eq!(advance(end, 0.97, 0.016), 0.97);
    }

    /// 合并成一次的整屏快划也要经过中间帧，慢速回拉则精确跟随输入。
    #[test]
    fn fast_drag_crosses_middle_at_each_refresh_rate() {
        for hz in [30, 60, 120, 144] {
            let mut p = 0.0;
            let mut middle = 0;
            for _ in 0..hz {
                p = advance(p, 0.96, 1.0 / hz as f32);
                if (0.25..0.75).contains(&p) {
                    middle += 1;
                }
            }
            assert!(middle >= hz / 7);
            assert_eq!(p, 0.96);
            assert_eq!(advance(p, 0.95, 1.0 / hz as f32), 0.95);
        }
        assert_eq!(advance(0.0, 0.96, 0.5), 0.08);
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
