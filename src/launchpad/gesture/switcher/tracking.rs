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

struct Preview {
    route: Route,
    fg: HWND,
    target: HWND,
    desktop: Option<spaces::Scan>,
    series: SwipeSeries,
    slide: Option<Slide>,
    progress: f32,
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
        let slide = if desktop.is_some() {
            None
        } else {
            if !on_screen(target, screen) {
                return None;
            }
            Slide::new(active, target)
        };
        Some(Self {
            route,
            fg,
            target,
            desktop,
            series,
            slide,
            progress: 0.0,
        })
    }

    /// 丢失焦点时停止预览，不能把另一个应用的输入当作本次手势的确认。
    unsafe fn valid(&self) -> bool {
        GetForegroundWindow() == self.fg
            && (self.desktop.is_some()
                || (IsWindowVisible(self.target).as_bool()
                    && on_screen(self.target, self.route.screen)))
    }

    unsafe fn update(&mut self, progress: f32) {
        if let Some(slide) = &self.slide {
            if slide.present(self.route.left, progress) && DwmFlush().is_ok() {
                self.progress = progress;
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
            if !slide.settle(left, self.progress, commit, self.fg) {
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
            // 最小化目标先展示合成器保留的画面，确认后再还原，取消时完全不动真实窗口。
            if IsIconic(target).as_bool() {
                if !crate::dock::items::activate_window(target, false) {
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
            if pending.motion.is_none() && pending.end.is_none() {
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
                        preview = Preview::begin(&mut orders, route);
                        tracking = Some(route);
                    }
                    if let Some(p) = preview.as_mut() {
                        p.update(progress);
                    }
                }
                Some(Input::Release(route)) => {
                    // 快划可能在首帧显示前就已松手，仍按原来的完整动画切换。
                    if tracking != Some(route) {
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
