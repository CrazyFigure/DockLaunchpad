//! 配置字段描述：标题、提示、读写与取值范围（6 个可配置标签页的数据驱动模型）。

use crate::config::{
    clamp_gesture_threshold, snap_icon_size_dp, snap_scan_interval_secs, Config,
    DEFAULT_GESTURE_THRESHOLD, GESTURE_THRESHOLD_STEP, MAX_GESTURE_THRESHOLD,
    MIN_GESTURE_THRESHOLD,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    // 通用
    HideTaskbar,
    TaskbarAutohide,
    ElevateAdmin,
    AutoCheckUpdate,
    HotkeyLaunchpad,
    HotkeyDock,
    HotkeyTopbar,
    HotkeyRestore,
    // Dock
    DockEnabled,
    DockDisplayMode,
    DockHideMode,
    TriggerEdge,
    ShowDelay,
    HideDelay,
    BottomOffset,
    IconSize,
    IconGap,
    Magnify,
    MagnifyScale,
    MagnifyRange,
    ShowLaunchpad,
    ShowRunning,
    ShowDot,
    ShowTrash,
    ShowFolders,
    ShowWindowPreview,
    // 顶部栏
    TopbarEnabled,
    TopbarDisplayMode,
    TopbarHeight,
    AdaptiveColor,
    ColorSpeed,
    ShowActiveApp,
    ClockFormat,
    StIme,
    StNetwork,
    StBrightness,
    StVolume,
    StBattery,
    FullscreenYield,
    // 启动台
    LpWallpaperBlur,
    LpIconSize,
    LpRoundness,
    LpGridCols,
    LpGridRows,
    LpScanInterval,
    LpIconRebuildInterval,
    LpScanOnShow,
    LpEventWatch,
    LpRefreshChangedIcons,
    // 鼠标手势
    Touchpad,
    GesturesEnabled,
    GestureSpaces,
    GesturesSwapLr,
    GesturesThreshold,
    // 外观
    Theme,
    DockMaterial,
    Opacity,
    DockRadius,
    IconRoundness,
    AccentColor,
    ReduceMotion,
}

pub type Fmt = fn(f32) -> String;

pub type Options = &'static [(&'static str, &'static str)];

const DISPLAY_DOCK: Options = &[("primary", "仅主屏"), ("cursor", "跟随鼠标屏"), ("all", "所有屏")];
const DISPLAY_BAR: Options = &[("primary", "仅主屏"), ("all", "所有屏")];
const HIDE_MODE: Options = &[("smart_maximized", "智能避让"), ("always", "始终显示"), ("auto", "自动隐藏")];
const THEME: Options = &[("system", "跟随系统"), ("light", "浅色"), ("dark", "深色")];
const DOCK_MATERIAL: Options = &[("liquid_glass", "液态玻璃"), ("classic", "经典磨砂"), ("transparent", "透明玻璃")];
const ROUNDNESS: Options = &[("macos", "圆角"), ("none", "原始")];
const ACCENT: Options = &[
    ("system", "系统"),
    ("#0A84FF", "蓝"),
    ("#30D158", "绿"),
    ("#FF9F0A", "橙"),
    ("#FF453A", "红"),
    ("#BF5AF2", "紫"),
];
const CLOCK: Options = &[
    ("M月d日 E HH:mm", "月日 周 时分"),
    ("M月d日 HH:mm", "月日 时分"),
    ("E HH:mm", "周 时分"),
    ("HH:mm", "24小时"),
    ("12h:mm", "12小时"),
];
const TRIGGER_EDGE_OPTS: Options = &[("2", "2 px"), ("4", "4 px"), ("6", "6 px"), ("8", "8 px"), ("10", "10 px")];
const SHOW_DELAY_OPTS: Options = &[("0", "立即"), ("20", "快"), ("40", "默认"), ("80", "慢")];
const HIDE_DELAY_OPTS: Options = &[("150", "快"), ("250", "默认"), ("500", "较慢"), ("800", "慢")];
const BOTTOM_OFFSET_OPTS: Options = &[
    ("0", "贴底"),
    ("6", "紧凑"),
    ("12", "适中"),
    ("18", "宽松"),
    ("24", "极宽"),
];
const ICON_SIZE_OPTS: Options = &[
    ("36", "小"),
    ("42", "较小"),
    ("48", "中"),
    ("54", "大"),
    ("60", "超大"),
];
const ICON_GAP_OPTS: Options = &[("4", "紧凑"), ("8", "默认"), ("12", "适中"), ("16", "宽松")];
const MAGNIFY_SCALE_OPTS: Options = &[("1.2", "轻微"), ("1.45", "适中"), ("1.7", "明显"), ("2.0", "强烈")];
const MAGNIFY_RANGE_OPTS: Options = &[("1.5", "窄"), ("2.5", "默认"), ("3.5", "宽"), ("4.5", "极宽")];
const TOPBAR_HEIGHT_OPTS: Options = &[("26", "紧凑"), ("30", "标准"), ("34", "宽松"), ("38", "大号")];
const COLOR_SPEED_OPTS: Options = &[("0", "瞬时切换"), ("100", "短过渡"), ("150", "中等过渡"), ("300", "长过渡")];
const OPACITY_OPTS: Options = &[("0.55", "通透"), ("0.78", "标准"), ("0.90", "浓郁"), ("1.0", "不透明")];
const DOCK_RADIUS_OPTS: Options = &[("10", "小"), ("15", "标准"), ("22", "大"), ("30", "胶囊")];

// 周期以秒保存，关闭仅切换原有开关。
const UPDATE_INTERVAL_OPTS: Options = &[
    ("300", "5分钟"), ("600", "10分钟"), ("1800", "30分钟"), ("3600", "1小时"),
    ("21600", "6小时"), ("43200", "12小时"), ("86400", "24小时"), ("0", "关闭"),
];

// 启动台预设选项
const LP_ICON_SIZE_OPTS: Options = &[
    ("44", "极小"),
    ("50", "偏小"),
    ("56", "标准"),
    ("64", "偏大"),
    ("72", "超大"),
];
const LP_ROUNDNESS_OPTS: Options = &[("0", "微圆角"), ("1", "标准"), ("2", "圆润")];
const LP_GRID_COLS_OPTS: Options = &[("0", "自动"), ("5", "5 列"), ("6", "6 列"), ("7", "7 列"), ("8", "8 列"), ("9", "9 列")];
const LP_GRID_ROWS_OPTS: Options = &[("0", "自动"), ("3", "3 行"), ("4", "4 行"), ("5", "5 行"), ("6", "6 行")];
// 重建涉及磁盘缓存，最短周期为一分钟。
const LP_ICON_REBUILD_INTERVAL_OPTS: Options = &[
    ("60", "1 分钟"),
    ("300", "5 分钟"),
    ("600", "10 分钟"),
    ("1800", "30 分钟"),
    ("3600", "1 小时"),
    ("0", "关闭"),
];
const LP_SCAN_INTERVAL_OPTS: Options = &[
    ("10", "10 秒"),
    ("20", "20 秒"),
    ("30", "30 秒"),
    ("60", "1 分钟"),
    ("300", "5 分钟"),
    ("0", "关闭"),
];

fn nearest_opt(val: f32, opts: Options) -> usize {
    opts.iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| {
            let da = (a.parse::<f32>().unwrap_or(0.0) - val).abs();
            let db = (b.parse::<f32>().unwrap_or(0.0) - val).abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn fmt_pct_num(v: f32) -> String {
    format!("{v:.0}%")
}

impl Field {
    pub fn title(&self) -> &'static str {
        match self {
            Field::HideTaskbar => "启动时隐藏 Windows 任务栏",
            Field::TaskbarAutohide => "同步开启系统任务栏自动隐藏",
            Field::ElevateAdmin => "管理员模式（兼容提权窗口手势）",
            Field::AutoCheckUpdate => "自动检查更新",
            Field::HotkeyLaunchpad => "打开 / 收起启动台",
            Field::HotkeyDock => "显示 / 隐藏 Dock",
            Field::HotkeyTopbar => "显示 / 隐藏顶部栏",
            Field::HotkeyRestore => "紧急恢复任务栏",
            Field::DockEnabled => "启用 Dock",
            Field::DockDisplayMode => "显示位置",
            Field::DockHideMode => "显隐模式",
            Field::TriggerEdge => "触发边缘高度",
            Field::ShowDelay => "弹出延迟",
            Field::HideDelay => "隐藏延迟",
            Field::BottomOffset => "底部间距",
            Field::IconSize => "图标尺寸",
            Field::IconGap => "图标间距",
            Field::Magnify => "悬停放大",
            Field::MagnifyScale => "放大倍率",
            Field::MagnifyRange => "波浪影响范围",
            Field::ShowLaunchpad => "显示启动台图标",
            Field::ShowRunning => "显示运行中的应用",
            Field::ShowDot => "显示运行指示点",
            Field::ShowTrash => "显示回收站",
            Field::ShowFolders => "显示文件夹堆栈",
            Field::ShowWindowPreview => "悬停预览应用窗口",
            Field::TopbarEnabled => "启用顶部栏",
            Field::TopbarDisplayMode => "多屏策略",
            Field::TopbarHeight => "栏高",
            Field::AdaptiveColor => "最大化窗口自动取色适配",
            Field::ColorSpeed => "取色过渡速度",
            Field::ShowActiveApp => "显示前台应用名称",
            Field::ClockFormat => "时钟格式",
            Field::StIme => "输入法",
            Field::StNetwork => "网络",
            Field::StBrightness => "屏幕亮度",
            Field::StVolume => "音量",
            Field::StBattery => "电量",
            Field::FullscreenYield => "全屏或远控时自动让位",
            Field::LpWallpaperBlur => "桌面壁纸毛玻璃背景",
            Field::LpIconSize => "图标尺寸",
            Field::LpRoundness => "图标圆角风格",
            Field::LpGridCols => "每页列数",
            Field::LpGridRows => "每页行数",
            Field::LpIconRebuildInterval => "自动重建图标缓存",
            Field::LpScanInterval => "后台定时扫描",
            Field::LpScanOnShow => "打开启动台时静默刷新",
            Field::LpEventWatch => "事件驱动即时感知安装/卸载",
            Field::LpRefreshChangedIcons => "源文件更新时自动刷新图标",
            Field::Touchpad => "启用三指横滑",
            Field::GesturesEnabled => "启用全局右键手势",
            Field::GestureSpaces => "横滑切换最大化窗口和桌面",
            Field::GesturesSwapLr => "反转左右划切换方向",
            Field::GesturesThreshold => "手势识别匹配度",
            Field::Theme => "主题模式",
            Field::DockMaterial => "Dock 材质",
            Field::Opacity => "背景不透明度",
            Field::DockRadius => "Dock 圆角",
            Field::IconRoundness => "Dock 图标圆角裁切",
            Field::AccentColor => "强调色",
            Field::ReduceMotion => "减少动态效果",
        }
    }

    pub fn tip(&self) -> &'static str {
        match self {
            Field::HideTaskbar => "启动后隐藏任务栏；退出或异常时由守护进程自动恢复。",
            Field::TaskbarAutohide => "消除最大化窗口底部空白，退出时还原原始状态。",
            Field::ElevateAdmin => "开启后将以管理员权限重启，使任务管理器等提权窗口上的右键手势和热键同样生效。",
            Field::AutoCheckUpdate => "启动约 10 秒后首次检查，失败后 5 分钟重试。",
            Field::HotkeyLaunchpad => "点击后按下新组合键（需含 Ctrl/Alt/Win）；Esc 取消，Backspace 恢复默认。",
            Field::HotkeyDock => "点击后按下新组合键（需含 Ctrl/Alt/Win）；Esc 取消，Backspace 恢复默认。",
            Field::HotkeyTopbar => "点击后按下新组合键（需含 Ctrl/Alt/Win）；Esc 取消，Backspace 恢复默认。",
            Field::HotkeyRestore => "由守护进程监听，主进程卡死或崩溃时也能呼出任务栏。",
            Field::DockHideMode => "智能避让时触底呼出。始终显示时上下等距，顶栏保留桌面背景。",
            Field::TriggerEdge => "屏幕底部可触发 Dock 浮出的边缘高度。",
            Field::MagnifyRange => "从鼠标向两侧计算，距离越远放大越弱。",
            Field::ShowLaunchpad => "在 Dock 栏最左侧展示启动台快捷入口，点击切换启动台覆盖面板。",
            Field::ShowWindowPreview => "悬停在运行中的应用图标上时，显示其打开窗口的实时缩略图。",
            Field::AdaptiveColor => "前台窗口最大化时，顶部栏自动同步其标题栏颜色。",
            Field::ColorSpeed => "控制顶部栏取到新颜色后的渐变时长，不影响取色频率。",
            Field::FullscreenYield => "全屏或名单中的远控应用最大化时，隐藏所在屏幕的顶部菜单栏。",
            Field::LpWallpaperBlur => "读取当前桌面壁纸做高斯模糊后作为启动台全屏背景。",
            Field::LpIconSize => "调整启动台全屏网格与文件夹内图标显示尺寸。",
            Field::LpRoundness => "控制启动台应用图标方形边框的圆角弧度。",
            Field::LpGridCols => "「自动」按显示器分辨率与缩放比动态适配推荐列数。",
            Field::LpGridRows => "「自动」按显示器分辨率与缩放比动态适配推荐行数。",
            Field::LpIconRebuildInterval => "定期清空并重新提取启动台图标，不影响应用扫描。",
            Field::LpScanInterval => "后台定期复检快捷方式与已安装应用目录。",
            Field::LpScanOnShow => "每次打开启动台后（至少间隔 5 秒）静默检查应用列表变化。",
            Field::LpEventWatch => "通过系统文件变更事件秒级同步桌面、开始菜单与商店应用增删。",
            Field::LpRefreshChangedIcons => "快捷方式指向或目标程序更新时自动清理旧图标磁盘缓存。",
            Field::Touchpad => "适用于 Windows 精确式触控板，横滑仅作用于光标所在屏幕；关闭鼠标手势不影响触控板，关闭或退出后恢复系统原设置。",
            Field::GesturesEnabled => "按住鼠标右键拖动切换应用或桌面、打开窗口切换器、任务视图或启动台；远控名单程序自动放行。",
            Field::GestureSpaces => "鼠标右键横滑与触控板三指横滑共用：最大化和全屏窗口各占一项，最小化后仍保留；切到桌面时收起本屏大窗口，关闭后按应用切换。",
            Field::GesturesSwapLr => "鼠标右键横滑与触控板三指横滑共用：默认左滑前进，右键下左折切到右侧桌面；启用后左右方向同时反转。",
            Field::GesturesThreshold => "动作形态与有效轨迹最低匹配度（50%–95%，默认 70%）；越高越防误触。",
            Field::DockMaterial => "透明玻璃保留背景细节和细亮边，液态玻璃带折射，经典磨砂更柔和。",
            Field::Opacity => "调节顶部栏壁纸融合通透度与 Dock 托盘不透明度。",
            Field::AccentColor => "自定义控件与高亮强调色，选择首项自动跟随 Windows 主题色。",
            Field::ReduceMotion => "关闭波浪弹簧与显隐滑动动画。",
            _ => "",
        }
    }

    /// 直接读取悬停档位的配置值，避免提示与写入配置的预设分开维护。
    pub fn choice_tip(&self, cfg: &Config, index: usize) -> Option<String> {
        let (_, options) = self.get_choice(cfg)?;
        let &(value, label) = options.get(index)?;
        let param = match self {
            Field::ShowDelay | Field::HideDelay | Field::ColorSpeed => format!("{value} ms"),
            Field::BottomOffset | Field::IconSize | Field::IconGap | Field::TopbarHeight
            | Field::DockRadius | Field::LpIconSize => format!("{value} dp"),
            Field::MagnifyScale => format!("{value} 倍"),
            Field::MagnifyRange => format!("相邻图标中心距的 {value} 倍"),
            Field::Opacity => fmt_pct_num(value.parse::<f32>().ok()? * 100.0),
            // 圆角配置存的是档位编号，按渲染时的半径比例展示。
            Field::LpRoundness => {
                let ratio = crate::config::roundness_ratio(value.parse().ok()?);
                format!("半径为图标边长的 {}%", (ratio * 1000.0).round() / 10.0)
            }
            Field::AutoCheckUpdate if value == "0" => return Some("关闭自动检查，仍可手动检测更新".into()),
            Field::AutoCheckUpdate => label.to_string(),
            Field::LpScanInterval if value == "0" => "停用定时扫描".to_string(),
            Field::LpIconRebuildInterval if value == "0" => "停用自动重建".to_string(),
            Field::LpScanInterval | Field::LpIconRebuildInterval => format!("{value} 秒"),
            Field::TriggerEdge | Field::LpGridCols | Field::LpGridRows => label.to_string(),
            _ => return None,
        };
        // 已标明单位的按钮无需重复显示同一数值。
        let detail = if label == param { param } else { format!("{label}（{param}）") };
        Some(format!("{} · {detail}  {}", self.title(), self.tip()).trim_end().to_string())
    }

    pub fn is_hotkey(&self) -> bool {
        matches!(
            self,
            Field::HotkeyLaunchpad | Field::HotkeyDock | Field::HotkeyTopbar | Field::HotkeyRestore
        )
    }

    pub fn get_bool(&self, c: &Config) -> Option<bool> {
        let g = &c.general;
        let d = &c.dock;
        let t = &c.topbar;
        let lp = &c.launchpad;
        Some(match self {
            Field::HideTaskbar => g.hide_taskbar_on_start,
            Field::TaskbarAutohide => g.taskbar_autohide,
            Field::ElevateAdmin => g.elevate_for_admin_windows,
            Field::DockEnabled => d.enabled,
            Field::Magnify => d.magnify_enabled,
            Field::ShowLaunchpad => d.show_launchpad,
            Field::ShowRunning => d.show_running_apps,
            Field::ShowDot => d.show_running_dot,
            Field::ShowTrash => d.show_trash,
            Field::ShowFolders => d.show_folders,
            Field::ShowWindowPreview => d.show_window_preview,
            Field::TopbarEnabled => t.enabled,
            Field::AdaptiveColor => t.adaptive_maximized_color,
            Field::ShowActiveApp => t.show_active_app,
            Field::StIme => t.has_status("ime"),
            Field::StNetwork => t.has_status("network"),
            Field::StBrightness => t.has_status("brightness"),
            Field::StVolume => t.has_status("volume"),
            Field::StBattery => t.has_status("battery"),
            Field::FullscreenYield => t.fullscreen_yield,
            Field::LpWallpaperBlur => lp.use_wallpaper_blur,
            Field::LpScanOnShow => lp.scan_on_show,
            Field::LpEventWatch => lp.event_watch_enabled,
            Field::LpRefreshChangedIcons => lp.refresh_changed_icons,
            Field::Touchpad => c.gestures.touchpad,
            Field::GesturesEnabled => c.gestures.enabled,
            Field::GestureSpaces => c.gestures.window_spaces,
            Field::GesturesSwapLr => c.gestures.swap_lr,
            Field::ReduceMotion => c.appearance.reduce_motion,
            _ => return None,
        })
    }

    pub fn set_bool(&self, c: &mut Config, v: bool) {
        let name = match self {
            Field::StIme => Some("ime"),
            Field::StNetwork => Some("network"),
            Field::StBrightness => Some("brightness"),
            Field::StVolume => Some("volume"),
            Field::StBattery => Some("battery"),
            _ => None,
        };
        if let Some(name) = name {
            c.topbar.status_items.retain(|s| s != name);
            if v {
                let order = ["ime", "network", "volume", "brightness", "battery"];
                let pos = order.iter().position(|o| *o == name).unwrap_or(0);
                let insert_at = c
                    .topbar
                    .status_items
                    .iter()
                    .position(|s| order.iter().position(|o| *o == s.as_str()).unwrap_or(9) > pos)
                    .unwrap_or(c.topbar.status_items.len());
                c.topbar.status_items.insert(insert_at, name.to_string());
            }
            return;
        }
        match self {
            Field::HideTaskbar => c.general.hide_taskbar_on_start = v,
            Field::TaskbarAutohide => c.general.taskbar_autohide = v,
            Field::ElevateAdmin => c.general.elevate_for_admin_windows = v,
            Field::DockEnabled => c.dock.enabled = v,
            Field::Magnify => c.dock.magnify_enabled = v,
            Field::ShowLaunchpad => c.dock.show_launchpad = v,
            Field::ShowRunning => c.dock.show_running_apps = v,
            Field::ShowDot => c.dock.show_running_dot = v,
            Field::ShowTrash => c.dock.show_trash = v,
            Field::ShowFolders => c.dock.show_folders = v,
            Field::ShowWindowPreview => c.dock.show_window_preview = v,
            Field::TopbarEnabled => c.topbar.enabled = v,
            Field::AdaptiveColor => c.topbar.adaptive_maximized_color = v,
            Field::ShowActiveApp => c.topbar.show_active_app = v,
            Field::FullscreenYield => c.topbar.fullscreen_yield = v,
            Field::LpWallpaperBlur => c.launchpad.use_wallpaper_blur = v,
            Field::LpScanOnShow => c.launchpad.scan_on_show = v,
            Field::LpEventWatch => c.launchpad.event_watch_enabled = v,
            Field::LpRefreshChangedIcons => c.launchpad.refresh_changed_icons = v,
            Field::Touchpad => c.gestures.touchpad = v,
            Field::GesturesEnabled => c.gestures.enabled = v,
            Field::GestureSpaces => c.gestures.window_spaces = v,
            Field::GesturesSwapLr => c.gestures.swap_lr = v,
            Field::ReduceMotion => c.appearance.reduce_motion = v,
            _ => {}
        }
    }

    /// (当前值, 最小, 最大, 步长, 格式化)
    pub fn get_num(&self, c: &Config) -> Option<(f32, f32, f32, f32, Fmt)> {
        match self {
            Field::GesturesThreshold => Some((
                clamp_gesture_threshold(c.gestures.threshold) as f32,
                MIN_GESTURE_THRESHOLD as f32,
                MAX_GESTURE_THRESHOLD as f32,
                GESTURE_THRESHOLD_STEP as f32,
                fmt_pct_num,
            )),
            _ => None,
        }
    }

    pub fn set_num(&self, c: &mut Config, v: f32) {
        if *self == Field::GesturesThreshold {
            let pct = clamp_gesture_threshold(v.round() as u8);
            c.gestures.threshold = pct;
        }
    }

    /// (当前索引, 选项)
    pub fn get_choice(&self, c: &Config) -> Option<(usize, Options)> {
        match self {
            Field::AutoCheckUpdate => {
                let secs = if c.general.auto_check_update { c.general.update_interval_secs() } else { 0 };
                return Some((nearest_opt(secs as f32, UPDATE_INTERVAL_OPTS), UPDATE_INTERVAL_OPTS));
            }
            Field::TriggerEdge => return Some((nearest_opt(c.dock.trigger_edge_px as f32, TRIGGER_EDGE_OPTS), TRIGGER_EDGE_OPTS)),
            Field::ShowDelay => return Some((nearest_opt(c.dock.show_delay_ms as f32, SHOW_DELAY_OPTS), SHOW_DELAY_OPTS)),
            Field::HideDelay => return Some((nearest_opt(c.dock.hide_delay_ms as f32, HIDE_DELAY_OPTS), HIDE_DELAY_OPTS)),
            Field::BottomOffset => return Some((nearest_opt(c.dock.bottom_offset_dp as f32, BOTTOM_OFFSET_OPTS), BOTTOM_OFFSET_OPTS)),
            Field::IconSize => return Some((nearest_opt(c.dock.icon_size_dp as f32, ICON_SIZE_OPTS), ICON_SIZE_OPTS)),
            Field::IconGap => return Some((nearest_opt(c.dock.icon_gap_dp as f32, ICON_GAP_OPTS), ICON_GAP_OPTS)),
            Field::MagnifyScale => return Some((nearest_opt(c.dock.magnify_scale, MAGNIFY_SCALE_OPTS), MAGNIFY_SCALE_OPTS)),
            Field::MagnifyRange => return Some((nearest_opt(c.dock.magnify_range, MAGNIFY_RANGE_OPTS), MAGNIFY_RANGE_OPTS)),
            Field::TopbarHeight => return Some((nearest_opt(c.topbar.height_dp as f32, TOPBAR_HEIGHT_OPTS), TOPBAR_HEIGHT_OPTS)),
            Field::ColorSpeed => return Some((nearest_opt(c.topbar.color_transition_ms as f32, COLOR_SPEED_OPTS), COLOR_SPEED_OPTS)),
            Field::Opacity => return Some((nearest_opt(c.appearance.opacity, OPACITY_OPTS), OPACITY_OPTS)),
            Field::DockRadius => return Some((nearest_opt(c.appearance.dock_corner_radius_dp as f32, DOCK_RADIUS_OPTS), DOCK_RADIUS_OPTS)),
            Field::LpIconSize => {
                let dp = snap_icon_size_dp(c.launchpad.icon_size_dp) as f32;
                return Some((nearest_opt(dp, LP_ICON_SIZE_OPTS), LP_ICON_SIZE_OPTS));
            }
            Field::LpRoundness => {
                let r = c.launchpad.icon_roundness.min(2) as f32;
                return Some((nearest_opt(r, LP_ROUNDNESS_OPTS), LP_ROUNDNESS_OPTS));
            }
            Field::LpGridCols => {
                let v = if c.launchpad.grid_cols == 0 { 0 } else { c.launchpad.grid_cols.clamp(5, 9) };
                return Some((nearest_opt(v as f32, LP_GRID_COLS_OPTS), LP_GRID_COLS_OPTS));
            }
            Field::LpGridRows => {
                let v = if c.launchpad.grid_rows == 0 { 0 } else { c.launchpad.grid_rows.clamp(3, 6) };
                return Some((nearest_opt(v as f32, LP_GRID_ROWS_OPTS), LP_GRID_ROWS_OPTS));
            }
            Field::LpIconRebuildInterval => {
                let secs = c.launchpad.icon_rebuild_interval_secs;
                let idx = nearest_opt(secs as f32, LP_ICON_REBUILD_INTERVAL_OPTS);
                return Some((idx, LP_ICON_REBUILD_INTERVAL_OPTS));
            }
            Field::LpScanInterval => {
                let secs = snap_scan_interval_secs(c.launchpad.scan_interval_secs);
                let idx = LP_SCAN_INTERVAL_OPTS
                    .iter()
                    .position(|(k, _)| k.parse::<u32>().ok() == Some(secs))
                    .unwrap_or(2);
                return Some((idx, LP_SCAN_INTERVAL_OPTS));
            }
            _ => {}
        }
        let (cur, opts): (String, Options) = match self {
            Field::DockDisplayMode => (c.dock.display_mode.clone(), DISPLAY_DOCK),
            Field::DockHideMode => (c.dock.hide_mode.clone(), HIDE_MODE),
            Field::TopbarDisplayMode => (c.topbar.display_mode.clone(), DISPLAY_BAR),
            Field::ClockFormat => (c.topbar.clock_format.clone(), CLOCK),
            Field::Theme => (c.appearance.theme.clone(), THEME),
            Field::DockMaterial => (c.appearance.dock_material.clone(), DOCK_MATERIAL),
            Field::IconRoundness => (c.appearance.icon_roundness.clone(), ROUNDNESS),
            Field::AccentColor => (c.appearance.accent_color.clone(), ACCENT),
            _ => return None,
        };
        Some((opts.iter().position(|(k, _)| *k == cur).unwrap_or(0), opts))
    }

    pub fn set_choice(&self, c: &mut Config, idx: usize) {
        let pick = |opts: Options| opts.get(idx).map(|(k, _)| k.to_string());
        let pick_f = |opts: Options| opts.get(idx).and_then(|(k, _)| k.parse::<f32>().ok());
        match self {
            Field::AutoCheckUpdate => {
                if let Some(secs) = UPDATE_INTERVAL_OPTS.get(idx).and_then(|(v, _)| v.parse::<u64>().ok()) {
                    c.general.auto_check_update = secs != 0;
                    if secs != 0 {
                        c.general.auto_update_interval_secs = secs;
                    }
                }
            }
            Field::DockDisplayMode => { pick(DISPLAY_DOCK).map(|v| c.dock.display_mode = v); }
            Field::DockHideMode => { pick(HIDE_MODE).map(|v| c.dock.hide_mode = v); }
            Field::TopbarDisplayMode => { pick(DISPLAY_BAR).map(|v| c.topbar.display_mode = v); }
            Field::ClockFormat => { pick(CLOCK).map(|v| c.topbar.clock_format = v); }
            Field::Theme => { pick(THEME).map(|v| c.appearance.theme = v); }
            Field::DockMaterial => { pick(DOCK_MATERIAL).map(|v| c.appearance.dock_material = v); }
            Field::IconRoundness => { pick(ROUNDNESS).map(|v| c.appearance.icon_roundness = v); }
            Field::AccentColor => { pick(ACCENT).map(|v| c.appearance.accent_color = v); }
            Field::TriggerEdge => if let Some(v) = pick_f(TRIGGER_EDGE_OPTS) { c.dock.trigger_edge_px = v.round() as i32; },
            Field::ShowDelay => if let Some(v) = pick_f(SHOW_DELAY_OPTS) { c.dock.show_delay_ms = v.round() as u32; },
            Field::HideDelay => if let Some(v) = pick_f(HIDE_DELAY_OPTS) { c.dock.hide_delay_ms = v.round() as u32; },
            Field::BottomOffset => if let Some(v) = pick_f(BOTTOM_OFFSET_OPTS) { c.dock.bottom_offset_dp = v.round() as i32; },
            Field::IconSize => if let Some(v) = pick_f(ICON_SIZE_OPTS) { c.dock.icon_size_dp = v.round() as i32; },
            Field::IconGap => if let Some(v) = pick_f(ICON_GAP_OPTS) { c.dock.icon_gap_dp = v.round() as i32; },
            Field::MagnifyScale => if let Some(v) = pick_f(MAGNIFY_SCALE_OPTS) { c.dock.magnify_scale = v; },
            Field::MagnifyRange => if let Some(v) = pick_f(MAGNIFY_RANGE_OPTS) { c.dock.magnify_range = v; },
            Field::TopbarHeight => if let Some(v) = pick_f(TOPBAR_HEIGHT_OPTS) { c.topbar.height_dp = v.round() as i32; },
            Field::ColorSpeed => if let Some(v) = pick_f(COLOR_SPEED_OPTS) { c.topbar.color_transition_ms = v.round() as u32; },
            Field::Opacity => if let Some(v) = pick_f(OPACITY_OPTS) { c.appearance.opacity = v; },
            Field::DockRadius => if let Some(v) = pick_f(DOCK_RADIUS_OPTS) { c.appearance.dock_corner_radius_dp = v.round() as i32; },
            Field::LpIconSize => if let Some(v) = pick_f(LP_ICON_SIZE_OPTS) { c.launchpad.icon_size_dp = v.round() as i32; },
            Field::LpRoundness => if let Some(v) = pick_f(LP_ROUNDNESS_OPTS) { c.launchpad.icon_roundness = v.round() as u8; },
            Field::LpGridCols => if let Some(v) = pick_f(LP_GRID_COLS_OPTS) { c.launchpad.grid_cols = v.round() as i32; },
            Field::LpGridRows => if let Some(v) = pick_f(LP_GRID_ROWS_OPTS) { c.launchpad.grid_rows = v.round() as i32; },
            Field::LpIconRebuildInterval => if let Some(v) = pick_f(LP_ICON_REBUILD_INTERVAL_OPTS) {
                c.launchpad.icon_rebuild_interval_secs = v as u32;
            },
            Field::LpScanInterval => if let Some(v) = pick_f(LP_SCAN_INTERVAL_OPTS) { c.launchpad.scan_interval_secs = v.round() as u32; },
            _ => {}
        };
    }

    pub fn get_text(&self, c: &Config) -> Option<String> {
        let g = &c.general;
        Some(match self {
            Field::HotkeyLaunchpad => g.toggle_launchpad_hotkey.clone(),
            Field::HotkeyDock => g.toggle_dock_hotkey.clone(),
            Field::HotkeyTopbar => g.toggle_topbar_hotkey.clone(),
            Field::HotkeyRestore => g.emergency_restore_hotkey.clone(),
            _ => return None,
        })
    }

    pub fn set_text(&self, c: &mut Config, v: String) {
        match self {
            Field::HotkeyLaunchpad => c.general.toggle_launchpad_hotkey = v,
            Field::HotkeyDock => c.general.toggle_dock_hotkey = v,
            Field::HotkeyTopbar => c.general.toggle_topbar_hotkey = v,
            Field::HotkeyRestore => c.general.emergency_restore_hotkey = v,
            _ => {}
        }
    }

    /// 本页包含的全部可配置字段（用于「恢复本页默认」）。
    pub fn set_from(&self, dst: &mut Config, src: &Config) {
        if let Some(v) = self.get_bool(src) {
            self.set_bool(dst, v);
        }
        if let Some((v, _, _, _, _)) = self.get_num(src) {
            self.set_num(dst, v);
        } else if let Some((i, _)) = self.get_choice(src) {
            self.set_choice(dst, i);
        }
        if let Some(v) = self.get_text(src) {
            self.set_text(dst, v);
        }
        let _ = DEFAULT_GESTURE_THRESHOLD;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 各类参数须与选项同源，圆角要显示半径比例而非内部编号。
    #[test]
    fn choice_tips_show_preset_units() {
        let cfg = Config::default();
        for (field, index, expected) in [
            (Field::IconGap, 1, "8 dp"),
            (Field::MagnifyScale, 1, "1.45 倍"),
            (Field::MagnifyRange, 2, "中心距的 3.5 倍"),
            (Field::Opacity, 1, "78%"),
            (Field::ColorSpeed, 0, "0 ms"),
            (Field::LpRoundness, 1, "22.5%"),
            (Field::LpScanInterval, 4, "300 秒"),
        ] {
            assert!(field.choice_tip(&cfg, index).unwrap().contains(expected), "{field:?}");
        }
        assert!(Field::ShowDelay.choice_tip(&cfg, usize::MAX).is_none());
    }

    /// 旧配置即使关闭应用扫描，仍按默认周期重建图标，各档位可独立保存。
    #[test]
    fn icon_rebuild_interval_round_trips_independently() {
        let mut cfg: Config = serde_json::from_str(r#"{"launchpad":{"scan_interval_secs":0}}"#).unwrap();
        assert_eq!(cfg.launchpad.icon_rebuild_interval_secs, 300);
        let field = Field::LpIconRebuildInterval;
        for (index, secs) in [60, 300, 600, 1800, 3600, 0].into_iter().enumerate() {
            field.set_choice(&mut cfg, index);
            cfg = serde_json::from_str::<Config>(&serde_json::to_string(&cfg).unwrap()).unwrap().normalized();
            assert_eq!(cfg.launchpad.icon_rebuild_interval_secs, secs);
            assert_eq!(field.get_choice(&cfg).unwrap().0, index);
            assert_eq!(cfg.launchpad.scan_interval_secs, 0);
        }
    }

    #[test]
    fn touchpad_defaults_on_and_resets_independently() {
        let mut cfg: Config = serde_json::from_str(r#"{"gestures":{"enabled":false,"swap_lr":true}}"#).unwrap();
        assert_eq!(Field::Touchpad.get_bool(&cfg), Some(true));
        Field::Touchpad.set_bool(&mut cfg, false);
        let mut saved: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(Field::Touchpad.get_bool(&saved), Some(false));
        Field::Touchpad.set_from(&mut saved, &Config::default());
        assert!(saved.gestures.touchpad && !saved.gestures.enabled && saved.gestures.swap_lr);
    }

    #[test]
    fn gesture_spaces_default_migrate_toggle_and_reset() {
        let mut cfg: Config = serde_json::from_str(r#"{"gestures":{"swap_lr":true}}"#).unwrap();
        let field = Field::GestureSpaces;
        assert_eq!(field.get_bool(&cfg), Some(true));
        field.set_bool(&mut cfg, false);
        let mut saved: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(field.get_bool(&saved), Some(false));
        field.set_from(&mut saved, &Config::default());
        assert!(saved.gestures.window_spaces && saved.gestures.swap_lr);
    }

    #[test]
    fn color_transition_presets_keep_the_same_timings_and_default_to_100_ms() {
        let mut config = Config::default();
        assert_eq!(Field::ColorSpeed.get_choice(&config).map(|(index, _)| index), Some(1));
        for (index, (milliseconds, name)) in [
            (0, "瞬时切换"), (100, "短过渡"), (150, "中等过渡"), (300, "长过渡"),
        ].into_iter().enumerate() {
            Field::ColorSpeed.set_choice(&mut config, index);
            assert_eq!(config.topbar.color_transition_ms, milliseconds);
            let (selected, options) = Field::ColorSpeed.get_choice(&config).unwrap();
            assert_eq!((selected, options[selected].1), (index, name));
        }
        Field::ColorSpeed.set_from(&mut config, &Config::default());
        assert_eq!(config.topbar.color_transition_ms, 100);
    }

    #[test]
    fn dock_delays_reset_to_default_only_once_on_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::config::Store::new(dir.path().to_path_buf());
        // 覆盖旧档位、已做过弹出延迟迁移的配置和手工设置的数值。
        for legacy in [
            r#"{"dock":{"show_delay_ms":120,"hide_delay_ms":500}}"#,
            r#"{"dock":{"show_delay_migrated":true,"show_delay_ms":0,"hide_delay_ms":800}}"#,
            r#"{"dock":{"show_delay_ms":65,"hide_delay_ms":333}}"#,
        ] {
            std::fs::write(store.config_path(), legacy).unwrap();
            let mut cfg = store.load_config();
            assert_eq!((cfg.dock.show_delay_ms, cfg.dock.hide_delay_ms), (40, 250));
            for field in [Field::ShowDelay, Field::HideDelay] {
                let (selected, options) = field.get_choice(&cfg).unwrap();
                assert_eq!(options[selected].1, "默认");
            }
            // 首次读取即写回标记，之后重新选档并重启应保留新值。
            let saved: Config = serde_json::from_slice(&std::fs::read(store.config_path()).unwrap()).unwrap();
            assert!(saved.dock.delay_defaults_migrated);
            Field::ShowDelay.set_choice(&mut cfg, 0);
            Field::HideDelay.set_choice(&mut cfg, 3);
            assert!(store.save_config(&cfg));
            let loaded = store.load_config();
            assert_eq!((loaded.dock.show_delay_ms, loaded.dock.hide_delay_ms), (0, 800));
        }
    }

    /// 旧配置保留开关，新配置逐档保存并重新读取。
    #[test]
    fn auto_update_presets_round_trip() {
        let mut cfg = Config::default();
        let field = Field::AutoCheckUpdate;
        for enabled in [true, false] {
            cfg.general = serde_json::from_value(serde_json::json!({"auto_check_update": enabled})).unwrap();
            assert_eq!(cfg.general.update_interval_secs(), 600);
            assert_eq!(field.get_choice(&cfg).unwrap().0, if enabled { 1 } else { 7 });
        }
        for (i, &(value, _)) in UPDATE_INTERVAL_OPTS.iter().enumerate() {
            field.set_choice(&mut cfg, i);
            cfg.general = serde_json::from_value(serde_json::to_value(&cfg.general).unwrap()).unwrap();
            assert_eq!(cfg.general.auto_check_update, value != "0");
            assert_eq!(field.get_choice(&cfg).unwrap().0, i);
        }
    }

    #[test]
    fn choice_presets_map_numeric_fields() {
        let mut cfg = Config::default();
        for (idx, dp_val) in [36, 42, 48, 54, 60].into_iter().enumerate() {
            Field::IconSize.set_choice(&mut cfg, idx);
            assert_eq!(cfg.dock.icon_size_dp, dp_val);
            assert_eq!(Field::IconSize.get_choice(&cfg).map(|(i, _)| i), Some(idx));
        }
        Field::Opacity.set_choice(&mut cfg, 0);
        assert!((cfg.appearance.opacity - 0.55).abs() < 0.01);
        assert_eq!(Field::Opacity.get_choice(&cfg).map(|(i, _)| i), Some(0));

        assert_eq!(Field::DockMaterial.get_choice(&cfg).map(|(i, _)| i), Some(2));
        Field::DockMaterial.set_choice(&mut cfg, 0);
        assert_eq!(cfg.appearance.dock_material, "liquid_glass");
        Field::DockMaterial.set_choice(&mut cfg, 1);
        assert_eq!(cfg.appearance.dock_material, "classic");
        assert_eq!(Field::DockMaterial.get_choice(&cfg).map(|(i, _)| i), Some(1));
        Field::DockMaterial.set_from(&mut cfg, &Config::default());
        assert_eq!(cfg.appearance.dock_material, "transparent");
        assert_eq!(Field::DockMaterial.get_choice(&cfg).map(|(i, _)| i), Some(2));

        // 启动台预设与网格默认映射
        assert_eq!(Field::LpIconSize.get_choice(&Config::default()).map(|(i, _)| i), Some(2));
        Field::LpIconSize.set_choice(&mut cfg, 4);
        assert_eq!(cfg.launchpad.icon_size_dp, 72);
        Field::LpGridCols.set_choice(&mut cfg, 2);
        assert_eq!(cfg.launchpad.grid_cols, 6);
        assert_eq!(Field::LpGridCols.get_choice(&cfg).map(|(i, _)| i), Some(2));
        Field::LpScanInterval.set_choice(&mut cfg, 5);
        assert_eq!(cfg.launchpad.scan_interval_secs, 0);
        assert_eq!(Field::LpScanInterval.get_choice(&cfg).map(|(i, _)| i), Some(5));
    }
}
