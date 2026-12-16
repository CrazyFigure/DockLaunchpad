//! 仅监听精确式触控板。收到可解析的真实接触帧后才临时接管系统横滑。
mod hid;
mod system;
use crate::launchpad::gesture::switcher::{self, Source};
use std::time::{Duration, Instant};
pub(crate) use system::recover;
use windows::Win32::{Foundation::*, UI::Input::*};

#[derive(Default)]
pub(crate) struct Pad {
    enabled: bool,
    device: Option<hid::Device>,
    active: bool,
    failed: bool,
    swipe: Swipe,
}

#[derive(Clone, Copy, Default)]
struct Finger {
    id: u32,
    x: f32,
    y: f32,
}

#[derive(Default)]
struct Swipe {
    start: Option<([Finger; 3], isize)>,
    blocked: bool,
    last: Option<Instant>,
    // 以板宽为单位，负值向左。抬手时按净位移和回拉幅度判断是否提交。
    tracking: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Drag(isize, bool, f32),
    Release(isize, bool),
    Cancel,
}

impl Swipe {
    /// 三指开始同向移动时预览，第一指离开时结算，剩余触点全部抬起前不再触发。
    fn frame(
        &mut self,
        points: &mut [Finger],
        now: Instant,
        screen: impl FnOnce() -> Option<isize>,
    ) -> Option<Motion> {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) > Duration::from_millis(500))
        {
            let cancel = self.tracking.is_some();
            *self = Self::default();
            if cancel {
                return Some(Motion::Cancel);
            }
        }
        self.last = Some(now);
        if points.len() < 3 {
            let result = self.tracking.take().map(|(dx, peak)| {
                if dx * peak.signum() >= 0.09_f32.max(peak.abs() * 0.72) {
                    Motion::Release(self.start.unwrap().1, peak < 0.)
                } else {
                    Motion::Cancel
                }
            });
            self.blocked |= self.start.is_some();
            if points.is_empty() {
                *self = Self::default();
            }
            return result;
        }
        if self.blocked {
            return None;
        }
        if points.len() > 3 {
            return self.reject();
        }
        points.sort_unstable_by_key(|p| p.id);
        let Some((start, mon)) = self.start else {
            self.start = Some(([points[0], points[1], points[2]], screen()?));
            return None;
        };
        let mut dx = 0.;
        let mut dy = 0.;
        for (p, s) in points.iter().zip(start) {
            if p.id != s.id {
                return self.reject();
            }
            dx += (p.x - s.x) / 3.;
            dy += (p.y - s.y).abs() / 3.;
        }
        if dy > 0.08 && dy > dx.abs() {
            return self.reject();
        }
        let mut peak = self.tracking.map_or(dx, |(_, peak)| peak);
        if self.tracking.is_none()
            && (dx.abs() < 0.04
                || dx.abs() < dy * 1.3
                || !points
                    .iter()
                    .zip(start)
                    .all(|(p, s)| (p.x - s.x) * dx.signum() > 0.02))
        {
            return None;
        }
        if dx * peak.signum() > peak.abs() {
            peak = dx;
        }
        // 维持原有三指同向约束，个别手指单独移动不得提交横滑。
        if dx.abs() >= 0.09
            && (dx.abs() < dy * 1.3
                || !points
                    .iter()
                    .zip(start)
                    .all(|(p, s)| (p.x - s.x) * peak.signum() > 0.04))
        {
            return self.reject();
        }
        self.tracking = Some((dx, peak));
        Some(Motion::Drag(
            mon,
            peak < 0.,
            ((dx * peak.signum() - 0.03) / 0.27).max(0.),
        ))
    }

    fn reject(&mut self) -> Option<Motion> {
        self.blocked = true;
        self.tracking.take().map(|_| Motion::Cancel)
    }
}

/// 与鼠标横滑相同，起点无有效屏幕时不回退到主屏。
fn screen_at(point: POINT) -> Option<isize> {
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    (!monitor.0.is_null()).then_some(monitor.0 as isize)
}

impl Pad {
    /// 注册后台原始输入，不吞鼠标消息。守护不可用时直接解除接管。
    pub fn enable(&mut self, hwnd: HWND, on: bool) {
        if self.enabled == on {
            return;
        }
        let raw = RAWINPUTDEVICE {
            usUsagePage: 13,
            usUsage: 5,
            dwFlags: if on {
                RIDEV_INPUTSINK | RIDEV_DEVNOTIFY
            } else {
                RIDEV_REMOVE
            },
            hwndTarget: if on { hwnd } else { HWND::default() },
        };
        let ok =
            unsafe { RegisterRawInputDevices(&[raw], size_of::<RAWINPUTDEVICE>() as u32).is_ok() };
        if !on {
            self.release();
        }
        self.enabled = on && ok;
    }
    fn release(&mut self) {
        self.reset_swipe();
        if self.active || self.failed {
            recover(Some(std::process::id()));
        }
        self.device = None;
        self.active = false;
        self.failed = false;
    }
    fn reset_swipe(&mut self) {
        if self.swipe.tracking.is_some() {
            switcher::cancel(Source::Pad);
        }
        self.swipe = Swipe::default();
    }
    pub fn remove(&mut self, id: isize) {
        if self.device.as_ref().is_some_and(|d| d.id == id) {
            self.release()
        }
    }
    pub fn input(&mut self, param: LPARAM, cfg: &crate::config::GesturesCfg) {
        if !self.enabled || self.failed {
            return;
        }
        let Some(packet) = hid::Packet::read(param) else {
            return;
        };
        if self.device.as_ref().map(|d| d.id) != Some(packet.id) {
            let Some(device) = hid::Device::open(packet.id) else {
                return;
            };
            self.device = Some(device);
            self.reset_swipe();
        }
        let Some(device) = self.device.as_mut() else {
            return;
        };
        for report in packet.reports() {
            let Some(points) = device.decode(report) else {
                continue;
            };
            if !self.active {
                if points.is_empty() {
                    continue;
                }
                self.active = system::acquire();
                if !self.active {
                    self.failed = true;
                    crate::log::log("无法确认触控板横滑接管，保留系统手势");
                    return;
                }
            }
            let started = self.swipe.tracking.is_some();
            let action = self.swipe.frame(points, Instant::now(), || {
                let mut pt = POINT::default();
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.ok()?;
                screen_at(pt)
            });
            // 只在进入预览和提交时核验接管状态，避免每帧读取注册表。
            if matches!(action, Some(Motion::Release(..)))
                || (!started && self.swipe.tracking.is_some())
            {
                if !system::owns_swipes() {
                    switcher::cancel(Source::Pad);
                    self.failed = true;
                    recover(Some(std::process::id()));
                    return;
                }
            }
            match action {
                Some(Motion::Drag(screen, left, p)) => {
                    switcher::drag(Source::Pad, screen, left, cfg, p)
                }
                Some(Motion::Release(screen, left)) => {
                    switcher::release(Source::Pad, screen, left, cfg)
                }
                Some(Motion::Cancel) => switcher::cancel(Source::Pad),
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fingers(x: f32, y: f32) -> [Finger; 3] {
        [0, 1, 2].map(|id| Finger {
            id,
            x: x + id as f32 * 0.1,
            y,
        })
    }

    #[test]
    fn locks_start_screen_and_fires_once_until_lift() {
        let mut s = Swipe::default();
        let now = Instant::now();
        for (mon, dx) in [(1, -0.15), (2, 0.15)] {
            assert_eq!(s.frame(&mut fingers(0.5, 0.5), now, || Some(mon)), None);
            let mut moved = fingers(0.5 + dx, 0.52);
            moved.reverse();
            let Some(Motion::Drag(screen, left, progress)) = s.frame(&mut moved, now, || Some(99))
            else {
                panic!()
            };
            assert_eq!((screen, left), (mon, dx < 0.));
            assert!((0.4..0.5).contains(&progress));
            assert_eq!(
                s.frame(&mut moved[..2], now, || None),
                Some(Motion::Release(mon, left))
            );
            assert_eq!(s.frame(&mut moved, now, || None), None);
            assert_eq!(s.frame(&mut [], now, || None), None);
        }
    }

    #[test]
    fn reversing_or_adding_a_finger_cancels_preview() {
        let now = Instant::now();
        for x in [0.54, 0.61, 0.68] {
            let mut s = Swipe::default();
            s.frame(&mut fingers(0.5, 0.5), now, || Some(1));
            assert!(matches!(
                s.frame(&mut fingers(0.68, 0.5), now, || None),
                Some(Motion::Drag(..))
            ));
            if x < 0.68 {
                assert!(matches!(
                    s.frame(&mut fingers(x, 0.5), now, || None),
                    Some(Motion::Drag(..))
                ));
                assert_eq!(s.frame(&mut [], now, || None), Some(Motion::Cancel));
            } else {
                assert_eq!(
                    s.frame(&mut [Finger::default(); 4], now, || None),
                    Some(Motion::Cancel)
                );
                assert_eq!(s.frame(&mut [], now, || None), None);
            }
        }
    }

    /// 用系统实际屏幕布局验证起点归属，无需挪动用户光标。
    #[test]
    fn native_monitor_routing() {
        let monitors = crate::win32::all_monitors();
        assert!(!monitors.is_empty());
        eprintln!("测试显示器数量 {}", monitors.len());
        for mon in monitors {
            let point = POINT {
                x: mon.rect.left + mon.width() / 2,
                y: mon.rect.top + mon.height() / 2,
            };
            let mut s = Swipe::default();
            let now = Instant::now();
            s.frame(&mut fingers(0.5, 0.5), now, || screen_at(point));
            s.frame(&mut fingers(0.7, 0.5), now, || None);
            assert_eq!(
                s.frame(&mut [], now, || None),
                Some(Motion::Release(mon.hmonitor.0 as isize, false))
            );
        }
    }

    /// 实际注册和注销原始输入，没有接触帧时不得更改系统设置。
    #[test]
    fn native_registration() {
        use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                crate::win32::hinstance(),
                None,
            )
            .unwrap();
            let mut pad = Pad::default();
            pad.enable(hwnd, true);
            assert!(pad.enabled && !pad.active);
            pad.enable(hwnd, false);
            assert!(!pad.enabled && !pad.active);
            DestroyWindow(hwnd).unwrap();
        }
    }

    #[test]
    fn rejects_vertical_diagonal_noise_and_changed_contacts() {
        let now = Instant::now();
        for (x, y) in [(0.5, 0.2), (0.5, 0.8), (0.62, 0.62), (0.53, 0.5)] {
            let mut s = Swipe::default();
            s.frame(&mut fingers(0.5, 0.5), now, || Some(1));
            assert!(s.frame(&mut fingers(x, y), now, || Some(1)).is_none());
        }
        for n in [2, 3, 4] {
            let mut s = Swipe::default();
            s.frame(&mut fingers(0.5, 0.5), now, || Some(1));
            let mut changed = vec![Finger::default(); n];
            s.frame(&mut changed, now, || Some(1));
            assert!(s.frame(&mut fingers(0.8, 0.5), now, || Some(1)).is_none());
        }
    }
}
