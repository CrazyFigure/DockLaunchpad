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

    unsafe fn new(area: RECT, pixels: DibTarget) -> Option<Self> {
        Some(Self {
            host: Host::new(area, WS_EX_LAYERED)?,
            pixels,
            area,
            move_only: GetSystemMetrics(SM_CMONITORS) == 1
                && area.left == 0
                && area.right == GetSystemMetrics(SM_CXSCREEN),
        })
    }

    /// 只在读取下层桌面的这一帧排除自身过渡窗，随后立即恢复正常录屏行为。
    unsafe fn behind(&self) -> Option<Self> {
        SetWindowDisplayAffinity(self.host.0, WDA_EXCLUDEFROMCAPTURE).ok()?;
        let frame = DwmFlush().ok().and_then(|_| Self::read(self.area));
        let _ = SetWindowDisplayAffinity(self.host.0, WDA_NONE);
        frame
    }

    /// 在当前画面的副本下合成目标窗口标题栏，读取像素后先撤下采样窗再释放副本。
    /// 不唤醒后台窗口，也不向可能无响应的应用同步发送绘图请求。
    pub(super) unsafe fn caption(
        target: HWND,
        work: RECT,
    ) -> Option<crate::topbar::color_sync::Rgb> {
        use crate::topbar::color_sync;
        let area = color_sync::caption_strip(work, 0);
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        // 按真实缩略图的边框偏移换算源坐标，不将整窗缩放到十像素高。
        let cover = Self::capture(area)?;
        let host = Host::new(area, WS_EX_NOREDIRECTIONBITMAP)?;
        let mut strip = super::Layer::new(host.0, target, work)?;
        let rect = strip.rect;
        let x = area.left - work.left - rect.left;
        let y = area.top - work.top - rect.top;
        if x < 0 || y < 0 || x + w > rect.right - rect.left || y + h > rect.bottom - rect.top {
            return None;
        }
        strip.bounds = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        strip.rect = RECT {
            left: -x,
            top: -y,
            right: rect.right - rect.left - x,
            bottom: rect.bottom - rect.top - y,
        };
        if !strip.translate(0) {
            return None;
        }
        SetWindowPos(
            host.0,
            cover.host.0,
            0,
            0,
            0,
            0,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
        .ok()?;
        // 等目标条带提交后再读，避免首帧读到桌面或原窗口的标题栏。
        DwmFlush().ok()?;
        let sampled = cover.behind()?;
        if !GdiFlush().as_bool() {
            return None;
        }
        let pixels = std::slice::from_raw_parts(sampled.pixels.ptr.cast::<u32>(), (w * h) as usize);
        // 如果采样窗仍未合成，整条像素会与遮罩完全相同。此时沿用已确认的颜色并在交接后校对。
        let original = std::slice::from_raw_parts(cover.pixels.ptr.cast::<u32>(), pixels.len());
        if pixels
            .iter()
            .zip(original)
            .all(|(a, b)| (a ^ b) & 0xffffff == 0)
        {
            return None;
        }
        color_sync::extract_dominant_strip_color(pixels, w, h, &vec![true; w as usize])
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
        if dx.abs() >= self.pixels.w {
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
        let offset = if self.move_only { 0 } else { dx };
        let dst = POINT {
            x: self.area.left + if self.move_only { dx } else { dx.max(0) },
            y: self.area.top,
        };
        let src = POINT {
            x: (-offset).max(0),
            y: 0,
        };
        let size = SIZE {
            cx: self.pixels.w - offset.abs(),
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

    /// 直接揭开已在副本下就绪的真实桌面。切勿对整屏设置录制排除，否则录屏中会先闪出桌面。
    pub(super) unsafe fn reveal_desktop(self, next: bool, bar: Option<Self>) {
        animate(0.0, 1.0, 0.0, |p| {
            let (dx, old) = super::offsets(self.pixels.w, next, p);
            self.present(old).is_ok() && bar.as_ref().is_none_or(|strip| strip.present(dx).is_ok())
        });
    }
}
