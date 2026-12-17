//! 用四块鼠标穿透的壁纸小片修饰最大化窗口，不改动外部应用的窗口区域或样式。
use super::*;
use crate::{monitor::MaximizedWindow, topbar::color_sync, win32};
use windows::Win32::Graphics::Gdi::AC_SRC_ALPHA;

/// 圆角按逻辑像素缩放，仅覆盖工作区内侧。
const RADIUS_DP: i32 = 10;

#[derive(Default)]
pub(super) struct Corners {
    windows: [HWND; 4],
    layout: Option<(RECT, i32)>,
}

impl Drop for Corners {
    fn drop(&mut self) {
        for hwnd in self.windows {
            if !hwnd.is_invalid() {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

impl Dock {
    /// 使用 Shell 最新工作区，避免顶栏和 Dock 刚登记时沿用旧的最大化边界。
    pub(crate) fn sync_corners(&mut self, window: Option<&MaximizedWindow>) {
        let target = window
            .filter(|_| self.reserved_bottom.is_some())
            .and_then(|window| {
                let hwnd = HWND(window.hwnd as *mut _);
                let work = win32::monitor_info(self.monitor.hmonitor)?.work;
                let rect = crate::monitor::visible_window_rect(hwnd);
                // 跳过全屏、尚在还原动画中以及只覆盖部分工作区的普通窗口。
                let fits = rect.left.abs_diff(work.left) <= 1
                    && rect.top.abs_diff(work.top) <= 1
                    && rect.right.abs_diff(work.right) <= 1
                    && rect.bottom.abs_diff(work.bottom) <= 1;
                fits.then_some((hwnd, work))
            });
        self.corners.sync(self.monitor, target);
    }
}

impl Corners {
    pub(super) fn invalidate(&mut self) {
        self.layout = None;
    }

    /// 仅在壁纸、缩放或工作区改变时重新上传位图。被菜单或浮窗遮住的角单独隐藏。
    fn sync(&mut self, mon: MonitorInfo, target: Option<(HWND, RECT)>) {
        let radius = dp(RADIUS_DP, mon.dpi);
        let layout = target.map(|(_, work)| (work, radius));
        if let Some((work, _)) = layout.filter(|_| self.layout != layout) {
            let sample = color_sync::corner_sampler(mon.rect);
            let mut dib = DibTarget::default();
            if !dib.ensure(radius, radius) {
                return;
            }
            for (i, hwnd) in self.windows.iter_mut().enumerate() {
                if !paint(hwnd, &mut dib, work, i, &sample) {
                    *self = Self::default();
                    return;
                }
            }
            self.layout = layout;
        }
        for (i, &hwnd) in self.windows.iter().enumerate() {
            if hwnd.is_invalid() {
                continue;
            }
            unsafe {
                let visible = target.is_some_and(|(app, work)| {
                    let pt = origin(work, radius, i);
                    color_sync::point_belongs_to_window(app, pt.x + radius / 2, pt.y + radius / 2)
                });
                if visible != IsWindowVisible(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
            }
        }
    }
}

/// 低位表示右侧，高位表示底部。使用绝对坐标以兼容在主屏左侧的副屏。
fn origin(work: RECT, radius: i32, i: usize) -> POINT {
    POINT {
        x: if i & 1 == 0 {
            work.left
        } else {
            work.right - radius
        },
        y: if i & 2 == 0 {
            work.top
        } else {
            work.bottom - radius
        },
    }
}

/// 圆弧外露出壁纸，边界按像素中心距离进行一像素抗锯齿。
fn paint(
    hwnd: &mut HWND,
    dib: &mut DibTarget,
    work: RECT,
    i: usize,
    sample: &impl Fn(i32, i32) -> Rgb,
) -> bool {
    let r = dib.w;
    let pos = origin(work, r, i);
    let Some(mut surface) = dib.surface() else {
        return false;
    };
    surface.clear_rect_transparent(r, r);
    for y in 0..r {
        for x in 0..r {
            let dx = (if i & 1 == 0 { r - x } else { x + 1 }) as f32 - 0.5;
            let dy = (if i & 2 == 0 { r - y } else { y + 1 }) as f32 - 0.5;
            let alpha = (dx.hypot(dy) - r as f32 + 0.5).clamp(0.0, 1.0);
            if alpha > 0.0 {
                let c = sample(pos.x + x, pos.y + y);
                surface.blend(
                    x,
                    y,
                    (
                        c.r as f32 / 255.,
                        c.g as f32 / 255.,
                        c.b as f32 / 255.,
                        alpha,
                    ),
                );
            }
        }
    }
    unsafe {
        if hwnd.is_invalid() {
            let Ok(window) = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                windows::core::w!("Static"),
                None,
                WS_POPUP,
                pos.x,
                pos.y,
                r,
                r,
                None,
                None,
                win32::hinstance(),
                None,
            ) else {
                return false;
            };
            *hwnd = window;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        UpdateLayeredWindow(
            *hwnd,
            None,
            Some(&pos),
            Some(&SIZE { cx: r, cy: r }),
            dib.mem_dc.unwrap(),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

    /// 用左侧副屏和多档缩放核对四角边界。
    #[test]
    fn corner_positions_follow_work_area() {
        let work = RECT {
            left: -1920,
            top: -160,
            right: 0,
            bottom: 820,
        };
        for dpi in [96, 120, 144, 192] {
            let r = dp(RADIUS_DP, dpi);
            assert_eq!(origin(work, r, 0), POINT { x: -1920, y: -160 });
            assert_eq!(origin(work, r, 1), POINT { x: -r, y: -160 });
            assert_eq!(
                origin(work, r, 2),
                POINT {
                    x: -1920,
                    y: 820 - r
                }
            );
            assert_eq!(origin(work, r, 3), POINT { x: -r, y: 820 - r });
        }
    }

    /// 验证实际最大化边界、四角像素、命中穿透、遮挡及模式切换后的释放。
    #[test]
    #[ignore = "需要真实 Explorer 桌面，临时占用工作区"]
    fn native_maximized_corners() {
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        crate::app::tests::with_test_dock(|app| unsafe {
            let dock = &mut app.docks[0];
            let mon = dock.monitor;
            app.config.dock.hide_mode = "always".into();
            dock.relayout(&app.config.dock, &app.config.appearance);
            dock.sync_work_area(true, false);
            let work = win32::primary_monitor().unwrap().work;
            let r = dp(RADIUS_DP, mon.dpi);
            let make = |w, h| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                    windows::core::w!("Static"),
                    None,
                    // SS_NOTIFY 让白色测试窗参与鼠标命中，普通 Static 会直接穿透。
                    WS_POPUP | WS_VISIBLE | WINDOW_STYLE(6 | 0x100),
                    work.left,
                    work.top,
                    w,
                    h,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap()
            };
            let hwnd = make(work.right - work.left, work.bottom - work.top);
            let target = MaximizedWindow {
                hwnd: hwnd.0 as isize,
                monitor: mon.hmonitor.0 as isize,
                exe: "corner_test.exe".into(),
                rect: work,
            };
            let flush = || {
                for _ in 0..4 {
                    DwmFlush().unwrap();
                }
            };
            flush();
            let sample = color_sync::corner_sampler(mon.rect);
            // 预先检查测试窗本身可命中。重复同步验证小片不会遮住后续命中检测。
            assert_eq!(
                WindowFromPoint(POINT {
                    x: work.left + 5,
                    y: work.top + 5
                }),
                hwnd
            );
            dock.sync_corners(Some(&target));
            flush();
            dock.sync_corners(Some(&target));
            flush();
            let handles = dock.corners.windows;
            let dc = GetDC(None);
            let mut readings = Vec::new();
            for (i, window) in handles.iter().enumerate() {
                let pt = origin(work, r, i);
                let x = pt.x + if i & 1 == 0 { 0 } else { r - 1 };
                let y = pt.y + if i & 2 == 0 { 0 } else { r - 1 };
                let color = sample(x, y);
                let expected = color.r as u32 | (color.g as u32) << 8 | (color.b as u32) << 16;
                readings.push((
                    IsWindowVisible(*window).as_bool(),
                    WindowFromPoint(POINT { x, y }) == hwnd,
                    GetPixel(dc, x, y).0 == expected,
                    GetPixel(dc, pt.x + r / 2, pt.y + r / 2).0,
                ));
            }
            ReleaseDC(None, dc);
            let cover = make(3 * r, 3 * r);
            flush();
            dock.sync_corners(Some(&target));
            let covered = handles.map(|h| IsWindowVisible(h).as_bool());
            DestroyWindow(cover).unwrap();
            dock.sync_corners(None);
            let hidden = handles.iter().all(|h| !IsWindowVisible(*h).as_bool());
            app.config.dock.hide_mode = "smart_maximized".into();
            dock.relayout(&app.config.dock, &app.config.appearance);
            dock.sync_work_area(true, false);
            DestroyWindow(hwnd).unwrap();
            eprintln!("四角可见、穿透、边缘匹配壁纸及内部颜色 {readings:?}，遮挡后 {covered:?}");
            assert!(readings
                .iter()
                .all(|&(visible, hit, matches, inner)| visible
                    && hit
                    && matches
                    && inner == 0xffffff));
            assert_eq!(covered, [false, true, true, true]);
            assert!(hidden && handles.iter().all(|h| !IsWindow(*h).as_bool()));
        });
    }
}
