//! 托盘高清资源只用于显示。后台按应用收集候选，按当前帧匹配，失败时继续画原图。
mod electron;
use super::*;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::OnceLock;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW;

// 工作队列和历史状态均有上限，防止动画帧持续积压。大小图资源最多约 12 MiB。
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
    capture: Option<IconPixels>,
    snapshot: Option<IconPixels>,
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
        capture: Option<IconPixels>,
        snapshot: Option<IconPixels>,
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
                && r.capture.is_some() == capture.is_some()
                && same_source(&snapshot, &r.snapshot)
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
                            let (result, verified) = match resources.match_small(&request) {
                                SmallMatch::Unique(icon) => (Some(icon), true),
                                SmallMatch::Missing => (resources.resolve(&request), false),
                                SmallMatch::Ambiguous => continue,
                            };
                            let mut entries = results.lock().unwrap_or_else(|e| e.into_inner());
                            if publish(&mut entries, &request, result, verified) {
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
            capture,
            snapshot,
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
    verified: bool,
) -> bool {
    let Some(icon) = result else { return false };
    // 通过同组原生小图逐像素核对后，允许快照和不同背景上的实时帧共用高清图。
    if !verified
        && entries.iter().any(|e| {
            e.request.key == request.key
                && e.result.as_ref().is_some_and(|prev| same(prev, &icon))
                && !same(&e.request.frame, &request.frame)
        })
    {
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
struct Resources(VecDeque<(String, u32, Vec<Group>)>);

/// 每个索引独立绑定大图与小图，不跨 DLL、索引或状态配对。
struct Group {
    high: IconPixels,
    small: Vec<IconPixels>,
}

/// 多组共用小图时不能再用近似匹配猜测当前状态。
enum SmallMatch {
    Missing,
    Unique(IconPixels),
    Ambiguous,
}

impl Resources {
    fn groups(&mut self, r: &Request) -> Option<&[Group]> {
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
        Some(&self.0.back()?.2)
    }

    /// Explorer 常用独立绘制的小图。核对原生尺寸，避免把高清图缩小后误判为不同图案。
    fn match_small(&mut self, r: &Request) -> SmallMatch {
        let mut result = None;
        let mut common: Option<&IconPixels> = None;
        let Some(groups) = self.groups(r) else {
            return SmallMatch::Missing;
        };
        for group in groups {
            if group.high.w <= r.frame.w || group.high.h <= r.frame.h {
                continue;
            }
            if group.small.iter().any(|small| match &r.capture {
                Some(raw) => matches_capture(raw, small),
                None => {
                    let reference = fit_tray_icon(crate::dock::icons::defringe_white_matte_edges(
                        small.clone(),
                    ));
                    // PNG 经 Shell 与 GDI 两次预乘可能有少量舍入误差，逐通道限制差异。
                    reference.w == r.frame.w
                        && reference.h == r.frame.h
                        && reference
                            .px
                            .iter()
                            .zip(r.frame.px.iter())
                            .all(|(a, b)| a.abs_diff(*b) <= 4)
                }
            }) {
                // 同一套图标可能只有其中一份提供 96px 原图。若双方的 64px 图逐字节相同，
                // 直接使用共同版本，避免将系统缩放差异误认为不同状态。
                let medium = group.small.iter().find(|p| p.w == 64);
                if result.as_ref().is_some_and(|prev| !same(prev, &group.high)) {
                    let Some((a, b)) = common.zip(medium).filter(|(a, b)| same(a, b)) else {
                        return SmallMatch::Ambiguous;
                    };
                    result = Some(fit_tray_icon(a.clone()));
                    common = Some(b);
                    continue;
                }
                common = medium;
                result = Some(group.high.clone());
            }
        }
        // 部分程序只向 Shell 提供高清状态图。先验证当前截图，绝不能用旧快照覆盖新消息。
        if result.is_none() {
            if let (Some(raw), Some(snapshot)) = (&r.capture, &r.snapshot) {
                if snapshot.w >= r.frame.w
                    && snapshot.w == snapshot.h
                    && matches_capture(raw, snapshot)
                {
                    result = Some(fit_tray_icon(snapshot.clone()));
                }
            }
        }
        result.map_or(SmallMatch::Missing, SmallMatch::Unique)
    }

    /// 仅检查该应用拥有的资源。多种状态同时符合时放弃替换。
    fn resolve(&mut self, r: &Request) -> Option<IconPixels> {
        let low = &r.frame;
        let candidates = self.groups(r)?;
        // 同一资源组不同索引可能代表仅差一个小角标的状态。多个匹配时保留原帧。
        let mut matched = None;
        for group in candidates {
            let icon = &group.high;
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

/// Electron、Flutter 和原生应用常把状态图标单独分发。只查固定资源目录，
/// 不递归遍历用户目录，不跟随链接，优先读取名称包含 tray 的图标。
fn icon_files(exe: &str) -> Vec<String> {
    let Some(root) = Path::new(exe).parent() else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for dir in [
        "resources",
        "resources/icons",
        "data/flutter_assets/assets/images",
        "data/flutter_assets/assets/icons",
        "assets/icons",
        "icons",
        "",
    ] {
        let folder = root.join(dir);
        if folder.is_symlink() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for file in entries.take(256).flatten() {
            let path = file.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ico"))
                && file.file_type().is_ok_and(|ty| ty.is_file())
                && file
                    .metadata()
                    .is_ok_and(|meta| meta.len() <= 4 * 1024 * 1024)
            {
                files.push(path.to_string_lossy().into_owned());
            }
        }
    }
    files.sort_by_cached_key(|path| !path.to_ascii_lowercase().contains("tray"));
    files.truncate(8);
    files
}

/// Explorer 托管的系统图标没有独立 EXE，只检查系统通知区组件，仍需逐像素确认。
fn system_files() -> Vec<String> {
    let mut dir = [0u16; 260];
    let n =
        unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut dir)) }
            as usize;
    if n == 0 || n >= dir.len() {
        return Vec::new();
    }
    let root = String::from_utf16_lossy(&dir[..n]);
    ["bthprops.cpl", "hotplug.dll", "stobject.dll"]
        .into_iter()
        .map(|name| format!("{root}\\{name}"))
        .collect()
}

/// 按图标组提取多个状态。所有返回的 HICON 均由转换函数接管并销毁。
fn extract(exe: &str, pid: u32) -> Vec<Group> {
    let mut icons = Vec::new();
    let paths = if exe.is_empty() {
        system_files()
    } else if !Path::new(exe).is_absolute() || exe.starts_with(r"\\") {
        return icons;
    } else {
        if let Some(pair) = Path::new(exe).parent().and_then(electron::tray_pair) {
            icons.push(pair);
        }
        std::iter::once(exe.to_owned())
            .chain(icon_files(exe))
            .chain(modules(exe, pid))
            .collect()
    };
    for path in paths {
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
        for (index, handle) in handles
            .into_iter()
            .enumerate()
            .filter(|(_, h)| !h.is_invalid())
        {
            if let Some(icon) = crate::dock::icons::hicon_to_pixels(handle, RESOURCE_SIZE as u32) {
                // 按原始索引提取，某组缺图时不能让后面的组错位。
                let small = [16, 32, 64]
                    .into_iter()
                    .filter_map(|size| {
                        let mut one = [HICON::default()];
                        unsafe {
                            PrivateExtractIconsW(
                                &file,
                                index as i32,
                                size,
                                size,
                                Some(&mut one),
                                None,
                                0,
                            );
                        }
                        if one[0].is_invalid() {
                            return None;
                        }
                        crate::dock::icons::hicon_reference_pixels(one[0], size as u32)
                    })
                    .collect();
                icons.push(Group {
                    high: fit_tray_icon(icon),
                    small,
                });
            }
        }
        if icons.len() == GROUPS {
            break;
        }
    }
    icons
}

/// 在抠图前按 Explorer 的双线性缩放和背景合成方式逐像素核对。
/// 高 DPI 下控件坐标取整可能偏一像素，采样外圈恰好允许各方向平移一格。
fn matches_capture(raw: &IconPixels, small: &IconPixels) -> bool {
    let stride = raw.w as usize;
    let size = stride - 2;
    let Some((b, g, r, _)) =
        crate::dock::icons::sample_perimeter_background(&raw.px, stride, stride)
    else {
        return false;
    };
    let bg = [b, g, r];
    let Some(scaled) = normalize_square(small, size as u32) else {
        return false;
    };
    for (dx, dy) in [
        (1, 1),
        (2, 1),
        (0, 1),
        (1, 0),
        (1, 2),
        (0, 0),
        (2, 0),
        (0, 2),
        (2, 2),
    ] {
        let mut sum = 0usize;
        let valid = scaled.px.chunks_exact(4).enumerate().all(|(i, p)| {
            let j = ((i / size + dy) * stride + i % size + dx) * 4;
            for c in 0..3 {
                let expected = p[c] as u16 + ((255 - p[3] as u16) * bg[c] as u16 + 127) / 255;
                let diff = expected.abs_diff(raw.px[j + c] as u16);
                // 只允许背景噪声与预乘舍入误差，单点超限即拒绝，避免吞掉小角标。
                if diff > 10 {
                    return false;
                }
                sum += diff as usize;
            }
            true
        });
        if valid && sum <= size * size * 3 * 3 {
            return true;
        }
    }
    false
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
            capture: None,
            snapshot: None,
            padded: false,
            app: None,
            window: None,
        })
    }

    #[test]
    fn identical_medium_resource_resolves_different_high_resampling() {
        let mut resources = Resources::default();
        let low = solid(32, [12, 22, 32, 255]);
        let medium = solid(64, [12, 22, 32, 255]);
        let variants = vec![low.clone(), medium.clone()];
        resources.0.push_back((
            "test".into(),
            1,
            vec![
                Group {
                    high: solid(96, [13, 22, 32, 255]),
                    small: variants.clone(),
                },
                Group {
                    high: solid(96, [12, 22, 32, 255]),
                    small: variants,
                },
            ],
        ));
        let req = request(low);
        assert!(matches!(resources.match_small(&req),SmallMatch::Unique(p) if same(&p,&medium)));
        resources.0.front_mut().unwrap().2[1].small[1] = solid(64, [200, 200, 200, 255]);
        assert!(matches!(resources.match_small(&req), SmallMatch::Ambiguous));
    }

    #[test]
    fn original_snapshot_requires_live_confirmation_after_each_refresh() {
        // 使用带竖纹的图案，纯色块会被实时采样过滤为任务栏背景。
        let mut snapshot = solid(64, [30, 70, 90, 255]);
        for (i, pixel) in Arc::make_mut(&mut snapshot.px)
            .chunks_exact_mut(4)
            .enumerate()
        {
            if i % 16 < 8 {
                pixel[1] = 150;
            }
        }
        let scaled = normalize_square(&snapshot, 32).unwrap();
        let mut raw = solid(34, [210, 210, 210, 255]);
        for y in 1..33 {
            for x in 1..33 {
                let i = (y * 34 + x) * 4;
                let j = ((y - 1) * 32 + x - 1) * 4;
                Arc::make_mut(&mut raw.px)[i..i + 4].copy_from_slice(&scaled.px[j..j + 4]);
            }
        }
        let cache = TrayIconCache::default();
        cache.insert_if_changed("tray:1", snapshot.clone(), 1);
        let mut resources = Resources::default();
        for generation in 2..=4 {
            // 模拟收到一枚角标再恢复，原快照不能代替变化中的实时帧。
            let i = (17 * 34 + 17) * 4;
            Arc::make_mut(&mut raw.px)[i] = if generation == 3 { 230 } else { 30 };
            let (frame, capture) = tray_sample(raw.clone()).unwrap();
            cache.insert_with_source("tray:1", frame, generation, IconSource::Live, capture);
            let (shown, cap, snap) = cache.display_sample("tray:1").unwrap();
            let mut req = request(shown);
            let q = Arc::get_mut(&mut req).unwrap();
            q.capture = cap;
            q.snapshot = snap;
            assert_eq!(
                matches!(resources.match_small(&req), SmallMatch::Unique(_)),
                generation != 3
            );
            assert!(cache.has_live_sample("tray:1", generation));
        }
    }

    #[test]
    fn small_variant_tracks_snapshot_and_live_background_but_rejects_badges() {
        // 小尺寸单独绘制，高清版本缩小后无法逐点相等。
        let mut small = solid(16, [0; 4]);
        for y in 2..14 {
            for x in 2..14 {
                let i = (y * 16 + x) * 4;
                Arc::make_mut(&mut small.px)[i..i + 4].copy_from_slice(&[80, 60, 30, 128]);
            }
        }
        let high = solid(96, [160, 120, 60, 255]);
        let mut resources = Resources::default();
        resources.0.push_back((
            "test".into(),
            1,
            vec![Group {
                high: high.clone(),
                small: vec![small.clone()],
            }],
        ));
        let mut req = request(fit_tray_icon(small.clone()));
        assert!(matches!(resources.match_small(&req), SmallMatch::Unique(_)));

        // 模拟 200% 缩放且横向偏移一个物理像素的 Explorer 采样。
        let mut raw = solid(34, [200, 200, 200, 255]);
        let scaled = normalize_square(&small, 32).unwrap();
        for (i, p) in scaled.px.chunks_exact(4).enumerate() {
            let j = ((i / 32 + 1) * 34 + i % 32 + 2) * 4;
            for c in 0..3 {
                Arc::make_mut(&mut raw.px)[j + c] = p[c] + ((255 - p[3] as u16) * 200 / 255) as u8;
            }
        }
        let (frame, capture) = tray_sample(raw.clone()).unwrap();
        let r = Arc::get_mut(&mut req).unwrap();
        r.frame = frame;
        r.capture = capture;
        assert!(matches!(resources.match_small(&req), SmallMatch::Unique(_)));
        resources.0.front_mut().unwrap().2.push(Group {
            high: solid(96, [40, 120, 60, 255]),
            small: vec![small],
        });
        assert!(matches!(resources.match_small(&req), SmallMatch::Ambiguous));
        let i = (17 * 34 + 17) * 4;
        Arc::make_mut(&mut raw.px)[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
        Arc::get_mut(&mut req).unwrap().capture = Some(raw);
        assert!(matches!(resources.match_small(&req), SmallMatch::Missing));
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
            colors
                .into_iter()
                .map(|color| Group {
                    high: solid(96, color),
                    small: vec![],
                })
                .collect(),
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
            [high.clone(), solid(96, [21, 30, 40, 255])]
                .into_iter()
                .map(|high| Group {
                    high,
                    small: vec![],
                })
                .collect(),
        ));
        assert!(resources.resolve(&old).is_none());
        let mut entries = VecDeque::from([old.clone(), new.clone()].map(|request| Entry {
            request,
            result: None,
        }));
        assert!(publish(&mut entries, &old, Some(high.clone()), false));
        assert!(!publish(&mut entries, &new, Some(high.clone()), false));
        assert!(entries[1].result.is_none());
        entries.pop_front();
        assert!(!publish(&mut entries, &old, Some(high), false));
    }
}
