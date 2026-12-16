//! 仅监听精确式触控板。收到可解析的真实接触帧后才临时接管系统横滑。
mod hid;
mod system;
use crate::launchpad::gesture::Gesture;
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
}

impl Swipe {
    /// 归一化到触控板宽高。三指同向超过板宽 9% 才触发，纵滑或第四指锁定至抬手。
    fn frame(
        &mut self,
        points: &mut [Finger],
        now: Instant,
        screen: impl FnOnce() -> Option<isize>,
    ) -> Option<(Gesture, isize)> {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) > Duration::from_millis(250))
            || points.is_empty()
        {
            *self = Self::default();
        }
        self.last = Some(now);
        if points.len() != 3 {
            self.blocked |= points.len() > 3 || self.start.is_some();
            return None;
        }
        if self.blocked {
            return None;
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
                self.blocked = true;
                return None;
            }
            dx += (p.x - s.x) / 3.;
            dy += (p.y - s.y).abs() / 3.;
        }
        if dy > 0.08 && dy > dx.abs() {
            self.blocked = true
        }
        if self.blocked || dx.abs() < 0.09 || dx.abs() < dy * 1.3 {
            return None;
        }
        self.blocked = true;
        if !points
            .iter()
            .zip(start)
            .all(|(p, s)| (p.x - s.x) * dx.signum() > 0.04)
        {
            return None;
        }
        Some((
            if dx < 0. {
                Gesture::Left
            } else {
                Gesture::Right
            },
            mon,
        ))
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
        if self.active || self.failed {
            recover(Some(std::process::id()));
        }
        self.device = None;
        self.active = false;
        self.failed = false;
        self.swipe = Swipe::default();
    }
    pub fn remove(&mut self, id: isize) {
        if self.device.as_ref().is_some_and(|d| d.id == id) {
            self.release()
        }
    }
    pub fn input(&mut self, param: LPARAM) -> Option<(Gesture, isize)> {
        if !self.enabled || self.failed {
            return None;
        }
        let packet = hid::Packet::read(param)?;
        if self.device.as_ref().map(|d| d.id) != Some(packet.id) {
            self.device = Some(hid::Device::open(packet.id)?);
            self.swipe = Swipe::default();
        }
        let device = self.device.as_mut()?;
        let mut result = None;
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
                    return None;
                }
            }
            let action = self.swipe.frame(points, Instant::now(), || {
                let mut pt = POINT::default();
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.ok()?;
                screen_at(pt)
            });
            // 用户在系统设置中重新指定横滑后停止识别，避免两边同时执行。
            if action.is_some() && !system::owns_swipes() {
                self.failed = true;
                recover(Some(std::process::id()));
                return None;
            }
            result = result.or(action);
        }
        result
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
        for (mon, dx, g) in [(1, -0.15, Gesture::Left), (2, 0.15, Gesture::Right)] {
            assert_eq!(s.frame(&mut fingers(0.5, 0.5), now, || Some(mon)), None);
            let mut moved = fingers(0.5 + dx, 0.52);
            moved.reverse();
            assert_eq!(s.frame(&mut moved, now, || Some(99)), Some((g, mon)));
            assert_eq!(s.frame(&mut fingers(0.2, 0.5), now, || Some(99)), None);
            s.frame(&mut [], now, || None);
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
            assert_eq!(
                s.frame(&mut fingers(0.7, 0.5), now, || None),
                Some((Gesture::Right, mon.hmonitor.0 as isize))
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
