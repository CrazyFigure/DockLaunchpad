//! 跟手阶段仅改变合成位置。松手后才交接焦点、还原窗口并更新每屏顺序。
use super::*;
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
}

/// 高频移动只保留最新坐标，最多额外保留一次松手，避免 DWM 繁忙时积压旧帧。
#[derive(Default)]
struct Pending {
    motion: Option<Input>,
    end: Option<Input>,
}

impl Pending {
    fn push(&mut self, event: Input) {
        match event {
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

    fn pop(&mut self) -> Option<Input> {
        self.end.take().or_else(|| self.motion.take())
    }
}

static QUEUE: (Mutex<Pending>, Condvar) = (
    Mutex::new(Pending {
        motion: None,
        end: None,
    }),
    Condvar::new(),
);
static WORKER: OnceLock<()> = OnceLock::new();

fn submit(event: Input) {
    if matches!(event, Input::Cancel(_)) && WORKER.get().is_none() {
        return;
    }
    WORKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("gesture-switch".into())
            .spawn(run);
    });
    let (lock, wake) = &QUEUE;
    lock.lock().unwrap().push(event);
    wake.notify_one();
}

pub(crate) fn drag(source: Source, screen: isize, left: bool, cfg: &GesturesCfg, progress: f32) {
    submit(Input::Drag(
        Route::new(source, screen, left, cfg),
        progress.clamp(0., 0.96),
    ));
}

pub(crate) fn release(source: Source, screen: isize, left: bool, cfg: &GesturesCfg) {
    submit(Input::Release(Route::new(source, screen, left, cfg)));
}

pub(crate) fn cancel(source: Source) {
    submit(Input::Cancel(source));
}

type Orders = HashMap<(isize, bool), SwipeSeries>;

/// 输入坐标可以合并或突跳，画面每秒最多移动三屏，掉帧后单帧最多追赶 8%。
fn advance(current: f32, goal: f32, seconds: f32) -> f32 {
    let limit = (seconds * 3.0).min(0.08);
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
    /// 每次手势只枚举一次。使用顺序副本，取消后不会消耗下一次连滑的位置。
    unsafe fn begin(orders: &mut Orders, route: Route) -> Option<Self> {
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
        let mut series = orders.get(&(screen, spaces)).cloned().unwrap_or_default();
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let owner = GetAncestor(fg, GA_ROOTOWNER);
        let (active, target, desktop) = if spaces {
            spaces::select(&mut series, *mon, fg, next)?
        } else {
            let (active, target) = select_app(&mut series, screen, owner, next)?;
            (active, target, None)
        };
        if GetForegroundWindow() != fg || (target == owner && !IsIconic(target).as_bool()) {
            return None;
        }
        let session = pages::Session::begin(screen);
        let slide = if desktop.is_some() {
            None
        } else {
            if !on_screen(target, screen) {
                return None;
            }
            Slide::new(active, target).map(|mut slide| {
                slide.prepare_pages(*mon, target, spaces && active.is_invalid());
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
                .map_or(1.0 / 60.0, |last| (now - last).as_secs_f32());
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

    unsafe fn finish(mut self, orders: &mut Orders, commit: bool) {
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
            // 最小化目标先展示合成器保留的画面，确认后再还原，取消时完全不动真实窗口。
            let mut cover = None;
            if IsIconic(target).as_bool() {
                // 还原会改变实时缩略图尺寸，并叠加系统的放大动画。仅在此期间固定已滑到位的末帧。
                cover = self
                    .slide
                    .as_ref()
                    .and_then(|s| backdrop::Backdrop::capture(s.area));
                if !self.valid() || !crate::dock::items::activate_window(target, false) {
                    return;
                }
                let deadline = Instant::now() + Duration::from_millis(300);
                while IsIconic(target).as_bool() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if IsIconic(target).as_bool() || !on_screen(target, screen) {
                    return;
                }
                let _ = DwmFlush();
            }
            if GetForegroundWindow() == self.fg {
                activate_visible(target, self.fg, self.slide.is_some());
            }
            if self.slide.as_ref().is_some_and(|s| s.bars.is_some())
                && crate::dock::items::window_is_active(target, GetForegroundWindow())
            {
                pages::handoff();
                let _ = DwmFlush();
            }
            if cover.is_some() {
                // 覆盖系统还原过渡，切走焦点时立即让出画面。先撤下旧尺寸的实时层。
                self.slide = None;
                let until = Instant::now() + Duration::from_millis(200);
                while Instant::now() < until
                    && crate::dock::items::window_is_active(target, GetForegroundWindow())
                {
                    std::thread::sleep(Duration::from_millis(8));
                }
                let _ = DwmFlush();
            }
        }
        self.series.last = Some((target, Instant::now()));
        orders.insert((screen, spaces), self.series);
    }
}

/// 空闲时无限等待。持有宿主窗口时泵送消息，并在丢失抬手包后释放缩略图。
fn run() {
    let mut orders = Orders::new();
    let mut preview: Option<Preview> = None;
    let mut tracking = None;
    let mut last = Instant::now();
    loop {
        let (lock, wake) = &QUEUE;
        let event = {
            let mut pending = lock.lock().unwrap();
            if pending.motion.is_none()
                && pending.end.is_none()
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
            pending.pop()
        };
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = DispatchMessageW(&msg);
            }
            if preview.as_ref().is_some_and(|p| !p.valid()) {
                preview = None;
            }
            match event {
                Some(Input::Drag(route, progress)) => {
                    last = Instant::now();
                    if tracking != Some(route) {
                        drop(preview.take());
                        preview = Preview::begin(&mut orders, route);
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
                        preview = Preview::begin(&mut orders, route);
                    }
                    if let Some(p) = preview.take() {
                        p.finish(&mut orders, true);
                    }
                    tracking = None;
                }
                Some(Input::Cancel(source)) if tracking.is_some_and(|r| r.source == source) => {
                    if let Some(p) = preview.take() {
                        p.finish(&mut orders, false);
                    }
                    tracking = None;
                }
                None if last.elapsed() > Duration::from_secs(4) => {
                    preview = None;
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

    #[test]
    fn latest_motion_is_bounded_and_release_survives_next_drag() {
        let cfg = GesturesCfg::default();
        let route = Route::new(Source::Pad, 7, true, &cfg);
        let mut pending = Pending::default();
        for i in 0..1000 {
            pending.push(Input::Drag(route, i as f32));
        }
        assert!(matches!(pending.pop(), Some(Input::Drag(_, 999.0))));
        pending.push(Input::Drag(route, 0.4));
        pending.push(Input::Release(route));
        pending.push(Input::Drag(route, 0.2));
        assert!(matches!(pending.pop(), Some(Input::Release(_))));
        assert!(matches!(pending.pop(), Some(Input::Drag(_, 0.2))));
        assert!(pending.pop().is_none());
    }
}
