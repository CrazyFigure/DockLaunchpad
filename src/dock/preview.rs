//! Dock 悬停窗口预览浮窗：基于 DWM Thumbnail GPU 零拷贝合成实时预览窗口。
//!
//! 使用非分层 `WS_POPUP` 窗口配合 Win11 原生圆角与深浅模式适配；
//! 隐藏或关闭时立即注销全部缩略图句柄并释放 DIB 缓冲。

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
    DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, DeleteObject, EndPaint, InvalidateRect, HFONT, HGDIOBJ, PAINTSTRUCT,
    SRCCOPY,
};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Appearance;
use crate::dock::icons::{IconCache, DOCK_ICON_SRC_SIZE};
use crate::ui::*;
use crate::win32::{dp, get_x_lparam, get_y_lparam, wide_static, MonitorInfo};

pub const CLASS_PREVIEW: &str = "DockLaunchpadDockPreview";

static REGISTERED: AtomicBool = AtomicBool::new(false);

// 布局与拖动间隙容差共用同一逻辑像素值。
const CARD_GAP: i32 = 8;

#[derive(Clone)]
struct CardItem {
    hwnd: isize,
    title: String,
    minimized: bool,
    card_rect: RECT,
    close_rect: RECT,
    thumb_rect: RECT,
    thumb_handle: isize,
}

/// 预览卡片网格尺寸与排布参数（纯计算结果，便于单测验证边界）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreviewGrid {
    count: usize,
    cols: usize,
    pad: i32,
    gap: i32,
    card_w: i32,
    card_h: i32,
    title_h: i32,
    win_w: i32,
    win_h: i32,
}

/// 计算窗口预览卡片的网格排布：5 个以内保持单行，超出单行可用宽度时自动换行并限制在工作区高度内。
fn compute_preview_grid(win_count: usize, mon: MonitorInfo) -> PreviewGrid {
    let d = mon.dpi;
    let pad = dp(10, d);
    let gap = dp(CARD_GAP, d);
    let min_card_w = dp(136, d);
    let max_card_w = dp(208, d);
    let card_h = dp(148, d);
    let title_h = dp(28, d);
    let max_avail_w = (mon.work.right - mon.work.left - dp(24, d)).max(dp(240, d));
    let max_avail_h = (mon.work.bottom - mon.work.top - dp(120, d)).max(card_h + pad * 2);
    let max_cols = ((max_avail_w - pad * 2 + gap) / (min_card_w + gap)).max(1) as usize;
    let max_rows = ((max_avail_h - pad * 2 + gap) / (card_h + gap)).max(1) as usize;
    let count = win_count.min(max_cols * max_rows);
    let cols = count.min(max_cols).max(1);
    let rows = count.div_ceil(cols).max(1);
    let card_w = ((max_avail_w - pad * 2 - gap * (cols as i32 - 1).max(0)) / cols as i32)
        .clamp(min_card_w, max_card_w);
    let win_w = pad * 2 + cols as i32 * card_w + (cols as i32 - 1).max(0) * gap;
    let win_h = pad * 2 + rows as i32 * card_h + (rows as i32 - 1).max(0) * gap;
    PreviewGrid {
        count,
        cols,
        pad,
        gap,
        card_w,
        card_h,
        title_h,
        win_w,
        win_h,
    }
}

pub enum PreviewClick {
    None,
    Activate(isize),
    Move(isize, isize),
    Close(isize),
}

/// 弹出或更新窗口预览浮窗的请求参数。
pub struct PreviewRequest<'a> {
    pub app_ptr: *mut crate::app::App,
    pub dock_idx: usize,
    pub entry_idx: usize,
    pub exe_key: &'a str,
    pub windows: &'a [(isize, String)],
    pub anchor_cx: i32,
    pub anchor_top: i32,
    pub monitor: MonitorInfo,
    pub appearance: &'a Appearance,
    pub dock_dark: bool,
    pub pinned_by_click: bool,
}

pub struct WindowPreview {
    pub hwnd: HWND,
    pub visible: bool,
    pub dock_idx: Option<usize>,
    pub entry_idx: Option<usize>,
    /// 是否由左键单击 Dock 图标主动固定展开（true 时不随鼠标移出自动关闭）。
    pub pinned_by_click: bool,
    pub mouse_in: bool,
    dpi: u32,
    w: i32,
    h: i32,
    dark: bool,
    accent: (f32, f32, f32),
    exe_key: String,
    cards: Vec<CardItem>,
    hover_card: Option<usize>,
    hover_close: Option<usize>,
    pressed_card: Option<usize>,
    /// 按下后超过拖动阈值才进入排序，拖回原位也不激活窗口。
    press_origin: Option<(i32, i32)>,
    dragging: bool,
    pressed_close: Option<usize>,
    font: HFONT,
    font_sub: HFONT,
    target: DibTarget,
}

impl Default for WindowPreview {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            visible: false,
            dock_idx: None,
            entry_idx: None,
            pinned_by_click: false,
            mouse_in: false,
            dpi: 96,
            w: 0,
            h: 0,
            dark: false,
            accent: (0.04, 0.52, 1.0),
            exe_key: String::new(),
            cards: Vec::new(),
            hover_card: None,
            hover_close: None,
            pressed_card: None,
            press_origin: None,
            dragging: false,
            pressed_close: None,
            font: HFONT::default(),
            font_sub: HFONT::default(),
            target: DibTarget::default(),
        }
    }
}

fn ensure_class() {
    if REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(preview_proc),
            hInstance: crate::win32::hinstance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: wide_static(CLASS_PREVIEW),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

impl WindowPreview {
    fn ensure_window(&mut self, app_ptr: *mut crate::app::App, dpi: u32) -> bool {
        if !self.hwnd.0.is_null() && unsafe { IsWindow(self.hwnd).as_bool() } {
            if self.dpi != dpi {
                self.dpi = dpi;
                self.rebuild_fonts();
            }
            return true;
        }
        ensure_class();
        self.dpi = dpi;
        self.rebuild_fonts();
        unsafe {
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                wide_static(CLASS_PREVIEW),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                crate::win32::hinstance(),
                None,
            ) else {
                return false;
            };
            let pref = DWMWCP_ROUND.0 as u32;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const u32 as *const _, 4);
            let _ = DwmExtendFrameIntoClientArea(
                hwnd,
                &MARGINS {
                    cxLeftWidth: 0,
                    cxRightWidth: 0,
                    cyTopHeight: 0,
                    cyBottomHeight: 1,
                },
            );
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
            self.hwnd = hwnd;
            true
        }
    }

    fn rebuild_fonts(&mut self) {
        self.destroy_fonts();
        self.font = make_font(dp(12, self.dpi), 400);
        self.font_sub = make_font(dp(11, self.dpi), 400);
    }

    fn destroy_fonts(&mut self) {
        unsafe {
            for f in [self.font, self.font_sub] {
                if !f.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(f.0));
                }
            }
        }
        self.font = HFONT::default();
        self.font_sub = HFONT::default();
    }

    fn clear_thumbs(&mut self) {
        for c in &mut self.cards {
            if c.thumb_handle != 0 {
                unsafe {
                    let _ = DwmUnregisterThumbnail(c.thumb_handle);
                }
                c.thumb_handle = 0;
            }
        }
    }

    /// 当前预览浮窗是否处于“单击展开固定态”。
    pub fn is_click_open(&self) -> bool {
        self.visible && self.pinned_by_click
    }

    /// 判断当前预览浮窗是否正在展示指定 Dock 与应用槽位。
    pub fn matches_target(&self, dock_idx: usize, entry_idx: usize) -> bool {
        self.visible && self.dock_idx == Some(dock_idx) && self.entry_idx == Some(entry_idx)
    }

    /// 判断当前已渲染的窗口列表是否与目标窗口列表完全一致（用于无闪烁升级为单击固定态）。
    pub fn matches_windows(&self, windows: &[(isize, String)]) -> bool {
        self.cards.len() == windows.len()
            && self
                .cards
                .iter()
                .zip(windows.iter())
                .all(|(c, (h, title))| c.hwnd == *h && c.title == *title)
    }

    /// 将当前悬停预览浮窗平滑升级为单击固定态，避免关闭重开导致的缩略图闪烁。
    pub fn promote_to_click(&mut self) {
        if self.visible {
            self.pinned_by_click = true;
        }
    }

    /// 获取预览浮窗当前屏幕坐标矩形。
    pub fn screen_rect(&self) -> Option<RECT> {
        if !self.visible || self.hwnd.0.is_null() {
            return None;
        }
        crate::win32::window_rect(self.hwnd)
    }

    /// 打开或更新某个 Dock 条目的窗口缩略图浮窗。
    pub fn show_for(&mut self, req: PreviewRequest<'_>) {
        if req.windows.is_empty() {
            self.close();
            return;
        }
        if !self.ensure_window(req.app_ptr, req.monitor.dpi) {
            return;
        }
        self.cancel_press();
        self.clear_thumbs();
        self.cards.clear();
        self.dock_idx = Some(req.dock_idx);
        self.entry_idx = Some(req.entry_idx);
        self.pinned_by_click = req.pinned_by_click;
        self.exe_key = req.exe_key.to_string();
        self.dark = req.dock_dark;
        self.accent = accent_from_config(req.appearance);
        self.hover_card = None;
        self.hover_close = None;

        unsafe {
            let dark_val = u32::from(self.dark);
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const u32 as *const _,
                4,
            );
        }

        let d = req.monitor.dpi;
        let grid = compute_preview_grid(req.windows.len(), req.monitor);
        let w = grid.win_w;
        let h = grid.win_h;

        self.w = w;
        self.h = h;

        for (i, (hwnd_raw, title)) in req.windows.iter().take(grid.count).enumerate() {
            let col = i % grid.cols;
            let row = i / grid.cols;
            let cx0 = grid.pad + col as i32 * (grid.card_w + grid.gap);
            let cy0 = grid.pad + row as i32 * (grid.card_h + grid.gap);
            let card_rect = RECT {
                left: cx0,
                top: cy0,
                right: cx0 + grid.card_w,
                bottom: cy0 + grid.card_h,
            };
            let close_sz = dp(18, d);
            let close_rect = RECT {
                left: card_rect.right - dp(6, d) - close_sz,
                top: card_rect.top + (grid.title_h - close_sz) / 2,
                right: card_rect.right - dp(6, d),
                bottom: card_rect.top + (grid.title_h + close_sz) / 2,
            };
            let thumb_rect = RECT {
                left: card_rect.left + dp(6, d),
                top: card_rect.top + grid.title_h,
                right: card_rect.right - dp(6, d),
                bottom: card_rect.bottom - dp(6, d),
            };
            let src = HWND(*hwnd_raw as *mut _);
            let minimized = unsafe { IsIconic(src).as_bool() };
            let mut thumb_handle = 0isize;
            // 对所有窗口（含最小化窗口）尝试注册 DWM 缩略图，只有源尺寸确实不可用时才回退
            if let Ok(th) = unsafe { DwmRegisterThumbnail(self.hwnd, src) } {
                if let Ok(sz) = unsafe { DwmQueryThumbnailSourceSize(th) } {
                    if sz.cx > 1 && sz.cy > 1 {
                        thumb_handle = th;
                    } else {
                        unsafe {
                            let _ = DwmUnregisterThumbnail(th);
                        }
                    }
                } else {
                    unsafe {
                        let _ = DwmUnregisterThumbnail(th);
                    }
                }
            }
            self.cards.push(CardItem {
                hwnd: *hwnd_raw,
                title: title.clone(),
                minimized,
                card_rect,
                close_rect,
                thumb_rect,
                thumb_handle,
            });
        }

        let left = (req.anchor_cx - w / 2).clamp(
            req.monitor.work.left + 8,
            (req.monitor.work.right - w - 8).max(req.monitor.work.left + 8),
        );
        let top = (req.anchor_top - h - dp(6, d)).max(req.monitor.work.top + 8);

        self.visible = true;
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, left, top, w, h, SWP_NOACTIVATE | SWP_NOSENDCHANGING);
            self.sync_thumbnails();
            let _ = ShowWindow(self.hwnd, SW_SHOWNA);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// 拖动只改变显示顺序，命中检测与松手提交始终使用原始网格。
    fn pending_move(&self) -> Option<(usize, usize)> {
        let (from, to) = (self.pressed_card?, self.hover_card?);
        (self.dragging && from != to).then_some((from, to))
    }

    /// 等价于先移除源窗口再插入目标位置。标题和 DWM 画面共用此映射，跨行也按同一顺序让位。
    fn source_at(slot: usize, pending: Option<(usize, usize)>) -> usize {
        match pending {
            Some((from, to)) if slot == to => from,
            Some((from, to)) if from <= slot && slot < to => slot + 1,
            Some((from, to)) if to < slot && slot <= from => slot - 1,
            _ => slot,
        }
    }

    fn sync_thumbnails(&self) {
        let pending = self.pending_move();
        for (slot, c) in self.cards.iter().enumerate() {
            let handle = self.cards[Self::source_at(slot, pending)].thumb_handle;
            if handle == 0 {
                continue;
            }
            let avail_w = (c.thumb_rect.right - c.thumb_rect.left).max(1);
            let avail_h = (c.thumb_rect.bottom - c.thumb_rect.top).max(1);
            let dest = if let Ok(src_sz) = unsafe { DwmQueryThumbnailSourceSize(handle) } {
                if src_sz.cx > 0 && src_sz.cy > 0 {
                    let k = (avail_w as f32 / src_sz.cx as f32).min(avail_h as f32 / src_sz.cy as f32);
                    let dw = (src_sz.cx as f32 * k).round().max(1.0) as i32;
                    let dh = (src_sz.cy as f32 * k).round().max(1.0) as i32;
                    let dl = c.thumb_rect.left + (avail_w - dw) / 2;
                    let dt = c.thumb_rect.top + (avail_h - dh) / 2;
                    RECT {
                        left: dl,
                        top: dt,
                        right: dl + dw,
                        bottom: dt + dh,
                    }
                } else {
                    c.thumb_rect
                }
            } else {
                c.thumb_rect
            };
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                rcDestination: dest,
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(handle, &props);
            }
        }
    }

    pub fn close(&mut self) {
        self.cancel_press();
        self.clear_thumbs();
        self.cards.clear();
        self.dock_idx = None;
        self.entry_idx = None;
        self.pinned_by_click = false;
        self.mouse_in = false;
        self.hover_card = None;
        self.hover_close = None;

        if self.visible {
            self.visible = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.target.release();
    }

    pub fn destroy(&mut self) {
        self.close();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
        self.destroy_fonts();
    }

    pub fn has_press(&self) -> bool {
        self.pressed_card.is_some() || self.pressed_close.is_some()
    }

    /// 收起、刷新或丢失捕获时取消旧按下态，防止松手误操作新位置的窗口。
    fn cancel_press(&mut self) {
        let restore = self.pending_move().is_some();
        self.pressed_card = None;
        self.pressed_close = None;
        self.press_origin = None;
        self.dragging = false;
        // 捕获丢失时不会收到抬起消息，也要还原实时画面。
        if restore {
            self.sync_thumbnails();
        }
        unsafe {
            if !self.hwnd.is_invalid() && GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        let previous = self.pending_move();
        let was_dragging = self.dragging;
        if let Some((px, py)) = self.press_origin {
            // 阈值随屏幕 DPI 缩放，轻微抖动仍视为点击。
            self.dragging |= (x - px).abs().max((y - py).abs()) >= dp(5, self.dpi);
        }
        self.mouse_in = true;
        let mut hc = None;
        let mut hcl = None;
        for (i, c) in self.cards.iter().enumerate() {
            if x >= c.card_rect.left && x < c.card_rect.right && y >= c.card_rect.top && y < c.card_rect.bottom {
                hc = Some(i);
                if x >= c.close_rect.left && x < c.close_rect.right && y >= c.close_rect.top && y < c.close_rect.bottom {
                    hcl = Some(i);
                }
                break;
            }
        }
        if self.dragging {
            hcl = None;
            // 穿过卡片间隙时保持上一次预览，避免瞬间跳回原序。拖出网格则取消预览。
            if hc.is_none() {
                let gap = dp(CARD_GAP, self.dpi);
                hc = self.hover_card.filter(|&i| {
                    let r = self.cards[i].card_rect;
                    x >= r.left - gap && x < r.right + gap && y >= r.top - gap && y < r.bottom + gap
                });
            }
        }
        if hc != self.hover_card || hcl != self.hover_close || was_dragging != self.dragging {
            self.hover_card = hc;
            self.hover_close = hcl;
            if self.pending_move() != previous {
                self.sync_thumbnails();
            }
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn on_mouse_leave(&mut self) {
        let restore = self.pending_move().is_some();
        self.mouse_in = false;
        self.hover_card = None;
        self.hover_close = None;
        if restore {
            self.sync_thumbnails();
        }
        // 捕获中允许拖出后再返回，跨越卡片间隙时保持源卡片不变。
        if unsafe { GetCapture() } != self.hwnd {
            self.cancel_press();
        }
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// 记录预览卡片或关闭按钮按下态（Active 视觉反馈，并确保按下与抬起命中同一目标）。
    pub fn on_lbutton_down(&mut self, x: i32, y: i32) {
        let mut pc = None;
        let mut pcl = None;
        for (i, c) in self.cards.iter().enumerate() {
            if x >= c.card_rect.left && x < c.card_rect.right && y >= c.card_rect.top && y < c.card_rect.bottom {
                if x >= c.close_rect.left && x < c.close_rect.right && y >= c.close_rect.top && y < c.close_rect.bottom {
                    pcl = Some(i);
                } else {
                    pc = Some(i);
                }
                break;
            }
        }
        if pc != self.pressed_card || pcl != self.pressed_close {
            self.dragging = false;
            self.press_origin = pc.filter(|_| self.cards.len() > 1).map(|_| (x, y));
            self.pressed_card = pc;
            self.pressed_close = pcl;
            unsafe {
                if self.has_press() {
                    let _ = SetCapture(self.hwnd);
                }
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn on_lbutton_up(&mut self, x: i32, y: i32) -> PreviewClick {
        let pressed_card = self.pressed_card;
        let pressed_close = self.pressed_close;
        // 快速拖动时系统可能合并移动消息，松手前再核对一次最终位移。
        if self.press_origin.is_some() {
            self.on_mouse_move(x, y);
        }
        let dragging = self.dragging;
        let pending = self.pending_move();
        self.cancel_press();
        if dragging {
            // 拖放只改变顺序，即使落在关闭按钮上也不会关窗。
            unsafe { let _ = InvalidateRect(self.hwnd, None, false); }
            if let Some((from, to)) = pending {
                return PreviewClick::Move(self.cards[from].hwnd, self.cards[to].hwnd);
            }
            return PreviewClick::None;
        }
        let mut result = PreviewClick::None;
        for (i, c) in self.cards.iter().enumerate() {
            if x >= c.close_rect.left && x < c.close_rect.right && y >= c.close_rect.top && y < c.close_rect.bottom {
                if pressed_close == Some(i) {
                    result = PreviewClick::Close(c.hwnd);
                }
                break;
            }
            if x >= c.card_rect.left && x < c.card_rect.right && y >= c.card_rect.top && y < c.card_rect.bottom {
                if pressed_card == Some(i) {
                    result = PreviewClick::Activate(c.hwnd);
                }
                break;
            }
        }
        if matches!(result, PreviewClick::None) && !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
        result
    }

    pub fn paint(&mut self, icons: &IconCache) {
        if !self.visible || self.w <= 0 || self.h <= 0 {
            return;
        }
        if !self.target.ensure_at_least(self.w, self.h) {
            return;
        }
        let Some(dc) = self.target.mem_dc else { return };
        let pending = self.pending_move();
        let Some(mut sf) = self.target.surface() else { return };
        let s = self.dpi as f32 / 96.0;
        let bg = if self.dark { rgb(0x202227, 1.0) } else { rgb(0xF3F5F9, 1.0) };
        let card = if self.dark { rgb(0x2B2E36, 1.0) } else { rgb(0xFFFFFF, 1.0) };
        let card_hov = if self.dark { rgb(0x353944, 1.0) } else { rgb(0xE9EEF6, 1.0) };
        let card_press = if self.dark { rgb(0x252830, 1.0) } else { rgb(0xDCE4F0, 1.0) };
        let bd = if self.dark { (1.0, 1.0, 1.0, 0.14) } else { (0.0, 0.0, 0.0, 0.10) };
        let fg = if self.dark { rgb(0xF5F5F7, 1.0) } else { rgb(0x1D1D1F, 1.0) };
        let fg_dim = if self.dark { rgb(0x98989D, 1.0) } else { rgb(0x6E6E73, 1.0) };
        let acc = (self.accent.0, self.accent.1, self.accent.2, 0.92);

        sf.clear(bg);

        for (i, c) in self.cards.iter().enumerate() {
            let hov = self.hover_card == Some(i);
            let source = Self::source_at(i, pending);
            let window = &self.cards[source];
            let prs = self.pressed_card == Some(source);
            let card_bg = if prs {
                card_press
            } else if hov {
                card_hov
            } else {
                card
            };
            sf.fill_rrect(&c.card_rect, 9.0 * s, card_bg);
            // 加粗被拖窗口的主题色边框，标明松手后的实际位置。
            let width = if self.dragging && prs { 3.0 * s } else if hov || prs { 1.4 } else { 1.0 };
            sf.stroke_rrect(&c.card_rect, 9.0 * s, width, if hov || prs { acc } else { bd });

            let trc = RECT {
                left: c.card_rect.left + dp(8, self.dpi),
                top: c.card_rect.top + dp(3, self.dpi),
                right: c.close_rect.left - dp(4, self.dpi),
                bottom: c.card_rect.top + dp(27, self.dpi),
            };
            draw_text(dc, &window.title, self.font, &trc, fg, TextAlign::Left, true, false);

            // 关闭按钮
            let cl_hov = self.hover_close == Some(i);
            let cl_prs = self.pressed_close == Some(i);
            let cx = (c.close_rect.left + c.close_rect.right) as f32 * 0.5;
            let cy = (c.close_rect.top + c.close_rect.bottom) as f32 * 0.5;
            if cl_prs {
                sf.fill_circle(cx, cy, 8.0 * s, rgb(0xDC2626, 0.98));
            } else if cl_hov {
                sf.fill_circle(cx, cy, 8.0 * s, rgb(0xFF453A, 0.95));
            }
            let a = 3.3 * s;
            let xcol = if cl_hov || cl_prs { rgb(0xFFFFFF, 1.0) } else { fg_dim };
            sf.thick_line(cx - a, cy - a, cx + a, cy + a, 1.4 * s, xcol);
            sf.thick_line(cx - a, cy + a, cx + a, cy - a, 1.4 * s, xcol);

            // 无缩略图回退：绘制应用高清图标与标题
            if window.thumb_handle == 0 {
                let icx = (c.thumb_rect.left + c.thumb_rect.right) as f32 * 0.5;
                let icy = (c.thumb_rect.top + c.thumb_rect.bottom) as f32 * 0.5 - 8.0 * s;
                if let Some(px) = icons.pixels(&self.exe_key, DOCK_ICON_SRC_SIZE) {
                    // 深色预览卡片回退图标同样开启自适应可见性保护
                    sf.draw_icon_adaptive(&px, icx, icy, 36.0 * s, self.dark, false, 0.0);
                }
                let hint = if window.minimized { "已最小化 · 点击恢复" } else { "点击切换到窗口" };
                let hrc = RECT {
                    left: c.thumb_rect.left,
                    top: (icy + 22.0 * s) as i32,
                    right: c.thumb_rect.right,
                    bottom: c.thumb_rect.bottom,
                };
                draw_text(dc, hint, self.font_sub, &hrc, fg_dim, TextAlign::Center, true, false);
            }
        }

        drop(sf);
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let wdc = BeginPaint(self.hwnd, &mut ps);
            let _ = BitBlt(wdc, 0, 0, self.w, self.h, dc, 0, 0, SRCCOPY);
            let _ = EndPaint(self.hwnd, &ps);
        }
    }
}

unsafe extern "system" fn preview_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            crate::app::with_app(hwnd, |app| app.paint_preview());
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = get_x_lparam(lparam.0);
            let y = get_y_lparam(lparam.0);
            crate::app::with_app(hwnd, |app| app.preview_mouse_move(x, y));
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            crate::app::with_app(hwnd, |app| app.preview_mouse_leave());
            return LRESULT(0);
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            crate::app::with_app(hwnd, |app| app.window_preview.cancel_press());
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = get_x_lparam(lparam.0);
            let y = get_y_lparam(lparam.0);
            crate::app::with_app(hwnd, |app| app.preview_lbutton_down(x, y));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = get_x_lparam(lparam.0);
            let y = get_y_lparam(lparam.0);
            crate::app::with_app(hwnd, |app| app.preview_lbutton_up(x, y));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor(w: i32, h: i32, dpi: u32) -> MonitorInfo {
        MonitorInfo {
            hmonitor: windows::Win32::Graphics::Gdi::HMONITOR::default(),
            rect: RECT { left: 0, top: 0, right: w, bottom: h },
            work: RECT { left: 0, top: 30, right: w, bottom: h },
            dpi,
            primary: true,
        }
    }

    #[test]
    fn preview_grid_preserves_single_row_and_wraps_large_window_counts() {
        let mon = test_monitor(1920, 1080, 96);
        let g3 = compute_preview_grid(3, mon);
        assert_eq!(g3.count, 3);
        assert_eq!(g3.cols, 3);
        assert_eq!(g3.card_w, 208);
        assert_eq!(g3.win_w, 10 * 2 + 3 * 208 + 2 * 8);
        assert_eq!(g3.win_h, 10 * 2 + 148);

        // 超过单行最大列数时自动换行，且总宽高保持在工作区内
        let g20 = compute_preview_grid(20, mon);
        assert_eq!(g20.count, 20);
        assert!(g20.cols < 20);
        assert!(g20.win_w <= mon.work.right - mon.work.left);
        assert!(g20.win_h <= mon.work.bottom - mon.work.top);
    }

    #[test]
    fn drag_preview_matches_insertion_in_both_directions() {
        // 覆盖首尾、原位及多行网格的全部起止位置。
        for from in 0..20 {
            for to in 0..20 {
                let mut expected: Vec<_> = (0..20).collect();
                let moved = expected.remove(from);
                expected.insert(to, moved);
                for (slot, source) in expected.into_iter().enumerate() {
                    assert_eq!(WindowPreview::source_at(slot, Some((from, to))), source);
                }
            }
        }
    }

    #[test]
    fn window_preview_tracks_click_mode_promotion_and_card_hit_testing() {
        let mon = test_monitor(1920, 1080, 96);
        let app_cfg = Appearance::default();
        let mut preview = WindowPreview::default();
        let wins = vec![
            (1001isize, "mysql - 文件资源管理器".to_string()),
            (1002isize, "WinLaunchpad - 文件资源管理器".to_string()),
        ];

        // 1. 悬停模式打开：非激活置顶浮窗、pinned_by_click=false，可无缝升级为单击固定态
        preview.show_for(PreviewRequest {
            app_ptr: std::ptr::null_mut(),
            dock_idx: 0,
            entry_idx: 1,
            exe_key: r"C:\Windows\explorer.exe",
            windows: &wins,
            anchor_cx: 300,
            anchor_top: mon.rect.bottom - 70,
            monitor: mon,
            appearance: &app_cfg,
            dock_dark: false,
            pinned_by_click: false,
        });
        assert!(preview.visible);
        assert!(!preview.is_click_open());
        assert!(preview.matches_target(0, 1));
        assert!(!preview.matches_target(1, 1));
        assert!(preview.matches_windows(&wins));
        unsafe {
            let ex = GetWindowLongPtrW(preview.hwnd, GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_NOACTIVATE.0, 0);
            assert_eq!(
                SendMessageW(preview.hwnd, WM_MOUSEACTIVATE, WPARAM(0), LPARAM(0)).0,
                MA_NOACTIVATE as isize
            );
        }

        preview.promote_to_click();
        assert!(preview.is_click_open());

        // 2. 点击卡片与关闭按钮需先按下再抬起，且按下卡片后滑入关闭按钮不会误关闭窗口
        let c0 = preview.cards[0].card_rect;
        let x0 = (c0.left + c0.right) / 2;
        let y0 = (c0.top + c0.bottom) / 2;
        preview.on_mouse_move(x0, y0);
        assert_eq!(preview.hover_card, Some(0));
        preview.on_lbutton_down(x0, y0);
        assert_eq!(preview.pressed_card, Some(0));
        let cl1 = preview.cards[1].close_rect;
        assert!(matches!(
            preview.on_lbutton_up((cl1.left + cl1.right) / 2, (cl1.top + cl1.bottom) / 2),
            PreviewClick::Move(1001, 1002)
        ));

        preview.on_lbutton_down(x0, y0);
        assert!(matches!(preview.on_lbutton_up(x0, y0), PreviewClick::Activate(1001)));

        let cl0 = preview.cards[0].close_rect;
        let clx = (cl0.left + cl0.right) / 2;
        let cly = (cl0.top + cl0.bottom) / 2;
        preview.on_lbutton_down(clx, cly);
        assert_eq!(preview.pressed_close, Some(0));
        assert!(matches!(preview.on_lbutton_up(clx, cly), PreviewClick::Close(1001)));

        // 3. 拖到另一张卡片的关闭按钮只排序，返回原位、捕获丢失均不激活。
        preview.on_lbutton_down(x0, y0);
        preview.on_mouse_move(cl1.left + 1, cl1.top + 1);
        assert_eq!(preview.pending_move(), Some((0, 1)));
        assert!(preview.matches_windows(&wins));
        preview.paint(&IconCache::new(1));
        assert!(preview.target.mem_dc.is_some());
        preview.on_mouse_move(c0.right + 1, y0);
        assert_eq!(preview.pending_move(), Some((0, 1)));
        preview.on_mouse_move(-10, y0);
        assert_eq!(preview.pending_move(), None);
        assert!(matches!(preview.on_lbutton_up(cl1.left + 1, cl1.top + 1), PreviewClick::Move(1001, 1002)));
        preview.on_lbutton_down(x0, y0);
        preview.on_mouse_move(x0 + 20, y0);
        assert!(matches!(preview.on_lbutton_up(x0, y0), PreviewClick::None));
        preview.on_lbutton_down(x0, y0);
        preview.on_mouse_move(cl1.left + 1, cl1.top + 1);
        preview.cancel_press();
        assert_eq!(preview.pending_move(), None);
        assert!(matches!(preview.on_lbutton_up(x0, y0), PreviewClick::None));
        preview.on_lbutton_down(x0, y0);
        preview.on_mouse_move(x0 + 1, y0);
        assert!(matches!(preview.on_lbutton_up(x0 + 1, y0), PreviewClick::Activate(1001)));

        preview.destroy();
        assert!(!preview.visible);
        assert!(!preview.is_click_open());
    }
}
