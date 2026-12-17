//! 桌面、顶栏和还原交接使用本屏原尺寸像素副本，手势结束立即释放。
use super::{animate, Host};
use crate::ui::DibTarget;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(super) struct Backdrop {
    host: Host,
    pixels: DibTarget,
    area: RECT,
    // 透明 Dock 的边界是整屏，不能按自身宽度判断移出。
    dock_screen: Option<RECT>,
    // 单屏可直接平移已上传的位图，多屏仍裁切以免盖到相邻显示器。
    move_only: bool,
}

impl Backdrop {
    /// 在系统改变窗口状态之前提交完整首帧。截图只留在本次动画的内存中。
    pub(super) unsafe fn capture(area: RECT) -> Option<Self> {
        let frame = Self::read(area)?;
        frame.present(0).ok()?;
        DwmFlush().ok()?;
        Some(frame)
    }

    /// 切回桌面前先单独合成要滑出的应用，避免将悬浮工具也烘入旧页，
    /// 否则移到半程会同时看见移动的副本和真实悬浮窗。
    pub(super) unsafe fn capture_app(area: RECT, source: Option<HWND>) -> Option<Self> {
        let page = source.and_then(|hwnd| super::Slide::new(HWND::default(), hwnd));
        if let Some(slide) = page.as_ref() {
            if slide.present(true, 1.0) {
                let _ = DwmFlush();
            }
        }
        Self::capture(area)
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

    /// 保留 Dock 预乘透明度，使用本屏边界裁剪两侧的横向位移。
    pub(super) unsafe fn dock(area: RECT, data: &[u32], screen: RECT) -> Option<Self> {
        let mut frame = Self::strip(area, data)?;
        frame.dock_screen = Some(screen);
        frame.move_only = false;
        Some(frame)
    }

    unsafe fn new(area: RECT, pixels: DibTarget) -> Option<Self> {
        Some(Self {
            host: Host::new(area, WS_EX_LAYERED)?,
            pixels,
            area,
            dock_screen: None,
            move_only: GetSystemMetrics(SM_CMONITORS) == 1
                && area.left == 0
                && area.right == GetSystemMetrics(SM_CXSCREEN),
        })
    }

    #[cfg(test)]
    pub(super) unsafe fn recordable(&self) -> bool {
        let mut affinity = 0;
        GetWindowDisplayAffinity(self.host.0, &mut affinity).is_ok() && affinity == WDA_NONE.0
    }

    #[cfg(test)]
    pub(super) unsafe fn pixel(&self, x: i32, y: i32) -> u32 {
        GetPixel(self.pixels.mem_dc.unwrap(), x, y).0
    }

    /// 左移裁掉源图左侧，右移缩短右侧，保证负坐标副屏也不会越界。
    pub(super) unsafe fn present(&self, dx: i32) -> windows::core::Result<()> {
        // 完全移出时隐藏宿主，反向拖动时可再次显示；零宽位图不能交给系统。
        let bounds = self.dock_screen.unwrap_or(self.area);
        let left = (self.area.left + dx).max(bounds.left);
        let right = (self.area.right + dx).min(bounds.right);
        if right <= left {
            let _ = ShowWindow(self.host.0, SW_HIDE);
            return Ok(());
        }
        // 单屏整页只上传一次，避免每帧重新拷贝数十 MB 造成顶栏与正文错帧。
        if self.move_only && IsWindowVisible(self.host.0).as_bool() {
            return SetWindowPos(
                self.host.0,
                HWND::default(),
                self.area.left + dx,
                self.area.top,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
        let dst = POINT {
            x: if self.move_only {
                self.area.left + dx
            } else {
                left
            },
            y: self.area.top,
        };
        let src = POINT {
            x: dst.x - self.area.left - dx,
            y: 0,
        };
        let size = SIZE {
            cx: if self.move_only {
                self.pixels.w
            } else {
                right - left
            },
            cy: self.pixels.h,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        UpdateLayeredWindow(
            self.host.0,
            None,
            Some(&dst),
            Some(&size),
            self.pixels.mem_dc.unwrap_or_default(),
            Some(&src),
            COLORREF(0),
            self.dock_screen.map(|_| &blend as *const _),
            if self.dock_screen.is_some() {
                ULW_ALPHA
            } else {
                ULW_OPAQUE
            },
        )?;
        if !IsWindowVisible(self.host.0).as_bool() {
            let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    /// 直接揭开已在副本下就绪的真实桌面。切勿对整屏设置录制排除，否则录屏中会先闪出桌面。
    pub(super) unsafe fn reveal_desktop(
        self,
        next: bool,
        bar: Option<Self>,
        dock: Option<super::pages::DockPage>,
    ) {
        animate(0.0, 1.0, 0.0, |p| {
            let (dx, old) = super::offsets(self.pixels.w, next, p);
            self.present(old).is_ok()
                && dock.as_ref().is_none_or(|d| d.present(dx, old))
                && bar.as_ref().is_none_or(|strip| strip.present(dx).is_ok())
        });
    }
}
