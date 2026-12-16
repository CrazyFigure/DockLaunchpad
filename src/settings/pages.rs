//! 设置页的行定义（macOS 系统设置：左侧分组导航 + 右侧圆角卡片）。

use super::fields::Field;
use super::Page;

/// 右侧内容区的一行。
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// 分组标题
    Section(&'static str),
    Toggle(Field),
    /// 右侧分段选项（Sub(row, 选项索引)）
    Choice(Field),
    Slider(Field),
    Hotkey(Field),
    /// 右侧按钮：(动作 id, 标签)。1 打开启动文件夹，9 恢复默认
    Button(u32, &'static str),
    /// 开机启动状态行（动态文案）+ 切换按钮
    Startup,
    /// 说明文字（自动换行）
    Info(String),
    /// Dock 固定项管理
    DockList,
    /// 托盘应用固定管理
    TrayList,
    /// 当前页的程序名单（通用页远控适配 或 顶部栏最大化取色排除）
    Exclude,
    /// 启动台三个等宽快捷按钮共用一行
    QuickActions,
    /// 鼠标手势说明卡片组（5 张）
    GestureCards,
    /// 关于与更新
    About,
}

pub fn rows(page: Page) -> Vec<Row> {
    match page {
        Page::General => vec![
            Row::Section("任务栏"),
            Row::Toggle(Field::HideTaskbar),
            Row::Toggle(Field::TaskbarAutohide),
            Row::Section("启动与权限"),
            Row::Startup,
            Row::Toggle(Field::ElevateAdmin),
            Row::Toggle(Field::AutoCheckUpdate),
            Row::Section("全局快捷键"),
            Row::Hotkey(Field::HotkeyLaunchpad),
            Row::Hotkey(Field::HotkeyDock),
            Row::Hotkey(Field::HotkeyTopbar),
            Row::Hotkey(Field::HotkeyRestore),
            Row::Section("远程控制适配"),
            Row::Exclude,
            Row::Info("当列表中的远控客户端窗口处于全屏或最大化时，所在屏幕会自动隐藏 Dock/顶部栏并临时放行右键手势，保障远控快捷键与操作顺畅。".into()),
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::Dock => vec![
            Row::Toggle(Field::DockEnabled),
            Row::Choice(Field::DockDisplayMode),
            Row::Choice(Field::DockHideMode),
            Row::Choice(Field::TriggerEdge),
            Row::Choice(Field::ShowDelay),
            Row::Choice(Field::HideDelay),
            Row::Choice(Field::BottomOffset),
            Row::Section("图标"),
            Row::Choice(Field::IconSize),
            Row::Choice(Field::IconGap),
            Row::Choice(Field::IconRoundness),
            Row::Toggle(Field::Magnify),
            Row::Choice(Field::MagnifyScale),
            Row::Choice(Field::MagnifyRange),
            Row::Section("内容"),
            Row::Toggle(Field::ShowLaunchpad),
            Row::Toggle(Field::ShowRunning),
            Row::Toggle(Field::ShowDot),
            Row::Toggle(Field::ShowWindowPreview),
            Row::Toggle(Field::ShowTrash),
            Row::Toggle(Field::ShowFolders),
            Row::DockList,
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::Topbar => vec![
            Row::Toggle(Field::TopbarEnabled),
            Row::Choice(Field::TopbarDisplayMode),
            Row::Choice(Field::TopbarHeight),
            Row::Section("取色融合"),
            Row::Toggle(Field::AdaptiveColor),
            Row::Choice(Field::ColorSpeed),
            Row::Exclude,
            Row::Section("菜单与状态"),
            Row::Toggle(Field::ShowActiveApp),
            Row::Choice(Field::ClockFormat),
            Row::Toggle(Field::StIme),
            Row::Toggle(Field::StNetwork),
            Row::Toggle(Field::StVolume),
            Row::Toggle(Field::StBrightness),
            Row::Toggle(Field::StBattery),
            Row::Toggle(Field::FullscreenYield),
            Row::Section("托盘应用"),
            Row::TrayList,
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::Launchpad => vec![
            Row::Section("界面与网格"),
            Row::Toggle(Field::LpWallpaperBlur),
            Row::Choice(Field::LpIconSize),
            Row::Choice(Field::LpRoundness),
            Row::Choice(Field::LpGridCols),
            Row::Choice(Field::LpGridRows),
            Row::Section("扫描与图标同步"),
            Row::Choice(Field::LpScanInterval),
            Row::Toggle(Field::LpScanOnShow),
            Row::Toggle(Field::LpEventWatch),
            Row::Toggle(Field::LpRefreshChangedIcons),
            Row::Section("快捷操作"),
            Row::QuickActions,
            Row::Button(9, "恢复本页默认设置"),
        ],
        // 图标管理自行绘制分类和应用列表，无通用设置行。
        Page::IconManager => Vec::new(),
        Page::Touchpad => vec![
            Row::Toggle(Field::Touchpad),
            Row::Section("三指手势"),
            Row::Info("三指左滑　切换到本屏下一个空间或应用（默认）".into()),
            Row::Info("三指右滑　切换到本屏上一个空间或应用（默认）".into()),
            Row::Info("三指上滑　系统手势（默认打开任务视图，所有屏幕）".into()),
            Row::Info("三指下滑　系统手势（默认显示桌面，所有屏幕）".into()),
            Row::Info("横滑仅作用于光标所在屏幕，沿用鼠标手势的切换模式和反转方向。关闭鼠标手势不影响触控板。".into()),
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::Gestures => vec![
            Row::Section("触控手势"),
            Row::Toggle(Field::GesturesEnabled),
            Row::Toggle(Field::GestureSpaces),
            Row::Toggle(Field::GesturesSwapLr),
            Row::Slider(Field::GesturesThreshold),
            Row::Section("可用手势动作"),
            Row::GestureCards,
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::Appearance => vec![
            Row::Choice(Field::Theme),
            Row::Choice(Field::Opacity),
            Row::Section("Dock 胶囊"),
            Row::Choice(Field::DockMaterial),
            Row::Choice(Field::DockRadius),
            Row::Section("强调色与动效"),
            Row::Choice(Field::AccentColor),
            Row::Toggle(Field::ReduceMotion),
            Row::Button(9, "恢复本页默认设置"),
        ],
        Page::About => vec![Row::About],
    }
}
