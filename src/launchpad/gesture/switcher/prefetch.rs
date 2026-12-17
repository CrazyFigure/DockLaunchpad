//! 在切窗线程空闲时按屏预选，不移动正式游标，也不持有窗口图像。
use super::*;
use crate::topbar::color_sync::{self, Rgb};

impl Candidates {
    /// 只在刷新队列或预测失效时读取本屏窗口。
    pub(super) unsafe fn read(mon: win32::MonitorInfo, fg: HWND, spaces: bool) -> Option<Self> {
        if spaces {
            spaces::scan(mon, fg)
        } else {
            app_candidates(mon.hmonitor.0 as isize, GetAncestor(fg, GA_ROOTOWNER))
        }
    }

    /// 正式提交前只修改副本，反向和取消不会改变原有循环。
    pub(super) fn choose(&self, mut series: SwipeSeries, next: bool) -> Option<Choice> {
        let target = series.select(&self.apps, self.active, &self.recent, next, Instant::now())?;
        Some(Choice {
            active: self.active,
            target,
            series,
            hint: None,
        })
    }
}

pub(super) struct Choice {
    pub active: HWND,
    pub target: HWND,
    pub series: SwipeSeries,
    pub hint: Option<Rgb>,
}

struct Entry {
    next: bool,
    pid: u32,
    choice: Choice,
}

#[derive(Default)]
pub(super) struct Prepared {
    foreground: isize,
    current: isize,
    entries: Vec<Entry>,
}

impl Prepared {
    /// 不对后台应用发同步绘制请求。真实采样仍优先，只有缺失时才用系统标题栏颜色。
    pub(super) unsafe fn build(c: &Candidates, base: &SwipeSeries, fg: HWND, depth: usize) -> Self {
        let mut entries: Vec<Entry> = Vec::new();
        for next in [false, true] {
            let mut step = c.choose(base.clone(), next);
            for distance in 1..=depth {
                let Some(mut choice) = step.take() else { break };
                let target = choice.target;
                // 桌面提交必须取得最新的收起列表，不能使用预热时的旧窗口。
                if target.is_invalid() || target == c.active {
                    break;
                }
                let pid = crate::taskbar::window_pid(target);
                if pid == 0 {
                    break;
                }
                choice.hint = match entries.iter().find(|e| e.choice.target == target) {
                    Some(e) => e.choice.hint,
                    None => color_sync::caption_color_fallback(target),
                };
                if distance < depth {
                    let mut series = choice.series.clone();
                    step = series
                        .select(&c.apps, target, &[], next, Instant::now())
                        .map(|h| Choice {
                            active: target,
                            target: h,
                            series,
                            hint: None,
                        });
                }
                entries.push(Entry { next, pid, choice });
            }
        }
        Self {
            foreground: fg.0 as isize,
            current: c.active.0 as isize,
            entries,
        }
    }

    /// 仅在真实交接成功后允许使用第二步，不接受用户手动切到同一窗口时的旧顺序。
    pub(super) fn advance(&mut self, target: HWND) {
        self.entries.retain(|e| e.choice.active == target);
        self.current = target.0 as isize;
        self.foreground = self.current;
    }

    /// 起滑时复核目标身份、屏幕和最大化状态，窗口已关闭或移屏时重新选择。
    pub(super) unsafe fn take(
        &mut self,
        mon: win32::MonitorInfo,
        fg: HWND,
        next: bool,
        spaces: bool,
    ) -> Option<Choice> {
        if self.foreground != fg.0 as isize {
            return None;
        }
        let active = HWND(self.current as *mut _);
        if !active.is_invalid()
            && (!on_screen(active, mon.hmonitor.0 as isize)
                || IsIconic(active).as_bool()
                || !IsWindowVisible(active).as_bool()
                || (spaces && !spaces::expanded(active, mon)))
        {
            return None;
        }
        let i = self
            .entries
            .iter()
            .position(|e| e.next == next && e.choice.active == active)?;
        let entry = self.entries.swap_remove(i);
        let h = entry.choice.target;
        (crate::taskbar::window_pid(h) == entry.pid
            && IsWindowVisible(h).as_bool()
            && on_screen(h, mon.hmonitor.0 as isize)
            && if spaces {
                spaces::expanded(h, mon) && monitor::is_space_window(h, true)
            } else {
                monitor::is_restorable_app_window(h)
            })
        .then_some(entry.choice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 DWM 连滑，独立测试窗模拟当前节点，不切走用户前台。每两步之间模拟一次空闲预热。
    #[test]
    #[ignore]
    fn native_continuous_preview() {
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let mon = win32::primary_monitor().unwrap();
            let area = mon.work;
            let mut windows: Vec<_> = (0..7)
                .map(|i| {
                    let h = CreateWindowExW(
                        WS_EX_APPWINDOW,
                        w!("STATIC"),
                        w!("连续横滑测试"),
                        WS_POPUP | WINDOW_STYLE(if i % 2 == 0 { 4 } else { 6 }),
                        area.left,
                        area.top,
                        area.right - area.left,
                        area.bottom - area.top,
                        None,
                        None,
                        win32::hinstance(),
                        None,
                    )
                    .unwrap();
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    Host(h)
                })
                .collect();
            let ids: Vec<_> = windows.iter().map(|w| w.0).collect();
            let read = |active| {
                let mut c = Candidates::read(mon, active, true).unwrap();
                c.apps.retain(|(_, h)| ids.contains(h));
                assert_eq!(c.apps.len(), ids.len());
                c.recent.clear();
                c.active = active;
                c
            };
            let initial = read(ids[0]);
            let mut base = SwipeSeries::default();
            sync_members(&mut base.order, &initial.apps);
            for depth in [0, 1, 2, 2, 1, 0] {
                let mut series = base.clone();
                let mut active = ids[0];
                let mut prepared = Prepared::default();
                let mut warm = Vec::new();
                let mut lookup = Vec::new();
                let mut first = Vec::new();
                let mut hits = 0;
                for (i, next) in [true, true, true, true, false, false, true, false]
                    .into_iter()
                    .enumerate()
                {
                    if depth > 0 && i % 2 == 0 {
                        let start = Instant::now();
                        prepared = Prepared::build(&read(active), &series, active, depth);
                        warm.push(start.elapsed().as_micros());
                    }
                    let start = Instant::now();
                    let choice = prepared.take(mon, active, next, true);
                    hits += usize::from(choice.is_some());
                    let choice = choice
                        .unwrap_or_else(|| read(active).choose(series.clone(), next).unwrap());
                    let target = choice.target;
                    let _hint = choice
                        .hint
                        .or_else(|| color_sync::caption_color_fallback(target));
                    lookup.push(start.elapsed().as_micros());
                    let slide = Slide::new(active, target).unwrap();
                    assert!(slide.present(next, 0.05));
                    DwmFlush().unwrap();
                    first.push(start.elapsed().as_micros());
                    assert!(animate(0.05, 1.0, DRAG_SPEED, |p| slide.present(next, p)));
                    let expected = initial.apps.iter().position(|(_, h)| *h == active).unwrap();
                    let offset = if next { ids.len() - 1 } else { 1 };
                    assert_eq!(target, initial.apps[(expected + offset) % ids.len()].1);
                    prepared.advance(target);
                    series = choice.series;
                    active = target;
                    drop(slide);
                }
                // 每对连滑只在开始时补充预测，最后一对立即反向，应安全退回实时选择。
                assert_eq!(hits, [0, 4, 7][depth]);
                eprintln!(
                    "depth={depth} hits={hits} warm={warm:?} lookup={lookup:?} first={first:?}"
                );
            }
            // 验证手动换前台、移屏、失效窗口和已回收句柄都不能命中原预测。
            let plan = || Prepared::build(&initial, &base, ids[0], 2);
            assert!(plan().take(mon, ids[1], true, true).is_none());
            let mut other = mon;
            other.hmonitor = Default::default();
            assert!(plan().take(other, ids[0], true, true).is_none());
            let mut reused = plan();
            for entry in &mut reused.entries {
                entry.pid = 0;
            }
            assert!(reused.take(mon, ids[0], true, true).is_none());
            let mut closed = plan();
            let target = closed.take(mon, ids[0], true, true).unwrap().target;
            let mut stale = plan();
            windows.retain(|h| h.0 != target);
            assert!(stale.take(mon, ids[0], true, true).is_none());
        }
    }
}
