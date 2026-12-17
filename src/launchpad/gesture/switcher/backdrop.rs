//! 桌面、顶栏和还原交接使用本屏原尺寸像素副本，手势结束立即释放。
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
        let frame = Self::read(area)?;
        frame.present(0).ok()?;
        DwmFlush().ok()?;
        Some(frame)
    }

    /// 读取但不显示，避免下一页准备期间抢先盖住当前页面。
    pub(super) unsafe fn read(area: RECT) -> Option<Self> {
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
        Self::new(area, pixels)
    }

    /// 顶栏只传递独立像素副本，动画线程拥有自己的位图和窗口。
    pub(super) unsafe fn strip(area: RECT, data: &[u32]) -> Option<Self> {
        let mut pixels = DibTarget::default();
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        if w <= 0 || h <= 0 || data.len() != w as usize * h as usize || !pixels.ensure(w, h) {
            return None;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), pixels.ptr.cast(), data.len());
        Self::new(area, pixels)
    }

    unsafe fn new(area: RECT, pixels: DibTarget) -> Option<Self> {
        Some(Self {
            host: Host::new(area, WS_EX_LAYERED)?,
            pixels,
            area,
        })
    }

    /// 只在读取下层桌面的这一帧排除自身过渡窗，随后立即恢复正常录屏行为。
    pub(super) unsafe fn behind(&self) -> Option<Self> {
        SetWindowDisplayAffinity(self.host.0, WDA_EXCLUDEFROMCAPTURE).ok()?;
        let frame = DwmFlush().ok().and_then(|_| Self::read(self.area));
        let _ = SetWindowDisplayAffinity(self.host.0, WDA_NONE);
        frame
    }

    #[cfg(test)]
    pub(super) unsafe fn pixel(&self, x: i32, y: i32) -> u32 {
        GetPixel(self.pixels.mem_dc.unwrap(), x, y).0
    }

    /// 左移裁掉源图左侧，右移缩短右侧，保证负坐标副屏也不会越界。
    pub(super) unsafe fn present(&self, dx: i32) -> windows::core::Result<()> {
        // 完全移出时隐藏宿主，反向拖动时可再次显示；零宽位图不能交给系统。
        if dx.abs() >= self.pixels.w {
            let _ = ShowWindow(self.host.0, SW_HIDE);
            return Ok(());
        }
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
        )?;
        if !IsWindowVisible(self.host.0).as_bool() {
            let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    /// 两张整屏画面共用分界线，无法单独读取桌面时仍可推走旧页。
    pub(super) unsafe fn reveal_desktop(self, next: bool) {
        let incoming = self.behind();
        animate(0.0, 1.0, 0.0, |p| {
            let (dx, old) = super::offsets(self.pixels.w, next, p);
            self.present(old).is_ok()
                && incoming
                    .as_ref()
                    .is_none_or(|page| page.present(dx).is_ok())
        });
    }
}
