//! 窗口最小化或还原时，实时缩略图会改变尺寸或消失。仅在这两种交接期间保留本屏首帧。
use super::{animate, Host};
use crate::ui::DibTarget;
use windows::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(super) struct Backdrop {
    host: Host,
    pixels: DibTarget,
    area: RECT,
}

impl Backdrop {
    /// 在系统改变窗口状态之前提交完整首帧。截图只留在本次动画的内存中。
    pub(super) unsafe fn capture(area: RECT) -> Option<Self> {
        let mut pixels = DibTarget::default();
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        if w <= 0 || h <= 0 || !pixels.ensure(w, h) {
            return None;
        }
        let dc = pixels.mem_dc?;
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let copied = BitBlt(
            dc,
            0,
            0,
            w,
            h,
            screen,
            area.left,
            area.top,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(None, screen);
        copied.ok()?;
        let frame = Self {
            host: Host::new(area, WS_EX_LAYERED)?,
            pixels,
            area,
        };
        frame.present(0).ok()?;
        let _ = ShowWindow(frame.host.0, SW_SHOWNOACTIVATE);
        DwmFlush().ok()?;
        Some(frame)
    }

    /// 左移裁掉源图左侧，右移缩短右侧，保证负坐标副屏也不会越界。
    pub(super) unsafe fn present(&self, dx: i32) -> windows::core::Result<()> {
        let dst = POINT {
            x: self.area.left + dx.max(0),
            y: self.area.top,
        };
        let src = POINT {
            x: (-dx).max(0),
            y: 0,
        };
        let size = SIZE {
            cx: self.pixels.w - dx.abs(),
            cy: self.pixels.h,
        };
        UpdateLayeredWindow(
            self.host.0,
            None,
            Some(&dst),
            Some(&size),
            self.pixels.mem_dc.unwrap_or_default(),
            Some(&src),
            COLORREF(0),
            None,
            ULW_OPAQUE,
        )
    }

    /// 真实桌面已在首帧下方就绪，推走旧画面即可。末帧由宿主销毁直接露出桌面。
    pub(super) unsafe fn reveal_desktop(self, next: bool) {
        animate(0.0, 1.0, 0.0, |p| {
            let (_, dx) = super::offsets(self.pixels.w, next, p);
            dx.abs() == self.pixels.w || self.present(dx).is_ok()
        });
    }
}
