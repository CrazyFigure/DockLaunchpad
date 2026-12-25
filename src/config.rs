//! 统一版本化配置模型、校验限域、原子落盘与备份恢复。
//!
//! 所有用户数据保存在 `%LOCALAPPDATA%\DockLaunchpad\`，写入统一采用
//! 同目录临时文件 + FlushFileBuffers + ReplaceFileW 原子替换 + `.bak` 可读备份。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, REPLACE_FILE_FLAGS,
};

use crate::launchpad::catalog::AppEntry;
use crate::log;
use crate::win32::{data_dir, wide};

pub const SCHEMA_VERSION: u32 = 1;
/// 默认弹出延迟（ms）：对应设置页「默认」档位。
pub const DEFAULT_SHOW_DELAY_MS: u32 = 40;

/// 默认隐藏延迟（ms）：对应设置页「默认」档位。
pub const DEFAULT_HIDE_DELAY_MS: u32 = 250;

/// 默认底部间距（dp）：对应设置页「紧凑」档位。
pub const DEFAULT_BOTTOM_OFFSET_DP: i32 = 6;

/// 默认启动后首次自动检测更新延迟（10 秒，避免与启动扫描争抢资源）。
pub const AUTO_UPDATE_STARTUP_DELAY_MS: u32 = 10_000;
/// 后台自动检测更新默认周期（10 分钟）。
pub const AUTO_UPDATE_INTERVAL_SECS: u64 = 10 * 60;
/// 网络或窗口异常时提前复查，也为启动应用时暂缓的提醒提供下一次机会。
pub const AUTO_UPDATE_RETRY_SECS: u64 = 5 * 60;

fn default_true() -> bool {
    true
}

fn default_icon_size() -> i32 {
    56
}

fn default_roundness() -> u8 {
    1
}

/// 旧配置缺少独立周期时，每五分钟重建一次图标。
fn default_icon_rebuild_interval_secs() -> u32 {
    300
}

fn default_scan_interval_secs() -> u32 {
    30
}

/// 启动台图标尺寸预设档位（5 档，默认 56 = 标准）。
pub const ICON_SIZE_PRESETS: &[(i32, &str)] = &[
    (44, "极小"),
    (50, "偏小"),
    (56, "标准"),
    (64, "偏大"),
    (72, "超大"),
];

/// 将任意尺寸吸附到最接近的预设档位。
pub fn snap_icon_size_dp(dp: i32) -> i32 {
    ICON_SIZE_PRESETS
        .iter()
        .min_by_key(|&&(v, _)| (v - dp).abs())
        .map(|&(v, _)| v)
        .unwrap_or(56)
}

/// 后台定时自动扫描间隔预设档位（0 表示关闭定时扫描，默认 30 秒）。
pub const SCAN_INTERVAL_PRESETS: &[(u32, &str)] = &[
    (10, "10 秒"),
    (20, "20 秒"),
    (30, "30 秒"),
    (60, "1 分钟"),
    (300, "5 分钟"),
    (0, "关闭"),
];

/// 将任意秒数吸附到最接近的定时扫描间隔预设档位（0 保留为关闭）。
pub fn snap_scan_interval_secs(secs: u32) -> u32 {
    if secs == 0 {
        return 0;
    }
    SCAN_INTERVAL_PRESETS
        .iter()
        .filter(|&&(v, _)| v > 0)
        .min_by_key(|&&(v, _)| (v as i64 - secs as i64).abs())
        .map(|&(v, _)| v)
        .unwrap_or(30)
}

/// 图标圆角圆润度 3 档设置（0=微圆角, 1=标准, 2=圆润）。
pub const ICON_ROUNDNESS_PRESETS: &[(u8, &str, f32)] = &[
    (0, "微圆角", 0.12),
    (1, "标准", 0.225),
    (2, "圆润", 0.34),
];

/// 返回圆角档位对应的圆角半径比例。
pub fn roundness_ratio(mode: u8) -> f32 {
    ICON_ROUNDNESS_PRESETS
        .get(mode as usize)
        .map(|x| x.2)
        .unwrap_or(0.225)
}

/// 默认手势识别最低匹配度百分比（70%）。
pub const DEFAULT_GESTURE_THRESHOLD: u8 = 70;
/// 手势识别匹配度下限（50%）。
pub const MIN_GESTURE_THRESHOLD: u8 = 50;
/// 手势识别匹配度上限（95%）。
pub const MAX_GESTURE_THRESHOLD: u8 = 95;
/// 设置面板步进调节步长（5%）。
pub const GESTURE_THRESHOLD_STEP: u8 = 5;

fn default_gesture_threshold() -> u8 {
    DEFAULT_GESTURE_THRESHOLD
}

/// 将手势匹配度百分比限制在有效范围（50..=95），0 视为旧配置缺省并回落到默认值 70。
pub fn clamp_gesture_threshold(pct: u8) -> u8 {
    if pct == 0 {
        DEFAULT_GESTURE_THRESHOLD
    } else {
        pct.clamp(MIN_GESTURE_THRESHOLD, MAX_GESTURE_THRESHOLD)
    }
}

// ---------- 通用 ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub hide_taskbar_on_start: bool,
    /// 所有屏都由 DockLaunchpad 接管时同步设置系统 ABS_AUTOHIDE，释放底部工作区。
    pub taskbar_autohide: bool,
    #[serde(default = "default_true")]
    pub auto_check_update: bool,
    /// 与开关分开存储，旧配置沿用原开关并自动采用 10 分钟周期。
    pub auto_update_interval_secs: u64,
    /// 是否以管理员权限运行以兼容管理员窗口手势（默认开启）。
    #[serde(default = "default_true")]
    pub elevate_for_admin_windows: bool,
    /// 旧配置缺少标记时仅开启一次，之后保留用户手动关闭的选择。
    #[serde(default)]
    pub admin_default_migrated: bool,
    pub toggle_launchpad_hotkey: String,
    pub toggle_dock_hotkey: String,
    pub toggle_topbar_hotkey: String,
    pub emergency_restore_hotkey: String,
    /// 共享远程控制客户端名单：最大化或全屏时放行 Dock/顶栏避让与右键手势。
    pub remote_apps: Vec<String>,
    #[serde(default)]
    pub remote_presets_migrated: bool,
    pub startup_initialized: bool,
}

impl General {
    /// 手动编辑配置时，未知档位也按默认值显示和调度。
    pub fn update_interval_secs(&self) -> u64 {
        match self.auto_update_interval_secs {
            secs @ (300 | 600 | 1800 | 3600 | 21600 | 43200 | 86400) => secs,
            _ => AUTO_UPDATE_INTERVAL_SECS,
        }
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            hide_taskbar_on_start: true,
            taskbar_autohide: true,
            auto_check_update: true,
            auto_update_interval_secs: AUTO_UPDATE_INTERVAL_SECS,
            elevate_for_admin_windows: true,
            admin_default_migrated: true,
            toggle_launchpad_hotkey: "Ctrl+Alt+Shift+A".into(),
            toggle_dock_hotkey: "Ctrl+Alt+Shift+D".into(),
            toggle_topbar_hotkey: "Ctrl+Alt+Shift+T".into(),
            emergency_restore_hotkey: "Ctrl+Alt+Shift+F12".into(),
            remote_apps: crate::remote_apps::default_apps(),
            remote_presets_migrated: true,
            startup_initialized: false,
        }
    }
}

impl General {
    pub fn normalized(mut self) -> Self {
        if self.toggle_launchpad_hotkey.is_empty()
            || crate::hotkey::parse(&self.toggle_launchpad_hotkey).is_none()
        {
            self.toggle_launchpad_hotkey = "Ctrl+Alt+Shift+A".into();
        }
        if self.toggle_dock_hotkey.is_empty()
            || crate::hotkey::parse(&self.toggle_dock_hotkey).is_none()
        {
            self.toggle_dock_hotkey = "Ctrl+Alt+Shift+D".into();
        }
        if self.toggle_topbar_hotkey.is_empty()
            || crate::hotkey::parse(&self.toggle_topbar_hotkey).is_none()
        {
            self.toggle_topbar_hotkey = "Ctrl+Alt+Shift+T".into();
        }
        if self.emergency_restore_hotkey.is_empty()
            || crate::hotkey::parse(&self.emergency_restore_hotkey).is_none()
        {
            self.emergency_restore_hotkey = "Ctrl+Alt+Shift+F12".into();
        }
        if !self.admin_default_migrated {
            self.elevate_for_admin_windows = true;
            self.admin_default_migrated = true;
        }
        if !self.remote_presets_migrated {
            crate::remote_apps::enable_presets(&mut self.remote_apps);
            self.remote_presets_migrated = true;
        }
        self
    }
}

// ---------- Dock ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DockCfg {
    pub enabled: bool,
    /// primary | cursor | all
    pub display_mode: String,
    /// smart_maximized | always | auto
    pub hide_mode: String,
    pub trigger_edge_px: i32,
    pub show_delay_ms: u32,
    pub hide_delay_ms: u32,
    /// 独立于旧版弹出档位迁移，缺少此标记的配置需要重置两项延迟。
    #[serde(default)]
    pub delay_defaults_migrated: bool,
    pub bottom_offset_dp: i32,
    pub icon_size_dp: i32,
    pub icon_gap_dp: i32,
    pub magnify_enabled: bool,
    pub magnify_scale: f32,
    /// 波浪影响范围（两侧各影响的图标数）。
    pub magnify_range: f32,
    pub show_running_apps: bool,
    pub show_running_dot: bool,
    #[serde(default = "default_true")]
    pub show_launchpad: bool,
    pub show_trash: bool,
    pub show_folders: bool,
    #[serde(default = "default_true")]
    pub show_window_preview: bool,
}

impl Default for DockCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            display_mode: "all".into(),
            hide_mode: "smart_maximized".into(),
            trigger_edge_px: 3,
            show_delay_ms: DEFAULT_SHOW_DELAY_MS,
            hide_delay_ms: DEFAULT_HIDE_DELAY_MS,
            delay_defaults_migrated: true,
            bottom_offset_dp: DEFAULT_BOTTOM_OFFSET_DP,
            icon_size_dp: 48,
            icon_gap_dp: 8,
            magnify_enabled: true,
            magnify_scale: 1.45,
            magnify_range: 2.5,
            show_running_apps: true,
            show_running_dot: true,
            show_launchpad: true,
            show_trash: true,
            show_folders: true,
            show_window_preview: true,
        }
    }
}

impl DockCfg {
    pub fn normalized(mut self) -> Self {
        if !matches!(self.display_mode.as_str(), "primary" | "cursor" | "all") {
            self.display_mode = "all".into();
        }
        if !matches!(self.hide_mode.as_str(), "smart_maximized" | "always" | "auto") {
            self.hide_mode = "smart_maximized".into();
        }
        self.trigger_edge_px = self.trigger_edge_px.clamp(1, 12);
        // 升级时统一恢复默认档，之后保留用户重新选择的延迟。
        if !self.delay_defaults_migrated {
            self.show_delay_ms = DEFAULT_SHOW_DELAY_MS;
            self.hide_delay_ms = DEFAULT_HIDE_DELAY_MS;
            self.delay_defaults_migrated = true;
        }
        self.show_delay_ms = self.show_delay_ms.min(2000);
        self.hide_delay_ms = self.hide_delay_ms.min(2000);
        self.bottom_offset_dp = self.bottom_offset_dp.clamp(0, 40);
        self.icon_size_dp = self.icon_size_dp.clamp(28, 96);
        self.icon_gap_dp = self.icon_gap_dp.clamp(2, 24);
        if !self.magnify_scale.is_finite() {
            self.magnify_scale = 1.45;
        }
        self.magnify_scale = self.magnify_scale.clamp(1.1, 2.5);
        if !self.magnify_range.is_finite() {
            self.magnify_range = 2.5;
        }
        self.magnify_range = self.magnify_range.clamp(1.0, 5.0);
        self
    }
}

// ---------- 顶部栏 ----------

/// 亮度面板记住最后使用的调节方式；切换方式本身不会写入显示器。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrightnessMode {
    Linked,
    #[default]
    #[serde(other)]
    Separate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TopbarCfg {
    pub enabled: bool,
    /// primary | all
    pub display_mode: String,
    pub height_dp: i32,
    pub adaptive_maximized_color: bool,
    pub adaptive_color_exclude: Vec<String>,
    pub color_transition_ms: u32,
    pub show_active_app: bool,
    /// 可选 token：M d E HH mm ss 12h
    pub clock_format: String,
    pub status_items: Vec<String>,
    /// 一次性迁移标记：为旧版配置自动补齐顶部栏亮度按钮，后续遵循用户手动开关。
    #[serde(default)]
    pub brightness_status_migrated: bool,
    pub brightness_mode: BrightnessMode,
    pub pinned_tray_keys: Vec<String>,
    /// 上次启动时系统常显托盘项的顺序，独立于用户在顶部栏的编辑。
    pub system_tray_snapshot: Option<Vec<String>>,
    pub fullscreen_yield: bool,
    /// 托盘提醒（闪烁）总开关。
    #[serde(default = "default_true")]
    pub tray_attention: bool,
    /// 托盘提醒的闪烁时限（秒），超时后红点常亮。
    #[serde(default = "default_attention_safety_secs")]
    pub tray_attention_safety_secs: u64,
}

fn default_attention_safety_secs() -> u64 {
    90
}

impl Default for TopbarCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            display_mode: "all".into(),
            height_dp: 30,
            adaptive_maximized_color: true,
            adaptive_color_exclude: Vec::new(),
            color_transition_ms: 100,
            show_active_app: true,
            clock_format: "M月d日 E HH:mm".into(),
            status_items: vec![
                "ime".into(),
                "network".into(),
                "volume".into(),
                "brightness".into(),
                "battery".into(),
            ],
            brightness_status_migrated: false,
            brightness_mode: BrightnessMode::default(),
            pinned_tray_keys: Vec::new(),
            system_tray_snapshot: None,
            fullscreen_yield: true,
            tray_attention: true,
            tray_attention_safety_secs: default_attention_safety_secs(),
        }
    }
}

impl TopbarCfg {
    pub fn normalized(mut self) -> Self {
        if !matches!(self.display_mode.as_str(), "primary" | "all") {
            self.display_mode = "all".into();
        }
        self.adaptive_color_exclude
            .sort_by(|a, b| crate::pinyin::cmp_mixed_names(a, b));
        self.height_dp = self.height_dp.clamp(24, 38);
        self.color_transition_ms = self.color_transition_ms.clamp(0, 1000);
        if self.clock_format.is_empty() {
            self.clock_format = "M月d日 E HH:mm".into();
        }
        self.status_items.retain(|s| {
            matches!(
                s.as_str(),
                "ime" | "network" | "volume" | "brightness" | "battery"
            )
        });
        self.tray_attention_safety_secs = self.tray_attention_safety_secs.clamp(10, 600);
        if !self.brightness_status_migrated {
            self.brightness_status_migrated = true;
            if !self.has_status("brightness") {
                let insert_at = self
                    .status_items
                    .iter()
                    .position(|s| s == "battery")
                    .unwrap_or(self.status_items.len());
                self.status_items.insert(insert_at, "brightness".into());
            }
        }
        self
    }

    pub fn has_status(&self, name: &str) -> bool {
        self.status_items.iter().any(|s| s == name)
    }
}

// ---------- 启动台 ----------

/// 用户在启动台中创建的自定义文件夹。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchpadFolder {
    /// 文件夹稳定唯一标识
    pub id: String,
    /// 文件夹显示名称
    pub name: String,
    /// 归属到该文件夹内的应用 ID（对应 `AppEntry::id`）
    #[serde(default)]
    pub app_ids: Vec<String>,
}

static NEXT_FOLDER_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchpadCfg {
    /// 启动台使用桌面壁纸毛玻璃背景
    #[serde(default = "default_true")]
    pub use_wallpaper_blur: bool,
    /// 启动台图标基准尺寸（逻辑 dp，取 ICON_SIZE_PRESETS 档位，默认 56）
    #[serde(default = "default_icon_size")]
    pub icon_size_dp: i32,
    /// 启动台图标圆角圆润度（0=微圆角, 1=标准, 2=圆润）
    #[serde(default = "default_roundness")]
    pub icon_roundness: u8,
    /// 启动台每页列数（0 表示按屏幕分辨率自动计算；非 0 范围 4..=10）
    #[serde(default)]
    pub grid_cols: i32,
    /// 启动台每页行数（0 表示按屏幕分辨率自动计算；非 0 范围 3..=8）
    #[serde(default)]
    pub grid_rows: i32,
    /// 文件夹级展示开关覆盖（folder_id -> 是否显示）
    #[serde(default)]
    pub folder_overrides: HashMap<String, bool>,
    /// 单应用展示开关优先于文件夹设置，开始菜单用快捷方式路径键，其他来源用条目 ID。
    #[serde(default)]
    pub app_overrides: HashMap<String, bool>,
    /// 用户手动添加的条目
    #[serde(default)]
    pub manual: Vec<AppEntry>,
    /// 用户在启动台中创建的文件夹列表
    #[serde(default)]
    pub folders: Vec<LaunchpadFolder>,
    /// 后台定时扫描刷新间隔（秒，0 表示关闭定时扫描，默认 30）
    #[serde(default = "default_scan_interval_secs")]
    pub scan_interval_secs: u32,
    /// 自动重建图标缓存的周期（秒），0 仅关闭图标重建。
    #[serde(default = "default_icon_rebuild_interval_secs")]
    pub icon_rebuild_interval_secs: u32,
    /// 是否启用安装/卸载事件驱动监听（默认开启）
    #[serde(default = "default_true")]
    pub event_watch_enabled: bool,
    /// 展开启动台面板时是否在后台静默刷新一次（默认关闭）
    #[serde(default)]
    pub scan_on_show: bool,
    /// 检测到快捷方式或程序变更时自动更新图标缓存（默认开启）
    #[serde(default = "default_true")]
    pub refresh_changed_icons: bool,
}

impl Default for LaunchpadCfg {
    fn default() -> Self {
        Self {
            use_wallpaper_blur: true,
            icon_size_dp: default_icon_size(),
            icon_roundness: default_roundness(),
            grid_cols: 0,
            grid_rows: 0,
            folder_overrides: HashMap::new(),
            app_overrides: HashMap::new(),
            manual: Vec::new(),
            folders: Vec::new(),
            scan_interval_secs: default_scan_interval_secs(),
            icon_rebuild_interval_secs: default_icon_rebuild_interval_secs(),
            event_watch_enabled: true,
            scan_on_show: false,
            refresh_changed_icons: true,
        }
    }
}

impl LaunchpadCfg {
    pub fn normalized(mut self) -> Self {
        self.icon_size_dp = snap_icon_size_dp(self.icon_size_dp);
        self.icon_roundness = self.icon_roundness.min(2);
        self.grid_cols = if self.grid_cols <= 0 {
            0
        } else {
            self.grid_cols.clamp(4, 10)
        };
        self.grid_rows = if self.grid_rows <= 0 {
            0
        } else {
            self.grid_rows.clamp(3, 8)
        };
        self.scan_interval_secs = snap_scan_interval_secs(self.scan_interval_secs);
        // 非法周期恢复默认档，避免过于频繁地清空磁盘缓存。
        if !matches!(self.icon_rebuild_interval_secs, 0 | 60 | 300 | 600 | 1800 | 3600) {
            self.icon_rebuild_interval_secs = default_icon_rebuild_interval_secs();
        }
        self.sanitize_folders();
        self
    }

    /// 创建一个新的启动台文件夹并返回其唯一标识；名称为空白时返回 `None`。
    pub fn create_folder(&mut self, name: &str) -> Option<String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = NEXT_FOLDER_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("fld:{ts:x}_{seq}");
        self.folders.push(LaunchpadFolder {
            id: id.clone(),
            name: trimmed.to_string(),
            app_ids: Vec::new(),
        });
        Some(id)
    }

    /// 重命名指定文件夹；名称空白或未找到文件夹或名称未变更时返回 `false`。
    pub fn rename_folder(&mut self, folder_id: &str, name: &str) -> bool {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(folder) = self.folders.iter_mut().find(|f| f.id == folder_id) else {
            return false;
        };
        if folder.name == trimmed {
            return false;
        }
        folder.name = trimmed.to_string();
        true
    }

    /// 删除指定文件夹，其内部应用 ID 随之恢复到启动台主网格展示。
    pub fn delete_folder(&mut self, folder_id: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|f| f.id != folder_id);
        self.folders.len() != before
    }

    /// 将指定应用移动至目标文件夹（先从其他文件夹移除，保证单应用最多归属一个文件夹）。
    pub fn move_app_to_folder(&mut self, app_id: &str, folder_id: &str) -> bool {
        if !self.folders.iter().any(|f| f.id == folder_id) {
            return false;
        }
        let mut changed = false;
        for f in &mut self.folders {
            if f.id == folder_id {
                if !f.app_ids.iter().any(|id| id == app_id) {
                    f.app_ids.push(app_id.to_string());
                    changed = true;
                }
            } else {
                let prev = f.app_ids.len();
                f.app_ids.retain(|id| id != app_id);
                if f.app_ids.len() != prev {
                    changed = true;
                }
            }
        }
        changed
    }

    /// 将指定应用从所有文件夹中移除（恢复到启动台主网格）。
    pub fn remove_app_from_folders(&mut self, app_id: &str) -> bool {
        let mut changed = false;
        for f in &mut self.folders {
            let prev = f.app_ids.len();
            f.app_ids.retain(|id| id != app_id);
            if f.app_ids.len() != prev {
                changed = true;
            }
        }
        changed
    }

    /// 清理文件夹列表中的空名称、重复文件夹 ID 及跨文件夹重复应用 ID。
    pub fn sanitize_folders(&mut self) {
        let mut seen_folders = HashSet::new();
        let mut seen_apps = HashSet::new();
        self.folders.retain_mut(|f| {
            let name = f.name.trim().to_string();
            if f.id.is_empty() || name.is_empty() || !seen_folders.insert(f.id.clone()) {
                return false;
            }
            f.name = name;
            f.app_ids
                .retain(|aid| !aid.is_empty() && seen_apps.insert(aid.clone()));
            true
        });
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogCache {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub scanned_at: u64,
    #[serde(default)]
    pub entries: Vec<AppEntry>,
}

// ---------- 鼠标手势 ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GesturesCfg {
    /// 触控板独立开关，旧配置默认开启，不依赖右键手势。
    pub touchpad: bool,
    /// 是否启用全局右键手势（默认开启）。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 左右手势切换应用和桌面的方向是否反转（默认关闭）。
    #[serde(default)]
    pub swap_lr: bool,
    /// 横滑默认按最大化和全屏窗口切换，普通窗口共用一个桌面。旧配置也采用新默认值。
    #[serde(default = "default_true")]
    pub window_spaces: bool,
    /// 手势识别最低匹配度百分比（50..=95，默认 70）。
    #[serde(default = "default_gesture_threshold")]
    pub threshold: u8,
}

impl Default for GesturesCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            touchpad: true,
            swap_lr: false,
            window_spaces: true,
            threshold: DEFAULT_GESTURE_THRESHOLD,
        }
    }
}

impl GesturesCfg {
    pub fn normalized(mut self) -> Self {
        self.threshold = clamp_gesture_threshold(self.threshold);
        self
    }
}

// ---------- 外观 ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// system | light | dark
    pub theme: String,
    /// liquid_glass | classic | transparent
    pub dock_material: String,
    /// 旧配置缺少此标记，首次升级统一切到透明玻璃，之后保留手动选择。
    #[serde(default)]
    pub transparent_glass_migrated: bool,
    pub opacity: f32,
    pub dock_corner_radius_dp: i32,
    /// macos | none
    pub icon_roundness: String,
    /// system | #RRGGBB
    pub accent_color: String,
    pub reduce_motion: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            dock_material: "transparent".into(),
            transparent_glass_migrated: true,
            opacity: 0.78,
            dock_corner_radius_dp: 15,
            icon_roundness: "macos".into(),
            accent_color: "system".into(),
            reduce_motion: false,
        }
    }
}

impl Appearance {
    pub fn normalized(mut self) -> Self {
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
        if !self.transparent_glass_migrated
            || !matches!(self.dock_material.as_str(), "liquid_glass" | "classic" | "transparent")
        {
            self.dock_material = "transparent".into();
            self.transparent_glass_migrated = true;
        }
        if !self.opacity.is_finite() {
            self.opacity = 0.78;
        }
        self.opacity = self.opacity.clamp(0.2, 1.0);
        self.dock_corner_radius_dp = self.dock_corner_radius_dp.clamp(4, 40);
        if !matches!(self.icon_roundness.as_str(), "macos" | "none") {
            self.icon_roundness = "macos".into();
        }
        if self.accent_color != "system" && parse_hex_color(&self.accent_color).is_none() {
            self.accent_color = "system".into();
        }
        self
    }

    /// 当前是否使用深色界面主题（设置窗口/状态浮层/菜单/更新弹窗）。
    pub fn is_dark(&self) -> bool {
        match self.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => crate::win32::system_uses_dark_theme(),
        }
    }

    /// 桌面常驻元素是否使用深色基调。
    #[allow(dead_code)]
    pub fn desktop_is_dark(&self) -> bool {
        match self.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => crate::topbar::color_sync::desktop_wallpaper_palette(false).is_dark(),
        }
    }

    /// Dock 默认回退基调（无背后应用窗时）。
    pub fn dock_fallback_dark(&self) -> bool {
        Self::resolve_dock_fallback_dark(&self.theme, crate::win32::system_theme_dark(), || {
            crate::topbar::color_sync::desktop_wallpaper_palette(false).is_dark()
        })
    }

    fn resolve_dock_fallback_dark(
        theme: &str,
        os_theme_dark: Option<bool>,
        wallpaper_dark: impl FnOnce() -> bool,
    ) -> bool {
        match theme {
            "light" => false,
            "dark" => true,
            _ => os_theme_dark.unwrap_or_else(wallpaper_dark),
        }
    }

    /// Dock 胶囊底色。
    pub fn dock_tint(&self) -> (f32, f32, f32, f32) {
        let a = self.opacity;
        if self.dock_fallback_dark() {
            (0.09, 0.10, 0.12, a)
        } else {
            (0.86, 0.88, 0.91, a)
        }
    }

    /// 顶部栏在桌面/非最大化态下的统一纯净底色。
    pub fn topbar_base_rgb(&self) -> crate::topbar::color_sync::Rgb {
        match self.theme.as_str() {
            "dark" => {
                let pal = crate::topbar::color_sync::desktop_wallpaper_palette(false);
                if pal.is_dark() {
                    pal.topbar_rgb
                } else {
                    crate::topbar::color_sync::Rgb::new(0x28, 0x2B, 0x34)
                }
            }
            "light" => crate::topbar::color_sync::Rgb::new(0xE0, 0xE3, 0xEA),
            _ => crate::topbar::color_sync::desktop_wallpaper_palette(false).topbar_rgb,
        }
    }
}

pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

// ---------- 主配置 ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub general: General,
    pub dock: DockCfg,
    pub topbar: TopbarCfg,
    pub launchpad: LaunchpadCfg,
    pub gestures: GesturesCfg,
    pub appearance: Appearance,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            general: General::default(),
            dock: DockCfg::default(),
            topbar: TopbarCfg::default(),
            launchpad: LaunchpadCfg::default(),
            gestures: GesturesCfg::default(),
            appearance: Appearance::default(),
        }
    }
}

impl Config {
    pub fn normalized(mut self) -> Self {
        self.schema_version = SCHEMA_VERSION;
        self.general = self.general.normalized();
        self.dock = self.dock.normalized();
        self.topbar = self.topbar.normalized();
        self.launchpad = self.launchpad.normalized();
        self.gestures = self.gestures.normalized();
        self.appearance = self.appearance.normalized();
        self
    }
}

// ---------- Dock 固定项 ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DockItem {
    pub id: String,
    /// app | uwp | folder | file | winlaunchpad
    pub kind: String,
    pub target: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub aumid: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub custom_icon: String,
    #[serde(default)]
    pub order: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DockItems {
    #[serde(default)]
    pub items: Vec<DockItem>,
    /// None 表示尚未继承，空数组表示系统确实没有固定项。
    #[serde(default)]
    pub taskbar_snapshot: Option<Vec<String>>,
}

impl DockItems {
    pub fn sorted(&self) -> Vec<&DockItem> {
        let mut v: Vec<&DockItem> = self.items.iter().collect();
        v.sort_by_key(|i| i.order);
        v
    }
}

// ---------- 原子写入 ----------

/// 原子写入：临时文件 → FlushFileBuffers → 备份 .bak → ReplaceFileW / MoveFileExW。
pub fn write_atomic(path: &Path, bytes: &[u8], keep_bak: bool) -> bool {
    let tmp = path.with_extension("tmp");
    if let Err(e) = std::fs::write(&tmp, bytes) {
        log::log(&format!("写入失败 {}: {e}", tmp.display()));
        return false;
    }
    if let Ok(f) = std::fs::File::open(&tmp) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            let _ = FlushFileBuffers(HANDLE(f.as_raw_handle()));
        }
    }
    if keep_bak && path.exists() {
        let bak = bak_of(path);
        let _ = std::fs::copy(path, &bak);
    }
    unsafe {
        let wpath = wide(path);
        let wtmp = wide(&tmp);
        if path.exists() {
            let ok = ReplaceFileW(
                PCWSTR(wpath.as_ptr()),
                PCWSTR(wtmp.as_ptr()),
                PCWSTR::null(),
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
            .is_ok();
            if ok {
                return true;
            }
        }
        if MoveFileExW(
            PCWSTR(wtmp.as_ptr()),
            PCWSTR(wpath.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .is_ok()
        {
            return true;
        }
    }
    let _ = std::fs::remove_file(&tmp);
    log::log(&format!("替换失败 {}", path.display()));
    false
}

fn bak_of(p: &Path) -> PathBuf {
    let mut name = p.file_name().unwrap().to_os_string();
    name.push(".bak");
    p.with_file_name(name)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, what: &str) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<T>(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            log::log(&format!("{what} 解析失败 {}: {e}", path.display()));
            None
        }
    }
}

/// 写入 JSON（原子 + 可选备份）。
pub fn write_json<T: serde::Serialize>(path: &Path, value: &T, keep_bak: bool) -> bool {
    match serde_json::to_string_pretty(value) {
        Ok(t) => write_atomic(path, t.as_bytes(), keep_bak),
        Err(e) => {
            log::log(&format!("序列化失败 {}: {e}", path.display()));
            false
        }
    }
}

// ---------- 存储目录 ----------

#[derive(Clone)]
pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Self { dir }
    }

    pub fn open() -> Self {
        Self::new(data_dir())
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    pub fn dock_items_path(&self) -> PathBuf {
        self.dir.join("dock_items.json")
    }

    pub fn recovery_path(&self) -> PathBuf {
        self.dir.join("taskbar_recovery.json")
    }

    pub fn tray_promotion_recovery_path(&self) -> PathBuf {
        self.dir.join("tray_promoted_recovery.json")
    }

    pub fn icons_dir(&self) -> PathBuf {
        self.dir.join("icons")
    }

    pub fn launchpad_catalog_path(&self) -> PathBuf {
        self.dir.join("launchpad_catalog.json")
    }

    pub fn launchpad_icons_dir(&self) -> PathBuf {
        self.dir.join("launchpad_icons")
    }

    pub fn wallpaper_cache_path(&self) -> PathBuf {
        self.dir.join("wallpaper_blur.bin")
    }

    /// 读取配置；主文件损坏时回退 .bak，再回退默认值，并限域归一化。
    pub fn load_config(&self) -> Config {
        let p = self.config_path();
        // 仅在主配置读取成功时写回迁移结果，避免损坏的主文件覆盖有效备份。
        if let Some(config) = read_json::<Config>(&p, "配置") {
            let needs_migration = !config.general.admin_default_migrated
                || !config.dock.delay_defaults_migrated
                || !config.appearance.transparent_glass_migrated;
            let config = config.normalized();
            if needs_migration {
                let _ = self.save_config(&config);
            }
            return config;
        }
        read_json::<Config>(&bak_of(&p), "配置备份")
            .unwrap_or_default()
            .normalized()
    }

    pub fn save_config(&self, c: &Config) -> bool {
        write_json(&self.config_path(), c, true)
    }

    /// 首屏可直接使用已保存的标签，后台名称索引完成后再执行迁移。
    pub fn read_dock_items(&self) -> DockItems {
        let p = self.dock_items_path();
        read_json::<DockItems>(&p, "Dock 固定项")
            .or_else(|| read_json::<DockItems>(&bak_of(&p), "Dock 固定项备份"))
            .unwrap_or_default()
    }

    pub fn load_dock_items(&self) -> DockItems {
        let mut items = self.read_dock_items();
        self.migrate_dock_labels(&mut items);
        items
    }

    /// 使用完整的应用名称索引修正旧标签，仅在有变更时保存。
    pub fn migrate_dock_labels(&self, items: &mut DockItems) {
        let mut migrated = false;
        for it in &mut items.items {
            if crate::dock::items::migrate_dock_item_label(it) {
                migrated = true;
            }
        }
        if migrated && self.dock_items_path().exists() {
            let _ = self.save_dock_items(items);
        }
    }

    pub fn save_dock_items(&self, items: &DockItems) -> bool {
        write_json(&self.dock_items_path(), items, true)
    }

    pub fn load_launchpad_catalog(&self) -> Option<CatalogCache> {
        read_json::<CatalogCache>(&self.launchpad_catalog_path(), "启动台应用目录缓存")
    }

    pub fn save_launchpad_catalog(&self, c: &CatalogCache) -> bool {
        write_json(&self.launchpad_catalog_path(), c, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_fill_missing_fields_and_clamp() {
        let c = serde_json::from_str::<Config>(
            r#"{"dock":{"icon_size_dp":500,"display_mode":"weird"},"topbar":{"height_dp":99},"launchpad":{"icon_size_dp":57,"scan_interval_secs":27,"grid_cols":99},"gestures":{"threshold":10}}"#,
        )
        .unwrap()
        .normalized();
        assert_eq!(c.dock.icon_size_dp, 96);
        assert_eq!(c.dock.display_mode, "all");
        assert!(c.dock.show_launchpad);
        assert_eq!(c.topbar.display_mode, "all");
        assert_eq!(c.topbar.brightness_mode, BrightnessMode::Separate);
        assert_eq!(c.topbar.height_dp, 38);
        assert_eq!(c.topbar.color_transition_ms, 100);
        assert!(c.general.hide_taskbar_on_start);
        assert_eq!(c.general.toggle_launchpad_hotkey, "Ctrl+Alt+Shift+A");
        assert_eq!(c.general.toggle_dock_hotkey, "Ctrl+Alt+Shift+D");
        assert_eq!(c.general.toggle_topbar_hotkey, "Ctrl+Alt+Shift+T");
        assert_eq!(c.general.emergency_restore_hotkey, "Ctrl+Alt+Shift+F12");
        assert!(c.dock.show_window_preview);
        assert!(c.topbar.has_status("brightness"));
        assert!(!c.general.startup_initialized);
        assert_eq!(c.appearance.dock_material, "transparent");
        assert_eq!(c.dock.show_delay_ms, DEFAULT_SHOW_DELAY_MS);
        assert_eq!(c.dock.bottom_offset_dp, DEFAULT_BOTTOM_OFFSET_DP);
        assert_eq!(c.launchpad.icon_size_dp, 56);
        assert_eq!(c.launchpad.scan_interval_secs, 30);
        assert_eq!(c.launchpad.grid_cols, 10);
        assert_eq!(c.gestures.threshold, 50);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
    }

    /// 单独触发管理员模式迁移，验证新装默认值、升级写回与后续手动关闭。
    #[test]
    fn admin_mode_defaults_on_and_migrates_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let defaults = store.load_config();
        assert!(defaults.general.elevate_for_admin_windows);
        assert!(defaults.general.admin_default_migrated);

        let mut old = serde_json::to_value(defaults).unwrap();
        old["general"].as_object_mut().unwrap().remove("admin_default_migrated");
        old["general"]["elevate_for_admin_windows"] = false.into();
        std::fs::write(store.config_path(), old.to_string()).unwrap();
        let mut cfg = store.load_config();
        assert!(cfg.general.elevate_for_admin_windows);
        let saved: Config = serde_json::from_slice(&std::fs::read(store.config_path()).unwrap()).unwrap();
        assert!(saved.general.admin_default_migrated);
        assert!(saved.general.elevate_for_admin_windows);

        cfg.general.elevate_for_admin_windows = false;
        assert!(store.save_config(&cfg));
        assert!(!store.load_config().general.elevate_for_admin_windows);
    }

    /// 覆盖旧版本所有材质和已完成其他迁移的配置，确认首次落盘后不再重置。
    #[test]
    fn upgrade_selects_transparent_glass_once() {
        for old in ["liquid_glass", "classic", "transparent", "unknown"] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path().to_path_buf());
            let path = store.config_path();
            let previous = serde_json::json!({
                "dock": {"delay_defaults_migrated": true, "hide_mode": "always"},
                "appearance": {"dock_material": old, "theme": "dark", "opacity": 0.55}
            });
            std::fs::write(&path, previous.to_string()).unwrap();
            let mut cfg = store.load_config();
            assert_eq!(cfg.appearance.dock_material, "transparent");
            assert_eq!(cfg.appearance.theme, "dark");
            assert_eq!(cfg.appearance.opacity, 0.55);
            assert_eq!(cfg.dock.hide_mode, "always");
            let saved: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(saved.appearance.transparent_glass_migrated);
            assert_eq!(saved.appearance.dock_material, "transparent");
            assert_eq!(std::fs::read_to_string(bak_of(&path)).unwrap(), previous.to_string());

            for selected in ["classic", "liquid_glass"] {
                cfg.appearance.dock_material = selected.into();
                assert!(store.save_config(&cfg));
                assert_eq!(store.load_config().appearance.dock_material, selected);
            }
        }
    }

    #[test]
    fn atomic_write_keeps_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        assert!(write_atomic(&p, b"{\"a\":1}", true));
        assert!(write_atomic(&p, b"{\"a\":2}", true));
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"a\":2}");
        assert_eq!(std::fs::read(bak_of(&p)).unwrap(), b"{\"a\":1}");
        assert!(!p.with_extension("tmp").exists());
    }

    #[test]
    fn upgrade_enables_all_remote_presets_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        std::fs::write(
            store.config_path(),
            r#"{"general":{"remote_apps":["ToDesk.EXE","custom.exe"]}}"#,
        )
        .unwrap();
        let mut cfg = store.load_config();
        let apps = &mut cfg.general.remote_apps;
        let presets = crate::remote_apps::default_apps();
        assert_eq!(apps.len(), presets.len() + 1);
        assert!(apps.iter().any(|n| n == "custom.exe"));
        for exe in presets {
            assert!(apps.iter().any(|n| n.eq_ignore_ascii_case(&exe)), "{exe}");
        }

        crate::remote_apps::toggle(apps, "rustdesk.exe");
        assert!(store.save_config(&cfg));
        let loaded = store.load_config();
        assert!(!loaded.general.remote_apps.iter().any(|n| n == "rustdesk.exe"));
        assert!(loaded.general.remote_apps.iter().any(|n| n == "uuremote.exe"));
        assert!(loaded.general.remote_apps.iter().any(|n| n == "sunloginremote.exe"));
    }

    #[test]
    fn folder_crud_and_uniqueness_work() {
        let mut s = LaunchpadCfg::default();
        assert!(s.create_folder("   ").is_none());
        let f1 = s.create_folder(" 办公 ").unwrap();
        let f2 = s.create_folder("游戏").unwrap();
        assert_ne!(f1, f2);
        assert_eq!(s.folders[0].name, "办公");

        assert!(s.move_app_to_folder("app1", &f1));
        assert!(!s.move_app_to_folder("app1", &f1));
        assert_eq!(s.folders[0].app_ids, vec!["app1"]);

        assert!(s.move_app_to_folder("app1", &f2));
        assert!(s.folders[0].app_ids.is_empty());
        assert_eq!(s.folders[1].app_ids, vec!["app1"]);

        assert!(s.rename_folder(&f2, "娱乐工具"));
        assert_eq!(s.folders[1].name, "娱乐工具");
        assert!(!s.rename_folder(&f2, "   "));

        assert!(s.remove_app_from_folders("app1"));
        assert!(s.folders[1].app_ids.is_empty());

        assert!(s.delete_folder(&f1));
        assert_eq!(s.folders.len(), 1);
    }

    #[test]
    fn scan_interval_snaps_to_presets() {
        assert_eq!(snap_scan_interval_secs(0), 0);
        assert_eq!(snap_scan_interval_secs(10), 10);
        assert_eq!(snap_scan_interval_secs(20), 20);
        assert_eq!(snap_scan_interval_secs(27), 30);
        assert_eq!(snap_scan_interval_secs(60), 60);
        assert_eq!(snap_scan_interval_secs(290), 300);
    }
}
