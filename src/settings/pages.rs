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
    /// 可折叠的「更多设置」开关行（参数表示当前是否展开）
    MoreToggle(bool),
    /// 鼠标手势说明卡片组（两排 7 张）
    GestureCards,
    /// 触控板三指手势说明卡片组（4 张）
    TouchpadCards,
    /// 关于与更新
    About,
}

/// 按页面拆分主展示项、默认收起的低频项与底部动作项，保证展示与重置共用同一份定义。
fn page_parts(page: Page) -> (Vec<Row>, Vec<Row>, Option<Row>) {
    match page {
        Page::General => (
            vec![
                Row::Section("启动与任务栏"),
                Row::Startup,
                Row::Toggle(Field::ElevateAdmin),
                Row::Toggle(Field::AutoCheckUpdate),
                Row::Toggle(Field::HideTaskbar),
                Row::Toggle(Field::TaskbarAutohide),
                Row::Section("外观"),
                Row::Choice(Field::Theme),
                Row::Choice(Field::AccentColor),
                Row::Choice(Field::DockMaterial),
                Row::Choice(Field::Opacity),
                Row::Choice(Field::DockRadius),
                Row::Section("全局快捷键"),
                Row::Hotkey(Field::HotkeyLaunchpad),
                Row::Hotkey(Field::HotkeyDock),
                Row::Hotkey(Field::HotkeyTopbar),
                Row::Hotkey(Field::HotkeyRestore),
            ],
            vec![
                Row::Toggle(Field::ReduceMotion),
                Row::Section("远程控制适配"),
                Row::Exclude,
                Row::Info("当列表中的远控客户端窗口处于全屏或最大化时，所在屏幕会自动隐藏 Dock/顶部栏并临时放行右键手势，保障远控快捷键与操作顺畅。".into()),
            ],
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        Page::Dock => (
            vec![
                Row::Toggle(Field::DockEnabled),
                Row::Choice(Field::DockDisplayMode),
                Row::Choice(Field::DockHideMode),
                Row::Choice(Field::ShowDelay),
                Row::Choice(Field::HideDelay),
                Row::Choice(Field::BottomOffset),
                Row::Section("图标"),
                Row::Choice(Field::IconSize),
                Row::Choice(Field::IconGap),
                Row::Toggle(Field::Magnify),
                Row::Choice(Field::MagnifyScale),
                Row::Section("内容"),
                Row::Toggle(Field::ShowLaunchpad),
                Row::Toggle(Field::ShowRunning),
                Row::Toggle(Field::ShowDot),
                Row::Toggle(Field::ShowWindowPreview),
                Row::Toggle(Field::ShowTrash),
                Row::Toggle(Field::ShowFolders),
                Row::DockList,
            ],
            vec![
                Row::Choice(Field::TriggerEdge),
                Row::Choice(Field::IconRoundness),
                Row::Choice(Field::MagnifyRange),
            ],
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        Page::Topbar => (
            vec![
                Row::Toggle(Field::TopbarEnabled),
                Row::Choice(Field::TopbarDisplayMode),
                Row::Choice(Field::TopbarHeight),
                Row::Toggle(Field::AdaptiveColor),
                Row::Choice(Field::ColorSpeed),
                Row::Section("菜单与状态"),
                Row::Toggle(Field::ShowActiveApp),
                Row::Choice(Field::ClockFormat),
                Row::Toggle(Field::StIme),
                Row::Toggle(Field::StNetwork),
                Row::Toggle(Field::StVolume),
                Row::Toggle(Field::StBrightness),
                Row::Toggle(Field::StBattery),
                Row::Section("托盘应用"),
                Row::TrayList,
            ],
            vec![
                Row::Toggle(Field::FullscreenYield),
                Row::Exclude,
            ],
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        // 图标管理自行绘制分类和应用列表，无通用设置行。
        Page::IconManager => (Vec::new(), Vec::new(), None),
        Page::Launchpad => (
            vec![
                Row::Section("界面与网格"),
                Row::Toggle(Field::LpWallpaperBlur),
                Row::Choice(Field::LpIconSize),
                Row::Choice(Field::LpRoundness),
                Row::Choice(Field::LpGridCols),
                Row::Choice(Field::LpGridRows),
                Row::Section("应用管理"),
                Row::Choice(Field::LpScanInterval),
                Row::Choice(Field::LpIconRebuildInterval),
                Row::QuickActions,
            ],
            vec![
                Row::Toggle(Field::LpScanOnShow),
                Row::Toggle(Field::LpEventWatch),
                Row::Toggle(Field::LpRefreshChangedIcons),
            ],
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        Page::Touchpad => (
            vec![
                Row::Toggle(Field::Touchpad),
                Row::Section("横滑切换（与鼠标手势共用）"),
                Row::Toggle(Field::GestureSpaces),
                Row::Toggle(Field::GesturesSwapLr),
                Row::Section("三指手势"),
                Row::TouchpadCards,
            ],
            Vec::new(),
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        Page::Gestures => (
            vec![
                Row::Section("右键手势"),
                Row::Toggle(Field::GesturesEnabled),
                Row::Slider(Field::GesturesThreshold),
                Row::Section("横滑切换（与触控板共用）"),
                Row::Toggle(Field::GestureSpaces),
                Row::Toggle(Field::GesturesSwapLr),
                Row::Section("可用手势动作"),
                Row::GestureCards,
            ],
            Vec::new(),
            Some(Row::Button(9, "恢复本页默认设置")),
        ),
        Page::About => (vec![Row::About], Vec::new(), None),
    }
}

/// 根据「更多设置」展开状态生成当前页实际显示的行列表。
pub fn rows(page: Page, more_expanded: bool) -> Vec<Row> {
    let (mut main, mut more, footer) = page_parts(page);
    if !more.is_empty() {
        main.push(Row::MoreToggle(more_expanded));
        if more_expanded {
            main.append(&mut more);
        }
    }
    if let Some(btn) = footer {
        main.push(btn);
    }
    main
}

/// 返回页面全部行定义（含折叠区内部字段），用于重置默认值等全量操作。
pub fn all_rows(page: Page) -> Vec<Row> {
    rows(page, true)
}
