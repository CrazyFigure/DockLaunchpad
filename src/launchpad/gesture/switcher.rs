//! 右键横划切换应用。独立线程串行驱动 DWM，不移动真实窗口，也不阻塞鼠标回放。
mod backdrop;
pub(crate) mod pages;
mod prefetch;
mod tracking;
pub(crate) use tracking::{cancel, drag, refresh, release, Source};
mod spaces;

use crate::{monitor, win32};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 屏幕归属按窗口与屏幕的最大重叠面积判断，最小化窗口使用还原前的位置。
fn on_screen(hwnd: HWND, screen: isize) -> bool {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).0 as isize == screen }
}

struct Scan {
    screen: isize,
    apps: Vec<(String, HWND)>,
}

/// 先按屏幕筛选再合并同一应用，避免另一个屏幕上的同程序窗口抢占名额。
unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    let scan = &mut *(data.0 as *mut Scan);
    if IsWindowVisible(hwnd).as_bool()
        && on_screen(hwnd, scan.screen)
        && monitor::is_restorable_app_window(hwnd)
    {
        let (_, exe, _) = monitor::resolve_window_process(hwnd);
        if !exe.is_empty() {
            if let Some((_, existing)) = scan.apps.iter_mut().find(|(key, _)| *key == exe) {
                // 同一程序有多个窗口时优先选已展开且 Z 序靠前的窗口。
                if IsIconic(*existing).as_bool() && !IsIconic(hwnd).as_bool() {
                    *existing = hwnd;
                }
            } else {
                scan.apps.push((exe, hwnd));
            }
        }
    }
    true.into()
}

/// 按事件顺序映射到本屏的应用或空间，过滤其他屏幕和已复用的窗口句柄。
fn foreground_visits(items: &HashMap<(isize, u32), HWND>) -> Vec<(HWND, Instant)> {
    monitor::recent_foregrounds()
        .into_iter()
        .filter_map(|(key, at)| items.get(&key).map(|&item| (item, at)))
        .collect()
}

/// 每屏保存独立的循环。数组递增方向为“上一个”，停顿不改变顺序。
#[derive(Clone, Default)]
struct SwipeSeries {
    order: Vec<String>,
    last: Option<(String, Instant)>,
}

impl SwipeSeries {
    /// 首次用窗口层级建立循环，之后仅回放上次手势完成以来的前台切换。
    fn select(
        &mut self,
        apps: &[(String, HWND)],
        active: HWND,
        recent: &[(HWND, Instant)],
        next: bool,
        now: Instant,
    ) -> Option<HWND> {
        let key = |hwnd| apps.iter().find(|(_, h)| *h == hwnd).map(|(k, _)| k);
        let current = key(active);
        let order = &mut self.order;
        sync_members(order, apps);
        let mut previous = self.last.as_ref().map(|(k, _)| k);
        // 最后补入当前项，兼容前台通知尚未送达的情况。
        for item in recent
            .iter()
            .filter(|(_, at)| self.last.as_ref().is_none_or(|(_, end)| *at > *end))
            .filter_map(|(h, _)| key(*h))
            .chain(current)
        {
            if let Some(anchor) = previous.filter(|&k| k != item && order.contains(k)) {
                // 返回方向是数组正向，所以把新前台放到原前台的左边，其他项保持相对顺序。
                order.retain(|k| k != item);
                let index = order.iter().position(|k| k == anchor).unwrap();
                order.insert(index, item.clone());
            }
            previous = Some(item);
        }
        // 全部最小化时从最后使用的应用恢复。
        let target = match current {
            Some(k) if order.len() > 1 => {
                let i = order.iter().position(|entry| entry == k)?;
                let n = order.len();
                &order[if next { (i + n - 1) % n } else { (i + 1) % n }]
            }
            Some(_) => return None,
            None => previous
                .filter(|k| order.contains(k))
                .or_else(|| order.first())?,
        };
        let hwnd = apps.iter().find(|(k, _)| k == target)?.1;
        self.last = Some((target.clone(), now));
        Some(hwnd)
    }
}

/// 仅移除已关闭的应用、追加新成员，窗口置前不会打乱现有循环。
fn sync_members(order: &mut Vec<String>, apps: &[(String, HWND)]) {
    order.retain(|key| apps.iter().any(|(exe, _)| exe == key));
    for (exe, _) in apps {
        if !order.contains(exe) {
            order.push(exe.clone());
        }
    }
}

/// 两种切换模式共用一份本屏候选，左右预测不重复枚举系统窗口。
struct Candidates {
    apps: Vec<(String, HWND)>,
    active: HWND,
    recent: Vec<(HWND, Instant)>,
    desktop: Option<spaces::Scan>,
}

/// 原有应用模式按可执行文件合并，每屏独立维护应用循环。
unsafe fn app_candidates(screen: isize, owner: HWND) -> Option<Candidates> {
    let mut scan = Scan {
        screen,
        apps: Vec::new(),
    };
    if EnumWindows(Some(collect), LPARAM(&mut scan as *mut _ as isize)).is_err() {
        return None;
    }
    // 焦点可能留在另一屏。此时从本屏最上方的普通窗口继续，不借用别屏的同名应用。
    let apps = &scan.apps;
    // 只取本屏候选窗口的记录，另一屏的手动操作不会改变本屏顺序。
    let items = apps
        .iter()
        .map(|&(_, h)| ((h.0 as isize, crate::taskbar::window_pid(h)), h))
        .collect();
    let recent = foreground_visits(&items);
    let active = apps
        .iter()
        .find(|(_, h)| *h == owner)
        .or_else(|| apps.iter().find(|(_, h)| !IsIconic(*h).as_bool()))
        .map_or(HWND::default(), |(_, h)| *h);
    Some(Candidates {
        apps: scan.apps,
        active,
        recent,
        desktop: None,
    })
}

/// 桌面和独立窗口使用同一套焦点交接规则，避免后台切屏后焦点留在已最小化的旧窗口。
unsafe fn activate_visible(target: HWND, fg: HWND, wait_frame: bool) {
    crate::dock::items::activate_visible_window(target);
    if wait_frame {
        let _ = DwmFlush();
    }
    // 后台线程的置前请求可能被系统拒绝。仅原窗口仍持有焦点时，
    // 以零位移输入续接本次鼠标操作并重试一次，不触碰修饰键或移动光标。
    if GetForegroundWindow() == fg && !crate::dock::items::window_is_active(target, fg) {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let mut input = INPUT {
            r#type: INPUT_MOUSE,
            ..Default::default()
        };
        input.Anonymous.mi.dwFlags = MOUSEEVENTF_MOVE;
        input.Anonymous.mi.dwExtraInfo = super::MAGIC_EXTRA;
        if SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1
            && GetForegroundWindow() == fg
        {
            crate::dock::items::activate_visible_window(target);
            let _ = DwmFlush();
        }
    }
}

/// 透明宿主只承载合成器缩略图，坐标限于目标屏工作区，跨屏时不会扫过旁边的屏幕。
struct Slide {
    // 桌面没有独立的应用句柄，从桌面出发时用整页副本承载普通窗口和图标。
    desktop: Option<backdrop::Backdrop>,
    bars: Option<pages::Bars>,
    dock: Option<pages::DockPage>,
    area: RECT,
    shade: Option<Host>,
    incoming: Layer,
    outgoing: Option<Layer>,
    // 字段按声明顺序释放，最后销毁宿主。
    host: Host,
}

struct Host(HWND);

struct Layer {
    handle: isize,
    source_offset: (i32, i32),
    rect: RECT,
    bounds: RECT,
}

impl Layer {
    /// 用系统报告的原始尺寸定位缩略图，保留最大化窗口的屏外边框。
    unsafe fn new(host: HWND, source: HWND, area: RECT) -> Option<Self> {
        let outer = win32::window_rect(source)?;
        let mut layer = Self {
            handle: DwmRegisterThumbnail(host, source).ok()?,
            source_offset: (0, 0),
            rect: RECT::default(),
            bounds: RECT {
                left: 0,
                top: 0,
                right: area.right - area.left,
                bottom: area.bottom - area.top,
            },
        };
        let size = DwmQueryThumbnailSourceSize(layer.handle).ok()?;
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        // 最小化时 GetWindowRect 常返回 -32000。普通窗按还原位置滑入，最大化窗
        // 仍按工作区对齐，不能误用最大化之前的小窗位置。
        let r = if IsIconic(source).as_bool() {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let mon = win32::monitor_of_window(source)?;
            if let Some(offset) = monitor::expanded_source_offset(source) {
                layer.source_offset = offset;
                area
            } else if GetWindowPlacement(source, &mut placement).is_err() {
                area
            } else if placement.flags.contains(WPF_RESTORETOMAXIMIZED) {
                // 启动时已经最小化，只有标准可调整窗口按所在屏幕的系统边框估算。
                if GetWindowLongPtrW(source, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 {
                    use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
                    let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, mon.dpi);
                    layer.source_offset = (
                        GetSystemMetricsForDpi(SM_CXSIZEFRAME, mon.dpi) + pad,
                        GetSystemMetricsForDpi(SM_CYSIZEFRAME, mon.dpi) + pad,
                    );
                }
                area
            } else {
                let mut normal = placement.rcNormalPosition;
                // 工具窗已使用屏幕坐标，普通窗需要补回左侧或顶部任务栏占用的空间。
                if GetWindowLongPtrW(source, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 {
                    let dx = area.left - mon.rect.left;
                    let dy = area.top - mon.rect.top;
                    normal.left += dx;
                    normal.right += dx;
                    normal.top += dy;
                    normal.bottom += dy;
                }
                // 带标题栏的普通窗口只有底部存在不可见的纵向调整边框，上沿紧贴窗口。
                let border = normal.right - normal.left - size.cx;
                if GetWindowLongPtrW(source, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0
                    && border > 0
                    && normal.bottom - normal.top - size.cy == border / 2
                {
                    normal.bottom = normal.top + size.cy;
                }
                layer.source_offset = (
                    (border / 2).max(0),
                    ((normal.bottom - normal.top - size.cy) / 2).max(0),
                );
                normal
            }
        } else {
            // DWM 可能已裁掉不可见边框。此时按可见边界定位，不能在原始窗口内居中。
            let visible = monitor::visible_window_rect(source);
            if visible.right - visible.left == size.cx && visible.bottom - visible.top == size.cy {
                // 缩略图尺寸已扣除隐藏边框，但显式 rcSource 仍从原始窗口左上角计数。
                layer.source_offset = monitor::frame_offset(outer, visible);
                visible
            } else {
                outer
            }
        };
        let left = r.left - area.left + (r.right - r.left - size.cx) / 2;
        let top = r.top - area.top + (r.bottom - r.top - size.cy) / 2;
        layer.rect = RECT {
            left,
            top,
            right: left + size.cx,
            bottom: top + size.cy,
        };
        Some(layer)
    }

    /// 两个应用共用一条分界线。显式裁掉屏外区域和最大化边框，源与目标始终等大，
    /// 避免合成器把负坐标、跨屏或超大目标当成整窗不可见。
    unsafe fn translate(&self, dx: i32) -> bool {
        let mut dest = self.rect;
        dest.left = (dest.left + dx).max(0);
        dest.right = (dest.right + dx).min(self.bounds.right);
        dest.top = dest.top.max(0);
        dest.bottom = dest.bottom.min(self.bounds.bottom);
        let mut props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE,
            ..Default::default()
        };
        if dest.left < dest.right && dest.top < dest.bottom {
            props.dwFlags |= DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY;
            props.rcDestination = dest;
            props.rcSource = RECT {
                left: dest.left - self.rect.left - dx + self.source_offset.0,
                right: dest.right - self.rect.left - dx + self.source_offset.0,
                top: dest.top - self.rect.top + self.source_offset.1,
                bottom: dest.bottom - self.rect.top + self.source_offset.1,
            };
            props.opacity = 255;
            props.fVisible = true.into();
        }
        DwmUpdateThumbnailProperties(self.handle, &props).is_ok()
    }

    /// 浮窗以自身边缘起滑，在半程时两窗贴近屏幕中线，避免小窗口要到末段才入屏。
    fn shift(&self, left: bool, fraction: f32) -> i32 {
        let width = self.bounds.right;
        let edge = if left {
            self.rect.right.min(width)
        } else {
            width - self.rect.left.max(0)
        };
        // 偏在屏幕一侧的小窗已经越过中线时，直接按自身行程滑动，避免先倒退再折返。
        let middle = if edge <= width / 2 {
            edge / 2
        } else {
            edge - width / 2
        };
        let distance = if fraction < 0.5 {
            middle as f32 * fraction * 2.0
        } else {
            middle as f32 + (edge - middle) as f32 * (fraction * 2.0 - 1.0)
        };
        (if left { -distance } else { distance }).round() as i32
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.handle);
        }
    }
}

impl Host {
    /// 过渡层只覆盖本屏指定区域，不参与焦点切换。
    unsafe fn new(area: RECT, style: WINDOW_EX_STYLE) -> Option<Self> {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let host = Self(
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | style | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                area.left,
                area.top,
                width,
                height,
                None,
                None,
                win32::hinstance(),
                None,
            )
            .ok()?,
        );
        // 宿主仅负责逐帧显示，禁止系统额外播放弹窗的淡入或缩放过渡。
        let disabled = BOOL(1);
        let _ = DwmSetWindowAttribute(
            host.0,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disabled as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
        Some(host)
    }
}

impl Slide {
    /// 每个应用各注册一张实时缩略图。浮窗在滑动时淡入深色底，遮住未移动的真实窗口。
    unsafe fn new(old: HWND, target: HWND) -> Option<Self> {
        let mon = win32::monitor_of_window(target)?;
        let area = mon.work;
        let covers = |r: RECT| {
            r.left <= area.left + 1
                && r.right >= area.right - 1
                && r.top <= area.top + 1
                && r.bottom >= area.bottom - 1
        };
        let target_covers = if IsIconic(target).as_bool() {
            spaces::expanded(target, mon)
        } else {
            covers(monitor::visible_window_rect(target))
        };
        let floating =
            !old.is_invalid() && !(covers(monitor::visible_window_rect(old)) && target_covers);
        // 只调节底色透明度。两张缩略图放在独立的透明宿主上，交接前保持完全不透明。
        let shade = if floating {
            let shade = Host::new(area, WS_EX_LAYERED)?;
            // STATIC 的 SS_BLACKRECT，无需自行分配屏幕大小的像素缓冲。
            SetWindowLongPtrW(shade.0, GWL_STYLE, (WS_POPUP.0 | 4) as isize);
            Some(shade)
        } else {
            None
        };
        let host = Host::new(area, WS_EX_NOREDIRECTIONBITMAP)?;
        let outgoing = if old.is_invalid() {
            None
        } else {
            Layer::new(host.0, old, area)
        };
        let incoming = Layer::new(host.0, target, area)?;
        Some(Self {
            desktop: None,
            bars: None,
            dock: None,
            host,
            area,
            shade,
            incoming,
            outgoing,
        })
    }

    /// 离开桌面时把当前顶栏与桌面一起定格，移动时只需一次提交。
    unsafe fn prepare_desktop(&mut self, mon: win32::MonitorInfo) {
        let top = if self.bars.is_some() {
            mon.rect.top
        } else {
            self.area.top
        };
        self.desktop = backdrop::Backdrop::read(RECT { top, ..self.area });
    }

    /// 跟手和松手动画共用相同的两页坐标，进度为零时原窗口完全可见。
    unsafe fn present(&self, next: bool, progress: f32) -> bool {
        let (page_in, page_out) = offsets(self.incoming.bounds.right, next, progress);
        if let Some(page) = &self.desktop {
            if page.present(page_out).is_err()
                || self.bars.as_ref().is_some_and(|bars| !bars.enter(page_in))
            {
                return false;
            }
        } else if self
            .bars
            .as_ref()
            .is_some_and(|bars| !bars.present(page_in, page_out))
        {
            return false;
        }
        let (mut incoming, mut outgoing) = (page_in, page_out);
        if self.shade.is_some() {
            incoming = self.incoming.shift(!next, 1.0 - progress);
            if let Some(layer) = &self.outgoing {
                outgoing = layer.shift(next, progress);
            }
        }
        if !self.incoming.translate(incoming)
            || self
                .outgoing
                .as_ref()
                .is_some_and(|layer| !layer.translate(outgoing))
        {
            return false;
        }
        if let Some(shade) = &self.shade {
            let opacity = (progress.min(1.0 - progress) * 5.0).clamp(0.0, 1.0);
            if SetLayeredWindowAttributes(
                shade.0,
                windows::Win32::Foundation::COLORREF(0),
                (opacity * 255.0) as u8,
                LWA_ALPHA,
            )
            .is_err()
            {
                return false;
            }
            if !IsWindowVisible(shade.0).as_bool() {
                let _ = ShowWindow(shade.0, SW_SHOWNOACTIVATE);
            }
        }
        if !IsWindowVisible(self.host.0).as_bool() {
            let _ = ShowWindow(self.host.0, SW_SHOWNOACTIVATE);
        }
        // 在应用宿主之后提交透明托盘，浮窗预览也沿用整页位移。
        self.dock.as_ref().is_none_or(|dock| dock.present(page_in, page_out))
    }

    /// 直接从最后一帧完成或回弹，不重新播放整段动画。
    unsafe fn settle(&self, next: bool, from: f32, speed: f32, commit: bool, fg: HWND) -> bool {
        animate(from, if commit { 1.0 } else { 0.0 }, speed, |p| {
            GetForegroundWindow() == fg && self.present(next, p)
        })
    }
}

/// 两页始终相差一个屏宽，避免分别取整产生一像素裂缝。
fn offsets(width: i32, next: bool, progress: f32) -> (i32, i32) {
    let travel = if next { width } else { -width };
    let outgoing = -(travel as f32 * progress).round() as i32;
    (travel + outgoing, outgoing)
}

/// 完整横移约 280ms，回弹更短。按剩余路程缩短时间，保留末段减速空间。
fn duration(from: f32, to: f32) -> f32 {
    let distance = (to - from).abs();
    if to == 0.0 {
        0.06 + 0.18 * distance
    } else {
        0.05 + 0.23 * distance
    }
}

/// 三次 Hermite 插值承接松手时的速度，末端速度为零。限制起始斜率，防止越过终点。
fn position(from: f32, to: f32, speed: f32, t: f32) -> f32 {
    if from == to || t >= 1.0 {
        return to;
    }
    let slope = (speed * duration(from, to) / (to - from)).clamp(0.0, 2.0);
    let eased = t * t * (3.0 - 2.0 * t) + slope * t * (1.0 - t).powi(2);
    from + (to - from) * eased
}

// 快划未收到拖动帧时使用默认起步速度，首帧还没有实测刷新间隔，按 60Hz 估算。
const DRAG_SPEED: f32 = 3.0;
const FIRST_STEP: f32 = 1.0 / 60.0;

/// 首帧提交后按合成间隔续播，单次合成阻塞不能跳过中间整段横移。
unsafe fn animate(from: f32, to: f32, speed: f32, mut frame: impl FnMut(f32) -> bool) -> bool {
    // 跟手阶段已提交过非零起点，松手时直接续帧，不重复等待两个刷新周期。
    if from == to {
        return true;
    }
    // 快划可能只收到松手事件。使用默认起步速度和步长，避免显示静止帧后再等一次合成。
    let (speed, mut elapsed) = if from == 0.0 {
        if !frame(position(
            from,
            to,
            DRAG_SPEED,
            FIRST_STEP / duration(from, to),
        )) {
            return false;
        }
        (DRAG_SPEED, FIRST_STEP)
    } else {
        (speed, 0.0)
    };
    // 从当前时间点加速余下曲线，避免直接跳到终点。新手势即使随即取消也不再降速。
    let total = duration(from, to);
    let mut rate = 1.0_f32;
    let mut last = Instant::now();
    loop {
        if DwmFlush().is_err() {
            return false;
        }
        let now = Instant::now();
        if rate == 1.0 && tracking::next_swipe() {
            // 留约四个 60Hz 刷新周期完成交接前的位移。
            rate = ((total - elapsed) / 0.064).max(1.0);
        }
        elapsed += (now - last).as_secs_f32().min(0.04) * rate;
        last = now;
        let t = (elapsed / total).min(1.0);
        if !frame(position(from, to, speed, t)) {
            return false;
        }
        if t >= 1.0 {
            return DwmFlush().is_ok();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 快划只收到确认时，首个提交就应可见移动，且不能跳过起步阶段。
    #[test]
    fn quick_release_moves_on_first_frame() {
        let mut first = None;
        // 首帧即中断，不依赖本机合成器或刷新率。
        let completed = unsafe {
            animate(0.0, 1.0, 0.0, |p| {
                first = Some(p);
                false
            })
        };
        assert!(!completed);
        assert!((0.04..=0.08).contains(&first.unwrap()));
    }

    /// 覆盖快划、停住松手、反向回弹和已接近终点的短行程。
    #[test]
    fn settle_is_monotonic_and_lands_exactly() {
        for to in [0.0, 1.0] {
            for from in [0.0, 0.05, 0.45, 0.96, 1.0] {
                for speed in [-3.0, 0.0, 3.0] {
                    let mut previous = from;
                    for frame in 0..=120 {
                        let p = position(from, to, speed, frame as f32 / 120.0);
                        assert!((0.0..=1.0).contains(&p));
                        assert!((p - previous) * (to - from) >= 0.0);
                        previous = p;
                    }
                    assert_eq!(previous, to);
                }
            }
        }
        assert!(duration(0.0, 1.0) <= 0.3);
    }

    /// 方向反转和非整数像素进度下，两页不能错开或依次离场。
    #[test]
    fn live_pages_share_an_edge_and_reverse_without_drift() {
        for width in [1365, 1920, 3840] {
            for left in [true, false] {
                let mut positions = Vec::new();
                for step in 0..=100 {
                    let (incoming, outgoing) = offsets(width, left, step as f32 / 100.0);
                    assert_eq!((incoming - outgoing).abs(), width);
                    assert_eq!(incoming.abs() + outgoing.abs(), width);
                    assert!((outgoing.abs() * 100 - width * step).abs() <= 50);
                    positions.push((incoming, outgoing));
                }
                for step in (0..=100).rev() {
                    assert_eq!(offsets(width, left, step as f32 / 100.0), positions[step]);
                }
            }
        }
    }

    #[test]
    fn stable_ring_survives_activation_closing_and_new_apps() {
        let mut order = Vec::new();
        let mut sync = |ids: &[usize]| {
            let apps = ids
                .iter()
                .map(|&i| (i.to_string(), HWND(i as _)))
                .collect::<Vec<_>>();
            sync_members(&mut order, &apps);
            order.clone()
        };
        assert!(sync(&[]).is_empty());
        assert_eq!(sync(&[1]), ["1"]);
        assert_eq!(sync(&[1, 2, 3]), ["1", "2", "3"]);
        assert_eq!(sync(&[2, 1, 3]), ["1", "2", "3"]);
        assert_eq!(sync(&[3, 1, 4]), ["1", "3", "4"]);
    }

    /// 初始前进顺序 A C D B E，手动切到 B 后变成 A B C D E。
    #[test]
    fn manual_switch_inserts_existing_or_new_app_and_pause_preserves_ring() {
        let t = Instant::now();
        let h = |id: isize| HWND(id as _);
        let apps = [
            ("B".into(), h(2)),
            ("A".into(), h(1)),
            ("C".into(), h(3)),
            ("D".into(), h(4)),
            ("E".into(), h(5)),
        ];
        for initial in [vec!["A", "E", "B", "D", "C"], vec!["A", "E", "D", "C"]] {
            let mut series = SwipeSeries {
                order: initial.into_iter().map(String::from).collect(),
                last: Some(("A".into(), t)),
            };
            let at = |sec| t + Duration::from_secs(sec);
            let visits = [(h(2), at(1))];
            assert_eq!(
                series.clone().select(&apps, h(2), &visits, false, at(2)),
                Some(h(1))
            );
            assert_eq!(series.select(&apps, h(2), &visits, true, at(2)), Some(h(3)));
            // 手势激活 C 的延迟通知和长时间停顿都不能重排。
            let visits = [(h(2), at(1)), (h(3), at(3))];
            assert_eq!(
                series.select(&apps, h(3), &visits, true, at(600)),
                Some(h(4))
            );
            assert_eq!(
                series.select(&apps, h(4), &visits, false, at(900)),
                Some(h(3))
            );
            assert_eq!(series.order, ["B", "A", "E", "D", "C"]);
        }
    }

    /// 两次横滑之间手动 A → B → C → B，最后一次返回 B 时上一个必须是 C。
    #[test]
    fn manual_round_trip_replays_each_visit() {
        let t = Instant::now();
        let at = |sec| t + Duration::from_secs(sec);
        let h = |id: isize| HWND(id as _);
        let apps = [
            ("A".into(), h(1)),
            ("B".into(), h(2)),
            ("C".into(), h(3)),
            ("D".into(), h(4)),
        ];
        let mut series = SwipeSeries {
            order: ["A", "B", "D", "C"].map(String::from).to_vec(),
            last: Some(("A".into(), t)),
        };
        let visits = [(h(2), at(1)), (h(3), at(2)), (h(2), at(3))];
        assert_eq!(
            series.select(&apps, h(2), &visits, false, at(4)),
            Some(h(3))
        );
        // 多次访问 B 只移动原有成员，循环内不能出现第二个 B。
        assert_eq!(series.order.iter().filter(|k| *k == "B").count(), 1);
        assert_eq!(series.order, ["B", "C", "A", "D"]);
    }

    /// 模拟实际激活后的 Z 序变化，两个屏幕共享部分程序，但各有独立窗口和顺序。
    #[test]
    fn consecutive_swipes_wrap_and_retrace_each_screen() {
        let mut orders = HashMap::<usize, SwipeSeries>::new();
        let mut history = [Vec::new(), Vec::new()];
        let mut now = Instant::now();
        let mut screens = [vec![1, 2, 3, 4], vec![3, 1, 5]];
        for next in [false, true] {
            for step in 0..12 {
                for (screen, ids) in screens.iter_mut().enumerate() {
                    let apps = ids
                        .iter()
                        .map(|id| (id.to_string(), HWND((screen * 10 + id) as _)))
                        .collect::<Vec<_>>();
                    now += Duration::from_millis(400);
                    let target = orders
                        .entry(screen)
                        .or_default()
                        .select(&apps, apps[0].1, &history[screen], next, now)
                        .unwrap();
                    history[screen].push((target, now + Duration::from_millis(220)));
                    let initial: &[usize] = if screen == 0 {
                        &[1, 2, 3, 4]
                    } else {
                        &[3, 1, 5]
                    };
                    let index = if next { 11 - step } else { step + 1 };
                    let expected = initial[index % initial.len()];
                    assert_eq!(target.0 as usize, screen * 10 + expected);
                    // 置前后其余窗口相对顺序保持不变。
                    let pos = ids.iter().position(|id| *id == expected).unwrap();
                    ids[..=pos].rotate_right(1);
                }
            }
        }
    }

    /// 连续创建和释放预览，在同一帧左右取样，验证双向半滑、回弹、浮窗及最小化目标。
    #[test]
    #[ignore]
    fn native_two_page_preview() {
        check_two_page_preview();
    }

    /// 用相同的双向取样验证上下均有 AppBar 时的裁剪与回弹。
    #[test]
    #[ignore = "需要 Explorer 桌面，临时改变工作区"]
    fn native_transparent_dock_swipe() {
        crate::app::tests::with_transparent_dock(check_two_page_preview);
    }

    fn check_two_page_preview() {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::System::{ProcessStatus::*, Threading::*};
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let area = win32::primary_monitor().unwrap().work;
            let width = area.right - area.left;
            let height = area.bottom - area.top;
            let make = |style| {
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    None,
                    WS_POPUP | WS_VISIBLE | WINDOW_STYLE(style),
                    area.left,
                    area.top,
                    width,
                    height,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap();
                let _ = UpdateWindow(hwnd);
                hwnd
            };
            let white = make(6);
            let black = make(4);
            assert_eq!(
                Layer::new(black, white, area).unwrap().source_offset,
                (0, 0)
            );
            let sample = || {
                for _ in 0..4 {
                    DwmFlush().unwrap();
                }
                let dc = GetDC(None);
                let colors = [-1, 1].map(|side| {
                    GetPixel(
                        dc,
                        area.left + width / 2 + side * width / 8,
                        area.top + height / 2,
                    )
                    .0
                });
                ReleaseDC(None, dc);
                colors
            };
            let resources = || {
                let mut counters = PROCESS_MEMORY_COUNTERS::default();
                GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    &mut counters,
                    size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                )
                .unwrap();
                (
                    GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
                    GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
                    counters.WorkingSetSize,
                )
            };
            // 有其他置顶程序时，测试窗首帧可能晚于 DwmFlush；确认看见测试底色后再取基准。
            let deadline = Instant::now() + Duration::from_secs(2);
            while sample() != [GetSysColor(COLOR_WINDOWFRAME); 2] && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let before = sample();
            let fg = GetForegroundWindow();
            // 黑窗模拟置顶工具，真正滑出的白色应用画面不能带有它的副本。
            let frame = backdrop::Backdrop::capture_app(area, Some(white)).unwrap();
            assert_eq!(sample(), [0xffffff; 2]);
            assert!(frame.recordable());
            drop(frame);
            assert_eq!(sample(), before);
            let mut records = Vec::new();
            for mode in 0..3 {
                if mode == 1 {
                    let _ = ShowWindow(white, SW_SHOWMINNOACTIVE);
                } else if mode == 2 {
                    let _ = ShowWindow(white, SW_SHOWNOACTIVATE);
                    for h in [white, black] {
                        SetWindowPos(
                            h,
                            HWND_TOPMOST,
                            area.left + width / 4,
                            area.top + height / 4,
                            width / 2,
                            height / 2,
                            SWP_NOACTIVATE,
                        )
                        .unwrap();
                        let _ = UpdateWindow(h);
                    }
                }
                for left in [true, false] {
                    let slide = Slide::new(black, white).unwrap();
                    assert_eq!(slide.area, area);
                    assert!(slide.outgoing.is_some());
                    // 停在不同进度逐帧取样，确认未松手时分界线随行程移动。
                    if mode == 0 {
                        // 模拟首包已到 80%，新窗口仍只能在滑入侧边缘出现。
                        let first = tracking::drag_frame(0.0, 0.8, FIRST_STEP);
                        assert!(slide.present(left, first));
                        assert_eq!(sample(), before);
                        let dc = GetDC(None);
                        let edge = if left { area.right - width / 40 } else { area.left + width / 40 };
                        let color = GetPixel(dc, edge, area.top + height / 2).0;
                        ReleaseDC(None, dc);
                        assert_eq!(color, 0xffffff);
                        for (progress, color) in
                            [(0.25, before[0]), (0.75, 0xffffff), (0.25, before[0])]
                        {
                            assert!(slide.present(left, progress));
                            assert_eq!(sample(), [color; 2]);
                        }
                    }
                    // 末段和交接帧的白窗必须仍然不透明，底层黑窗不能透出。
                    for progress in [0.95, 1.0] {
                        assert!(slide.present(left, progress));
                        assert_eq!(sample(), [0xffffff; 2], "模式 {mode}，进度 {progress}");
                    }
                    assert!(slide.present(left, 0.5));
                    let mid = sample();
                    assert!(slide.settle(left, 0.5, 0.0, false, fg));
                    drop(slide);
                    let after = sample();
                    records.push((mode, left, mid, after));
                }
            }
            let start = resources();
            for _ in 0..30 {
                let slide = Slide::new(black, white).unwrap();
                assert!(slide.present(true, 0.5));
                DwmFlush().unwrap();
            }
            let end = resources();
            DestroyWindow(black).unwrap();
            DestroyWindow(white).unwrap();
            eprintln!(
                "半程及回弹取样 {records:?}，30 次预览前后 USER、GDI、工作集 {start:?} -> {end:?}"
            );
            assert_eq!((start.0, start.1), (end.0, end.1));
            for (mode, left, mid, after) in records {
                let mut expected = [before[0], 0xffffff];
                if !left {
                    expected.reverse();
                }
                assert_eq!(mid, expected, "模式 {mode}");
                assert_eq!(after, before);
            }
        }
    }

    /// 用客户区内的实心色块核对实际合成像素，单看缩略图的目标矩形无法发现源坐标偏移。
    #[test]
    #[ignore]
    fn native_content_alignment() {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::*;
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let mon = win32::primary_monitor().unwrap();
            let area = mon.work;
            let prev = GetForegroundWindow();
            let window = Host(
                CreateWindowExW(
                    WS_EX_APPWINDOW | WS_EX_TOPMOST,
                    w!("STATIC"),
                    None,
                    WS_OVERLAPPEDWINDOW | WINDOW_STYLE(6),
                    area.left + 70,
                    area.top + 100,
                    600,
                    440,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap(),
            );
            let marker = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(4),
                120,
                110,
                70,
                70,
                window.0,
                None,
                win32::hinstance(),
                None,
            )
            .unwrap();
            for show in [SW_SHOWNORMAL, SW_MAXIMIZE] {
                let _ = ShowWindow(window.0, show);
                let _ = UpdateWindow(window.0);
                let _ = UpdateWindow(marker);
                std::thread::sleep(Duration::from_millis(350));
                let mut origin = POINT::default();
                assert!(ClientToScreen(marker, &mut origin).as_bool());
                let sample = || {
                    for _ in 0..4 {
                        DwmFlush().unwrap();
                    }
                    let snap = backdrop::Backdrop::read(RECT {
                        left: origin.x - 35,
                        top: origin.y - 35,
                        right: origin.x + 36,
                        bottom: origin.y + 36,
                    })
                    .unwrap();
                    let solid = snap.pixel(65, 65);
                    let x = (0..71).find(|&x| snap.pixel(x, 65) == solid);
                    let y = (0..71).find(|&y| snap.pixel(65, y) == solid);
                    (x, y)
                };
                // 桌面繁忙时，等待测试窗口真正完成合成再建立基准。
                let deadline = Instant::now() + Duration::from_secs(2);
                let real = (Some(35), Some(35));
                while sample() != real && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(sample(), real);
                for minimized in [false, true] {
                    if minimized {
                        let _ = ShowWindow(window.0, SW_MINIMIZE);
                        std::thread::sleep(Duration::from_millis(350));
                    }
                    let slide = Slide::new(HWND::default(), window.0).unwrap();
                    assert!(slide.present(!minimized, 1.0));
                    assert_eq!(
                        sample(),
                        real,
                        "show={show:?} minimized={minimized} offset={:?}",
                        slide.incoming.source_offset
                    );
                }
                let _ = ShowWindow(window.0, SW_RESTORE);
            }
            let _ = SetForegroundWindow(prev);
        }
    }

    /// 非居中窗口最小化后，滑入末帧必须与实际还原后的画面使用同一位置和尺寸。
    #[test]
    #[ignore]
    fn native_restore_matches_slide_endpoint() {
        let _lock = win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        unsafe {
            let area = win32::primary_monitor().unwrap().work;
            let prev = GetForegroundWindow();
            let window = Host(
                CreateWindowExW(
                    WS_EX_APPWINDOW,
                    w!("STATIC"),
                    w!("横滑还原测试"),
                    WS_OVERLAPPEDWINDOW,
                    area.left + 54,
                    area.top + 68,
                    480,
                    320,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap(),
            );
            for show in [SW_SHOWNORMAL, SW_MAXIMIZE] {
                let _ = ShowWindow(window.0, show);
                DwmFlush().unwrap();
                let _ = ShowWindow(window.0, SW_MINIMIZE);
                DwmFlush().unwrap();
                let slide = Slide::new(HWND::default(), window.0).unwrap();
                let endpoint = slide.incoming.rect;
                assert!(slide.present(true, 1.0));
                DwmFlush().unwrap();
                let cover = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(window.0, SW_RESTORE);
                drop(slide);
                DwmFlush().unwrap();
                let restored = Slide::new(HWND::default(), window.0).unwrap();
                let actual = restored.incoming.rect;
                let visible = monitor::visible_window_rect(window.0);
                eprintln!(
                    "还原前后 {endpoint:?} -> {actual:?} 真实可见范围 {visible:?} 工作区 {area:?}"
                );
                assert_eq!(endpoint, actual);
                assert_eq!(
                    actual,
                    RECT {
                        left: visible.left - area.left,
                        top: visible.top - area.top,
                        right: visible.right - area.left,
                        bottom: visible.bottom - area.top,
                    }
                );
                drop(cover);
            }
            let _ = SetForegroundWindow(prev);
        }
    }

    /// 仅在交互式 Windows 桌面运行。用黑白测试窗采样，确认中间帧不是空白宿主。
    #[test]
    #[ignore]
    fn native_slide_pixels() {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let area = win32::primary_monitor().unwrap().work;
            let x = area.left + 100;
            let y = area.top + 100;
            let make = |style, width| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    w!("STATIC"),
                    w!("Test"),
                    WS_POPUP | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    120,
                    None,
                    None,
                    win32::hinstance(),
                    None,
                )
                .unwrap()
            };
            let prev = GetForegroundWindow();
            // STATIC 的 SS_WHITERECT 和 SS_BLACKRECT 由系统配色决定，底色以实测为准。
            let white = make(6, 100);
            let black = make(4, 500);
            let _ = UpdateWindow(white);
            let _ = UpdateWindow(black);

            let pixel = |dx| {
                let dc = GetDC(None);
                let color = GetPixel(dc, x + dx, y + 60).0;
                ReleaseDC(None, dc);
                color
            };
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
            // 避免把系统的开窗动画当作最终背景颜色。
            let deadline = Instant::now() + Duration::from_secs(2);
            while pixel(50) != GetSysColor(COLOR_WINDOWFRAME) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let before = [pixel(50), pixel(250)];
            let slide = Slide::new(HWND::default(), white).unwrap();
            assert!(slide.incoming.translate(200));
            let _ = ShowWindow(slide.host.0, SW_SHOWNOACTIVATE);
            for _ in 0..5 {
                DwmFlush().unwrap();
            }
            let during = [pixel(50), pixel(250)];
            // 部分移出左边界时仍应保留可见部分，不能被拉伸或整窗消失。
            assert!(slide.incoming.translate(-125));
            for _ in 0..3 {
                DwmFlush().unwrap();
            }
            let clipped = [pixel(-50), pixel(50)];
            let host = slide.host.0;
            let play = slide.settle(false, 0.0, 0.0, true, GetForegroundWindow());
            let after = [pixel(50), pixel(250)];
            drop(slide);
            // 触控板和右键横滑均由后台线程置前，测试同样走正式的焦点交接和重试路径。
            activate_visible(white, GetForegroundWindow(), true);
            let activated = GetForegroundWindow() == white;
            // 先固定白窗，再收起真实窗口。两次反向横滑都应有可见的中间帧。
            for (dx, sample) in [(200, 250), (-100, -50)] {
                let frame = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(white, SW_SHOWMINNOACTIVE);
                for _ in 0..4 {
                    DwmFlush().unwrap();
                }
                assert_eq!(pixel(50), 0xffffff);
                // 录屏必须始终能读到旧页；移走后露出真实桌面，回拉则恢复整页。
                assert!(frame.recordable());
                for offset in [dx, 0, dx] {
                    frame.present(offset).unwrap();
                    for _ in 0..3 {
                        DwmFlush().unwrap();
                    }
                    assert_eq!(pixel(if offset == 0 { 50 } else { sample }), 0xffffff);
                    assert!(frame.recordable());
                }
                frame.present(0).unwrap();
                frame.reveal_desktop(dx < 0, None, None);
                for _ in 0..3 {
                    DwmFlush().unwrap();
                }
                assert_eq!(pixel(50), before[0]);

                // 从最小化还原时，原前台交给目标也不能打断滑入。
                let cover = backdrop::Backdrop::capture(area).unwrap();
                let _ = ShowWindow(white, SW_RESTORE);
                // 测试窗与动画同线程，没有独立消息循环处理还原后的重绘。
                let _ = UpdateWindow(white);
                let restored = Slide::new(HWND::default(), white).unwrap();
                assert!(restored.settle(dx < 0, 0.0, 0.0, true, GetForegroundWindow()));
                assert_eq!(pixel(50), 0xffffff);
                drop(restored);
                drop(cover);
                DwmFlush().unwrap();
            }
            let _ = DestroyWindow(white);
            let _ = DestroyWindow(black);
            let _ = SetForegroundWindow(prev);
            assert!(!IsWindow(host).as_bool());
            assert!(play && activated);
            assert_eq!(before[0], before[1]);
            assert_ne!(before[0], 0xffffff);
            assert_eq!(during, [before[0], 0xffffff]);
            assert_eq!(clipped, [0xffffff, before[0]]);
            assert_eq!(after, [0xffffff, before[0]]);
        }
    }
}
