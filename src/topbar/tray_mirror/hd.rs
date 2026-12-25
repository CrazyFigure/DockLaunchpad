//! 托盘高清资源只用于显示。后台按应用收集候选，按当前帧匹配，失败时继续画原图。
use super::*;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::OnceLock;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW;

// 工作队列和历史状态均有上限，防止动画帧持续积压。资源最多约 8 MiB。
const HISTORY: usize = 96;
const GROUPS: usize = 12;
const RESOURCE_SIZE: i32 = 96;
const APPS: usize = 18;

#[derive(Default)]
pub(super) struct DisplayCache {
    sender: OnceLock<Option<SyncSender<Arc<Request>>>>,
    entries: Arc<Mutex<VecDeque<Entry>>>,
}

struct Request {
    key: String,
    exe: String,
    pid: u32,
    frame: IconPixels,
    padded: bool,
    app: Option<IconPixels>,
    window: Option<IconPixels>,
}

struct Entry {
    request: Arc<Request>,
    result: Option<IconPixels>,
}

/// 同一帧通常共享像素缓冲；状态恢复时也允许逐字节相同的新缓冲复用结果。
fn same(a: &IconPixels, b: &IconPixels) -> bool {
    a.w == b.w && a.h == b.h && (Arc::ptr_eq(&a.px, &b.px) || a.px == b.px)
}

fn same_source(a: &Option<IconPixels>, b: &Option<IconPixels>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(&a.px, &b.px),
        (None, None) => true,
        _ => false,
    }
}

impl DisplayCache {
    /// 绘制线程只查缓存和尝试入队，资源读取、缩放与比较均在后台执行。
    pub(super) fn lookup(
        &self,
        target: isize,
        item: &TrayItem,
        frame: IconPixels,
        padded: bool,
        app: Option<IconPixels>,
        window: Option<IconPixels>,
    ) -> Option<IconPixels> {
        if target == 0 {
            return None;
        }
        let exe = item.app_exe.as_deref().unwrap_or_default();
        let pid = item
            .owner_pid
            .or_else(|| {
                item.app_hwnds
                    .first()
                    .map(|handle| crate::taskbar::window_pid(HWND(*handle as *mut _)))
            })
            .unwrap_or_default();

        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries.iter().rev().find(|entry| {
            let r = &entry.request;
            r.key == item.key
                && r.pid == pid
                && r.exe == exe
                && r.padded == padded
                && same_source(&app, &r.app)
                && same_source(&window, &r.window)
                && same(&frame, &r.frame)
        }) {
            return entry.result.clone();
        }
        let sender = self
            .sender
            .get_or_init(|| {
                let (tx, rx) = sync_channel::<Arc<Request>>(32);
                let results = self.entries.clone();
                thread::Builder::new()
                    .name("tray-hd".into())
                    .spawn(move || {
                        let mut resources = Resources::default();
                        for request in rx {
                            let result = resources.resolve(&request);
                            let mut entries = results.lock().unwrap_or_else(|e| e.into_inner());
                            if publish(&mut entries, &request, result) {
                                unsafe {
                                    let _ = PostMessageW(
                                        HWND(target as *mut _),
                                        WM_APP_TRAY_ICONS_CHANGED,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()?;
        let request = Arc::new(Request {
            key: item.key.clone(),
            exe: exe.into(),
            pid,
            frame,
            padded,
            app,
            window,
        });
        sender.try_send(request.clone()).ok()?;
        if entries.len() >= HISTORY {
            entries.pop_front();
        }
        entries.push_back(Entry {
            request,
            result: None,
        });
        None
    }
}

/// 同一槽位的两个不同状态不能被同一幅高清图覆盖。过期任务也不能修改新帧。
fn publish(
    entries: &mut VecDeque<Entry>,
    request: &Arc<Request>,
    result: Option<IconPixels>,
) -> bool {
    let Some(icon) = result else { return false };
    if entries.iter().any(|e| {
        e.request.key == request.key
            && e.result.as_ref().is_some_and(|prev| same(prev, &icon))
            && !same(&e.request.frame, &request.frame)
    }) {
        return false;
    }
    let Some(entry) = entries
        .iter_mut()
        .find(|e| Arc::ptr_eq(&e.request, request))
    else {
        return false;
    };
    entry.result = Some(icon);
    true
}

#[derive(Default)]
struct Resources(VecDeque<(String, u32, Vec<IconPixels>)>);

impl Resources {
    /// 仅检查该应用拥有的资源。多种状态同时符合时放弃替换。
    fn resolve(&mut self, r: &Request) -> Option<IconPixels> {
        let low = &r.frame;
        let pid = r.pid;
        let index = self
            .0
            .iter()
            .position(|(exe, p, _)| exe == &r.exe && *p == pid);
        let group = if let Some(index) = index {
            self.0.remove(index)?
        } else {
            if self.0.len() >= APPS {
                self.0.pop_front();
            }
            (r.exe.clone(), pid, extract(&r.exe, pid))
        };
        self.0.push_back(group);
        let candidates = &self.0.back()?.2;
        // 同一资源组不同索引可能代表仅差一个小角标的状态。多个匹配时保留原帧。
        let mut matched = None;
        for icon in candidates {
            if matches_frame(low, icon, r.padded) {
                if matched.is_some_and(|prev| !same(prev, icon)) {
                    return None;
                }
                matched = Some(icon);
            }
        }
        if let Some(icon) = matched {
            return Some(icon.clone());
        }
        // UWP、无独立资源组及运行时生成的窗口图标也能提供清晰版本。
        r.window
            .iter()
            .chain(&r.app)
            .cloned()
            .map(fit_tray_icon)
            .find(|icon| matches_frame(low, icon, r.padded))
    }
}

/// 只读取同目录、当前进程确实加载的 DLL，避免扫描安装目录或执行应用代码。
fn modules(exe: &str, pid: u32) -> Vec<String> {
    let mut paths = Vec::new();
    if pid == 0 || !crate::taskbar::process_image_raw(pid).eq_ignore_ascii_case(exe) {
        return paths;
    }
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
        else {
            return paths;
        };
        let mut m = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Module32FirstW(snapshot, &mut m);
        while ok.is_ok() && paths.len() < 8 {
            let end = m
                .szExePath
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(m.szExePath.len());
            let path = String::from_utf16_lossy(&m.szExePath[..end]);
            if path.to_ascii_lowercase().ends_with(".dll")
                && Path::new(&path).parent() == Path::new(exe).parent()
            {
                paths.push(path);
            }
            ok = Module32NextW(snapshot, &mut m);
        }
        let _ = CloseHandle(snapshot);
    }
    paths
}

/// 按图标组提取多个状态。所有返回的 HICON 均由转换函数接管并销毁。
fn extract(exe: &str, pid: u32) -> Vec<IconPixels> {
    let mut icons = Vec::new();
    if !Path::new(exe).is_absolute() || exe.starts_with(r"\\") {
        return icons;
    }
    for path in std::iter::once(exe.to_owned()).chain(modules(exe, pid)) {
        let mut file = [0u16; 260];
        let name = path.encode_utf16().collect::<Vec<_>>();
        if name.len() >= file.len() {
            continue;
        }
        file[..name.len()].copy_from_slice(&name);
        let mut handles = [HICON::default(); GROUPS];
        unsafe {
            PrivateExtractIconsW(
                &file,
                0,
                RESOURCE_SIZE,
                RESOURCE_SIZE,
                Some(&mut handles[..GROUPS - icons.len()]),
                None,
                0,
            );
        }
        for handle in handles.into_iter().filter(|h| !h.is_invalid()) {
            if let Some(icon) = crate::dock::icons::hicon_to_pixels(handle, RESOURCE_SIZE as u32) {
                icons.push(fit_tray_icon(icon));
            }
        }
        if icons.len() == GROUPS {
            break;
        }
    }
    icons
}

/// 将高清资源缩回当前采样分辨率后比较预乘颜色和透明度，保留局部角标差异。
fn matches_frame(low: &IconPixels, high: &IconPixels, padded: bool) -> bool {
    let (w, h) = (low.w as i32, low.h as i32);
    let (sw, sh) = (high.w as i32, high.h as i32);
    if sw <= w || sh <= h || (sw * h - sh * w).abs() > sw.max(sh) {
        return false;
    }
    // 已裁边的图案按边缘像素延展，避免缩小时给满幅图标额外混入透明边。
    let mut scaled =
        crate::ui::resample_premul_bgra(&high.px, sw, sh, 0, 0, sw - 1, sh - 1, w, h, true);
    // 逐点门限保护小角标，总偏差限制全局变色。实时托盘帧只走这一条严格路径。
    let mut sum = 0usize;
    let mut peak = 0;
    for (x, y) in low.px.iter().zip(&scaled) {
        let diff = x.abs_diff(*y);
        sum += diff as usize;
        peak = peak.max(diff);
    }
    if peak <= 24 && sum <= 3 * scaled.len() {
        return true;
    }
    // 仅对原画布留白超过一半且边缘半透明的窗口图标，再尝试一像素抗锯齿边。
    if !padded || sum > 26 * scaled.len() || w.min(h) < 12 {
        return false;
    }
    if low.px.chunks_exact(4).enumerate().any(|(i, p)| {
        let (x, y) = (i as i32 % w, i as i32 / w);
        (x == 0 || y == 0 || x == w - 1 || y == h - 1) && p[3] > 192
    }) {
        return false;
    }
    let inner = crate::ui::resample_premul_bgra(
        &high.px,
        sw,
        sh,
        0,
        0,
        sw - 1,
        sh - 1,
        w - 2,
        h - 2,
        false,
    );
    scaled.fill(0);
    for (src, dst) in inner
        .chunks_exact((w as usize - 2) * 4)
        .zip(scaled.chunks_exact_mut(w as usize * 4).skip(1))
    {
        dst[4..4 + src.len()].copy_from_slice(src);
    }
    let total: usize = low
        .px
        .iter()
        .zip(&scaled)
        .map(|(a, b)| a.abs_diff(*b) as usize)
        .sum();
    if total > 16 * scaled.len() {
        return false;
    }
    // 同一轮廓在不同尺寸下会有亚像素偏移。仅允许邻域中已有的颜色，
    // 并限制各通道的整体偏移，避免把变色状态或新增角标当成抗锯齿。
    let mut worst = [0u8; 4];
    let mut bias = [0i32; 4];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                let a = low.px[i + c];
                bias[c] += a as i32 - scaled[i + c] as i32;
                let mut min = 255;
                let mut max = 0;
                for j in (y - 1).max(0)..=(y + 1).min(h - 1) {
                    for k in (x - 1).max(0)..=(x + 1).min(w - 1) {
                        let v = scaled[((j * w + k) * 4) as usize + c];
                        min = min.min(v);
                        max = max.max(v);
                    }
                }
                worst[c] = worst[c].max(a.abs_diff(a.clamp(min, max)));
            }
        }
    }

    worst.iter().all(|v| *v <= 36) && bias.iter().all(|v| v.abs() <= 15 * w * h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(size: u32, color: [u8; 4]) -> IconPixels {
        IconPixels {
            w: size,
            h: size,
            px: Arc::new(color.repeat((size * size) as usize)),
        }
    }

    fn request(frame: IconPixels) -> Arc<Request> {
        Arc::new(Request {
            key: "tray:1".into(),
            exe: "test".into(),
            pid: 1,
            frame,
            padded: false,
            app: None,
            window: None,
        })
    }

    #[test]
    fn only_padded_windows_allow_a_soft_outer_ring() {
        // 模拟窗口缩图在主体周围保留一圈半透明抗锯齿像素。
        let high = solid(84, [0, 110, 255, 255]);
        let mut low = solid(22, [0, 110, 255, 255]);
        let data = Arc::make_mut(&mut low.px);
        for (i, pixel) in data.chunks_exact_mut(4).enumerate() {
            if matches!(i % 22, 0 | 21) || matches!(i / 22, 0 | 21) {
                pixel.copy_from_slice(&[0, 27, 64, 64]);
            }
        }
        assert!(matches_frame(&low, &high, true));
        assert!(!matches_frame(&low, &high, false));
        // 即使主体一致，内部新增的蓝色状态点也必须显示。
        let center = (11 * 22 + 11) * 4;
        Arc::make_mut(&mut low.px)[center..center + 4].copy_from_slice(&[255, 0, 0, 255]);
        assert!(!matches_frame(&low, &high, true));
    }

    #[test]
    fn switches_resources_and_keeps_unknown_frames() {
        let mut resources = Resources::default();
        let colors = [[170, 30, 40, 255], [20, 180, 50, 255]];
        resources.0.push_back((
            "test".into(),
            1,
            colors.map(|color| solid(96, color)).to_vec(),
        ));
        for color in [colors[0], colors[1], colors[0]] {
            let icon = resources.resolve(&request(solid(32, color))).unwrap();
            assert!(same(&icon, &solid(96, color)));
        }
        // 新头像、透明闪烁帧和单像素角标不能被静态资源抹掉。
        for color in [[0; 4], [90, 90, 90, 255]] {
            assert!(resources.resolve(&request(solid(32, color))).is_none());
        }
        let mut badge = solid(32, colors[0]);
        Arc::make_mut(&mut badge.px)[0..4].copy_from_slice(&[20, 30, 255, 255]);
        assert!(resources.resolve(&request(badge)).is_none());
    }

    #[test]
    fn ambiguous_resources_and_changed_frames_do_not_share_one_icon() {
        let color = [20, 30, 40, 255];
        let high = solid(96, color);
        let old = request(solid(32, color));
        let new = request(solid(32, [21, 30, 40, 255]));
        let mut resources = Resources::default();
        resources.0.push_back((
            "test".into(),
            1,
            vec![high.clone(), solid(96, [21, 30, 40, 255])],
        ));
        assert!(resources.resolve(&old).is_none());
        let mut entries = VecDeque::from([old.clone(), new.clone()].map(|request| Entry {
            request,
            result: None,
        }));
        assert!(publish(&mut entries, &old, Some(high.clone())));
        assert!(!publish(&mut entries, &new, Some(high.clone())));
        assert!(entries[1].result.is_none());
        entries.pop_front();
        assert!(!publish(&mut entries, &old, Some(high)));
    }
}
