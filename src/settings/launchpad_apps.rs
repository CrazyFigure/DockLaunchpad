//! 启动台「图标管理」子页状态、分类聚合、树形展示、搜索筛选与交互绘制。

use std::collections::{HashMap, HashSet};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, SetBkColor, SetTextColor, HBRUSH, HDC, HFONT, HGDIOBJ,
};
use windows::Win32::UI::Controls::EM_SETCUEBANNER;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::App;
use crate::config::LaunchpadCfg;
use crate::launchpad::catalog::{self, AppEntry};
use crate::ui::{
    draw_button, draw_checkbox, draw_scrollbar_with_state, draw_text, rgb, BtnStyle, CheckState,
    Palette, Rgba, Surface, TextAlign,
};
use crate::win32::{from_wide, wide};

use super::ScrollBarKind;

/// 为 Win32 EDIT 子控件设置字体并触发重绘。
unsafe fn set_control_font(hwnd: HWND, font: HFONT) {
    let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
}

/// 左侧大类列表固定显示上限。
const CAT_ROW_DP: f32 = 34.0;
const APP_ROW_DP: f32 = 38.0;

#[derive(Clone)]
pub struct FolderGroup {
    pub id: String,
    pub name: String,
    pub default_on: bool,
    pub is_manual: bool,
    pub entries: Vec<AppEntry>,
}

#[derive(Clone)]
pub struct CategoryGroup {
    pub id: &'static str,
    pub name: &'static str,
    pub is_tree: bool,
    pub is_manual: bool,
    pub subfolders: Vec<FolderGroup>,
}

#[derive(Clone, Copy)]
pub enum TreeRow {
    Folder { sub_idx: usize },
    App { sub_idx: usize, entry_idx: usize, indented: bool },
    CheckedApp { checked_idx: usize },
}

#[derive(Clone)]
pub struct CheckedAppItem {
    pub entry: AppEntry,
    pub folder_id: String,
    pub folder_name: String,
    pub is_manual: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppsHit {
    None,
    SearchClear,
    CheckedOnlyToggle,
    ResetDefaults,
    AddManual,
    SelectAll,
    ExpandAll,
    CatRow(usize),
    CatCheck(usize),
    TreeFolderToggle(usize),
    TreeFolderCheck(usize),
    TreeItem(usize),
    RemoveManual(usize),
    CatScrollBar,
    AppScrollBar,
}

pub struct AppsLayout {
    pub area: RECT,
    pub search_box: RECT,
    pub search_edit_rc: RECT,
    pub search_clear: RECT,
    pub checked_only: RECT,
    pub btn_reset: RECT,
    pub left_pane: RECT,
    pub cat_list_rc: RECT,
    pub cat_track: RECT,
    pub right_pane: RECT,
    pub right_hdr: RECT,
    pub btn_add_manual: RECT,
    pub btn_expand_all: RECT,
    pub btn_select_all: RECT,
    pub app_list_rc: RECT,
    pub app_track: RECT,
    pub cat_row_h: i32,
    pub cat_vis: usize,
    pub app_row_h: i32,
    pub app_vis: usize,
}

pub struct LpAppsState {
    pub search_edit: HWND,
    pub edit_font: HFONT,
    pub edit_brush: HBRUSH,
    pub edit_bg_cr: windows::Win32::Foundation::COLORREF,
    pub edit_text_cr: windows::Win32::Foundation::COLORREF,
    pub categories: Vec<CategoryGroup>,
    pub selected_cat: usize,
    pub expanded_folders: HashSet<String>,
    pub tree_rows: Vec<TreeRow>,
    pub checked_items: Vec<CheckedAppItem>,
    pub show_checked_only: bool,
    pub cat_scroll: usize,
    pub app_scroll: usize,
    pub drag_sb: Option<(ScrollBarKind, f32, f32)>,
}

impl Default for LpAppsState {
    fn default() -> Self {
        Self {
            search_edit: HWND::default(),
            edit_font: HFONT::default(),
            edit_brush: HBRUSH::default(),
            edit_bg_cr: windows::Win32::Foundation::COLORREF(0x00F8FAFC),
            edit_text_cr: windows::Win32::Foundation::COLORREF(0x00111827),
            categories: Vec::new(),
            selected_cat: 0,
            expanded_folders: HashSet::new(),
            tree_rows: Vec::new(),
            checked_items: Vec::new(),
            show_checked_only: false,
            cat_scroll: 0,
            app_scroll: 0,
            drag_sb: None,
        }
    }
}

impl LpAppsState {
    pub fn ensure_search_edit(&mut self, owner: HWND, hinst: HINSTANCE, font: HFONT, pal: &Palette, dark: bool) {
        self.sync_edit_colors(pal, dark);
        if !self.search_edit.is_invalid() {
            // 仅在字体句柄实际变化时下发 WM_SETFONT，避免每次重绘触发子控件冗余刷新闪烁
            if self.edit_font != font {
                unsafe {
                    set_control_font(self.search_edit, font);
                }
                self.edit_font = font;
            }
            return;
        }
        unsafe {
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WINDOW_STYLE(ES_LEFT as u32 | ES_AUTOHSCROLL as u32),
                0,
                0,
                100,
                24,
                owner,
                None,
                hinst,
                None,
            )
            .unwrap_or_default();
            if !edit.is_invalid() {
                set_control_font(edit, font);
                self.edit_font = font;
                let cue = wide("搜索应用名称或分类");
                let _ = SendMessageW(edit, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize));
                let _ = SetWindowSubclass(edit, Some(search_edit_proc), 1, owner.0 as usize);
                self.search_edit = edit;
            }
        }
    }

    pub fn sync_edit_colors(&mut self, pal: &Palette, dark: bool) {
        let to_cr = |c: Rgba| -> windows::Win32::Foundation::COLORREF {
            let r = (c.0.clamp(0.0, 1.0) * 255.0).round() as u32;
            let g = (c.1.clamp(0.0, 1.0) * 255.0).round() as u32;
            let b = (c.2.clamp(0.0, 1.0) * 255.0).round() as u32;
            windows::Win32::Foundation::COLORREF((b << 16) | (g << 8) | r)
        };
        let bg = if dark { rgb(0x252B36, 1.0) } else { pal.input_bg };
        let next_cr = to_cr(bg);
        self.edit_text_cr = to_cr(pal.text);
        if self.edit_brush.is_invalid() || self.edit_bg_cr != next_cr {
            unsafe {
                if !self.edit_brush.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.edit_brush.0));
                }
                self.edit_bg_cr = next_cr;
                self.edit_brush = CreateSolidBrush(next_cr);
            }
        }
    }

    pub fn hide_search(&self) {
        if !self.search_edit.is_invalid() {
            unsafe {
                if IsWindowVisible(self.search_edit).as_bool() {
                    let _ = ShowWindow(self.search_edit, SW_HIDE);
                }
            }
        }
    }

    pub fn sync_search_pos(&self, owner: HWND, l: &AppsLayout, active: bool) {
        if self.search_edit.is_invalid() {
            return;
        }
        unsafe {
            let vis = IsWindowVisible(self.search_edit).as_bool();
            if active {
                let r = l.search_edit_rc;
                let w = (r.right - r.left).max(1);
                let h = (r.bottom - r.top).max(1);
                let mut cur = RECT::default();
                let _ = GetWindowRect(self.search_edit, &mut cur);
                let mut tl = windows::Win32::Foundation::POINT { x: cur.left, y: cur.top };
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(owner, &mut tl);
                if !vis || tl.x != r.left || tl.y != r.top || (cur.right - cur.left) != w || (cur.bottom - cur.top) != h {
                    let _ = SetWindowPos(
                        self.search_edit,
                        HWND_TOP,
                        r.left,
                        r.top,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER,
                    );
                }
            } else if vis {
                let _ = ShowWindow(self.search_edit, SW_HIDE);
            }
        }
    }

    pub fn dispose(&mut self) {
        unsafe {
            if !self.search_edit.is_invalid() {
                let _ = DestroyWindow(self.search_edit);
                self.search_edit = HWND::default();
            }
            self.edit_font = HFONT::default();
            if !self.edit_brush.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.edit_brush.0));
                self.edit_brush = HBRUSH::default();
            }
        }
    }

    pub fn search_query(&self) -> String {
        if self.search_edit.is_invalid() {
            return String::new();
        }
        unsafe {
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(self.search_edit, &mut buf);
            from_wide(&buf[..n as usize])
        }
    }

    pub fn clear_search(&mut self) {
        if !self.search_edit.is_invalid() {
            unsafe {
                let _ = SetWindowTextW(self.search_edit, w!(""));
            }
        }
        self.app_scroll = 0;
        self.rebuild_tree();
    }

    pub fn layout(&self, content: RECT, scale: f32) -> AppsLayout {
        let px = |v: f32| (v * scale).round() as i32;
        let area = RECT {
            left: content.left,
            top: content.top,
            right: content.right - px(2.0),
            bottom: content.bottom,
        };
        let top_h = px(34.0);
        let btn_reset = RECT {
            left: area.right - px(108.0),
            top: area.top + px(2.0),
            right: area.right,
            bottom: area.top + top_h - px(2.0),
        };
        let checked_only = RECT {
            left: btn_reset.left - px(8.0) - px(104.0),
            top: area.top + px(2.0),
            right: btn_reset.left - px(8.0),
            bottom: area.top + top_h - px(2.0),
        };
        let search_box = RECT {
            left: area.left,
            top: area.top + px(1.0),
            right: checked_only.left - px(10.0),
            bottom: area.top + top_h - px(1.0),
        };
        let search_clear = RECT {
            left: search_box.right - px(26.0),
            top: search_box.top + px(3.0),
            right: search_box.right - px(4.0),
            bottom: search_box.bottom - px(3.0),
        };
        let search_edit_rc = RECT {
            left: search_box.left + px(10.0),
            top: search_box.top + px(6.0),
            right: search_clear.left - px(4.0),
            bottom: search_box.bottom - px(5.0),
        };

        let panes_top = area.top + top_h + px(10.0);
        let total_w = (area.right - area.left).max(200);
        let left_w = ((total_w as f32 * 0.34).round() as i32).clamp(px(164.0), px(230.0));
        let left_pane = RECT {
            left: area.left,
            top: panes_top,
            right: area.left + left_w,
            bottom: area.bottom,
        };
        let cat_list_rc = RECT {
            left: left_pane.left + px(8.0),
            top: left_pane.top + px(38.0),
            right: left_pane.right - px(12.0),
            bottom: left_pane.bottom - px(8.0),
        };
        let cat_track = RECT {
            left: left_pane.right - px(8.0),
            top: cat_list_rc.top,
            right: left_pane.right - px(3.0),
            bottom: cat_list_rc.bottom,
        };

        let right_pane = RECT {
            left: left_pane.right + px(10.0),
            top: panes_top,
            right: area.right,
            bottom: area.bottom,
        };
        let right_hdr = RECT {
            left: right_pane.left,
            top: right_pane.top,
            right: right_pane.right,
            bottom: right_pane.top + px(38.0),
        };
        let btn_add_manual = RECT {
            left: right_hdr.right - px(96.0),
            top: right_hdr.top + px(6.0),
            right: right_hdr.right - px(10.0),
            bottom: right_hdr.bottom - px(6.0),
        };
        let btn_select_all = RECT {
            left: right_hdr.right - px(82.0),
            top: right_hdr.top + px(6.0),
            right: right_hdr.right - px(10.0),
            bottom: right_hdr.bottom - px(6.0),
        };
        let btn_expand_all = RECT {
            left: btn_select_all.left - px(6.0) - px(82.0),
            top: right_hdr.top + px(6.0),
            right: btn_select_all.left - px(6.0),
            bottom: right_hdr.bottom - px(6.0),
        };
        let app_list_rc = RECT {
            left: right_pane.left + px(8.0),
            top: right_hdr.bottom + px(2.0),
            right: right_pane.right - px(12.0),
            bottom: right_pane.bottom - px(8.0),
        };
        let app_track = RECT {
            left: right_pane.right - px(8.0),
            top: app_list_rc.top,
            right: right_pane.right - px(3.0),
            bottom: app_list_rc.bottom,
        };

        let cat_row_h = px(CAT_ROW_DP).max(24);
        let cat_vis = ((cat_list_rc.bottom - cat_list_rc.top) / cat_row_h).max(1) as usize;
        let app_row_h = px(APP_ROW_DP).max(26);
        let app_vis = ((app_list_rc.bottom - app_list_rc.top) / app_row_h).max(1) as usize;

        AppsLayout {
            area,
            search_box,
            search_edit_rc,
            search_clear,
            checked_only,
            btn_reset,
            left_pane,
            cat_list_rc,
            cat_track,
            right_pane,
            right_hdr,
            btn_add_manual,
            btn_expand_all,
            btn_select_all,
            app_list_rc,
            app_track,
            cat_row_h,
            cat_vis,
            app_row_h,
            app_vis,
        }
    }

    /// 聚合扫描结果与手动添加应用为 5 大顶层分类与右侧展开树。
    pub fn rebuild_groups(&mut self, app: &App) {
        // 启动台实例存在时以其内存中的实时配置为准，避免异步同步消息尚未落盘前读取旧列表
        let (scan_entries, cfg) = match &app.launchpad {
            Some(lp) => (lp.scan.entries.as_slice(), &lp.settings),
            None => (&[][..], &app.config.launchpad),
        };
        let mut by_id: HashMap<String, FolderGroup> = HashMap::new();
        for e in scan_entries {
            let (fid, fname) = catalog::resolve_folder(e);
            let default_on = catalog::is_folder_default_enabled(&fid, &fname);
            let g = by_id.entry(fid.clone()).or_insert_with(|| FolderGroup {
                id: fid,
                name: fname,
                default_on,
                is_manual: false,
                entries: Vec::new(),
            });
            g.entries.push(e.clone());
        }

        let mut start_subs = Vec::new();
        let mut store_subs = Vec::new();
        let mut third_party_subs = Vec::new();
        let mut sys_dev_subs = Vec::new();

        for mut g in by_id.into_values() {
            g.entries.sort_by(|a, b| catalog::cmp_names(&a.name, &b.name));
            if g.id == "start_root" {
                start_subs.push(g);
            } else if g.id == "apps_store" {
                store_subs.push(g);
            } else if g.id == "apps_system" || g.id == "app_paths" || !g.default_on {
                sys_dev_subs.push(g);
            } else {
                third_party_subs.push(g);
            }
        }
        third_party_subs.sort_by(|a, b| catalog::cmp_names(&a.name, &b.name));
        sys_dev_subs.sort_by(|a, b| {
            let rank = |g: &FolderGroup| -> u8 {
                if g.id == "apps_system" { 0 } else if g.id == "app_paths" { 1 } else { 2 }
            };
            rank(a).cmp(&rank(b)).then_with(|| catalog::cmp_names(&a.name, &b.name))
        });

        let mut manual_entries = cfg.manual.clone();
        manual_entries.sort_by(|a, b| catalog::cmp_names(&a.name, &b.name));
        let manual_sub = FolderGroup {
            id: "manual".into(),
            name: "手动添加的应用".into(),
            default_on: true,
            is_manual: true,
            entries: manual_entries,
        };

        let prev_id = self.categories.get(self.selected_cat).map(|c| c.id);
        self.categories = vec![
            CategoryGroup { id: "start_root", name: "开始菜单常用程序", is_tree: false, is_manual: false, subfolders: start_subs },
            CategoryGroup { id: "apps_store", name: "微软商店与预装", is_tree: false, is_manual: false, subfolders: store_subs },
            CategoryGroup { id: "cat_third_party", name: "软件独立目录", is_tree: true, is_manual: false, subfolders: third_party_subs },
            CategoryGroup { id: "cat_sys_dev", name: "系统与开发工具", is_tree: true, is_manual: false, subfolders: sys_dev_subs },
            CategoryGroup { id: "manual", name: "手动添加的应用", is_tree: false, is_manual: true, subfolders: vec![manual_sub] },
        ];
        self.selected_cat = prev_id
            .and_then(|id| self.categories.iter().position(|c| c.id == id))
            .unwrap_or(0);
        self.rebuild_checked_items(scan_entries, cfg);
        self.rebuild_tree();
    }

    fn rebuild_checked_items(&mut self, scan_entries: &[AppEntry], cfg: &LaunchpadCfg) {
        let mut items: Vec<CheckedAppItem> = Vec::new();
        for e in scan_entries {
            if catalog::is_entry_visible(e, cfg) {
                let (folder_id, folder_name) = catalog::resolve_folder(e);
                items.push(CheckedAppItem {
                    entry: e.clone(),
                    folder_id,
                    folder_name,
                    is_manual: false,
                });
            }
        }
        for e in &cfg.manual {
            items.push(CheckedAppItem {
                entry: e.clone(),
                folder_id: "manual".into(),
                folder_name: "手动添加".into(),
                is_manual: true,
            });
        }
        items.sort_by(|a, b| catalog::cmp_names(&a.entry.name, &b.entry.name));
        self.checked_items = items;
    }

    pub fn rebuild_tree(&mut self) {
        self.tree_rows.clear();
        let q = self.search_query().trim().to_lowercase();
        if self.show_checked_only {
            for (ci, item) in self.checked_items.iter().enumerate() {
                if q.is_empty()
                    || item.entry.name.to_lowercase().contains(&q)
                    || item.folder_name.to_lowercase().contains(&q)
                {
                    self.tree_rows.push(TreeRow::CheckedApp { checked_idx: ci });
                }
            }
            if self.app_scroll >= self.tree_rows.len() {
                self.app_scroll = self.tree_rows.len().saturating_sub(1);
            }
            return;
        }
        let Some(cat) = self.categories.get(self.selected_cat) else { return };
        if !cat.is_tree {
            for (si, sub) in cat.subfolders.iter().enumerate() {
                for (ei, e) in sub.entries.iter().enumerate() {
                    if q.is_empty()
                        || e.name.to_lowercase().contains(&q)
                        || sub.name.to_lowercase().contains(&q)
                    {
                        self.tree_rows.push(TreeRow::App {
                            sub_idx: si,
                            entry_idx: ei,
                            indented: false,
                        });
                    }
                }
            }
        } else {
            for (si, sub) in cat.subfolders.iter().enumerate() {
                if sub.entries.is_empty() {
                    continue;
                }
                let folder_hit = !q.is_empty() && sub.name.to_lowercase().contains(&q);
                let matched_entries: Vec<usize> = sub
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| q.is_empty() || folder_hit || e.name.to_lowercase().contains(&q))
                    .map(|(i, _)| i)
                    .collect();
                if !q.is_empty() && matched_entries.is_empty() {
                    continue;
                }
                self.tree_rows.push(TreeRow::Folder { sub_idx: si });
                let is_open = !q.is_empty() || self.expanded_folders.contains(&sub.id);
                if is_open {
                    for ei in matched_entries {
                        self.tree_rows.push(TreeRow::App {
                            sub_idx: si,
                            entry_idx: ei,
                            indented: true,
                        });
                    }
                }
            }
        }
        if self.app_scroll >= self.tree_rows.len() {
            self.app_scroll = self.tree_rows.len().saturating_sub(1);
        }
    }

    pub fn on_search_changed(&mut self) {
        let q = self.search_query().trim().to_lowercase();
        if !q.is_empty() && !self.show_checked_only {
            let cur_ok = self.categories.get(self.selected_cat).is_some_and(|c| cat_matches(c, &q));
            if !cur_ok {
                if let Some(idx) = self.categories.iter().position(|c| cat_matches(c, &q)) {
                    self.selected_cat = idx;
                }
            }
        }
        self.app_scroll = 0;
        self.rebuild_tree();
    }

    fn folder_check_state(&self, cfg: &LaunchpadCfg, g: &FolderGroup) -> CheckState {
        if g.is_manual || g.entries.is_empty() {
            return if g.default_on { CheckState::Checked } else { CheckState::Unchecked };
        }
        let on = g.entries.iter().filter(|e| catalog::is_entry_visible(e, cfg)).count();
        if on == 0 {
            CheckState::Unchecked
        } else if on == g.entries.len() {
            CheckState::Checked
        } else {
            CheckState::Indeterminate
        }
    }

    fn category_check_state(&self, cfg: &LaunchpadCfg, cat: &CategoryGroup) -> CheckState {
        if cat.is_manual {
            return CheckState::Checked;
        }
        let mut total = 0usize;
        let mut on = 0usize;
        for g in &cat.subfolders {
            for e in &g.entries {
                total += 1;
                if catalog::is_entry_visible(e, cfg) {
                    on += 1;
                }
            }
        }
        if total == 0 || on == 0 {
            CheckState::Unchecked
        } else if on == total {
            CheckState::Checked
        } else {
            CheckState::Indeterminate
        }
    }

    fn all_tree_expanded(&self) -> bool {
        let Some(cat) = self.categories.get(self.selected_cat) else { return false };
        cat.is_tree
            && cat
                .subfolders
                .iter()
                .filter(|g| !g.entries.is_empty())
                .all(|g| self.expanded_folders.contains(&g.id))
    }

    pub fn request_visible_icons(&self, app: &mut App, l: &AppsLayout) {
        let Some(lp) = &mut app.launchpad else { return };
        if self.show_checked_only {
            for vi in 0..l.app_vis {
                if let Some(TreeRow::CheckedApp { checked_idx }) = self.tree_rows.get(self.app_scroll + vi) {
                    if let Some(it) = self.checked_items.get(*checked_idx) {
                        lp.request_icon_async(&it.entry.icon_key);
                    }
                }
            }
            return;
        }
        let Some(cat) = self.categories.get(self.selected_cat) else { return };
        for vi in 0..l.app_vis {
            if let Some(TreeRow::App { sub_idx, entry_idx, .. }) = self.tree_rows.get(self.app_scroll + vi) {
                if let Some(e) = cat.subfolders.get(*sub_idx).and_then(|g| g.entries.get(*entry_idx)) {
                    lp.request_icon_async(&e.icon_key);
                }
            }
        }
    }

    fn cat_row_rects(&self, l: &AppsLayout, vi: usize, scale: f32) -> (RECT, RECT) {
        let px = |v: f32| (v * scale).round() as i32;
        let top = l.cat_list_rc.top + vi as i32 * l.cat_row_h;
        let row = RECT {
            left: l.cat_list_rc.left,
            top,
            right: l.cat_list_rc.right,
            bottom: (top + l.cat_row_h - px(2.0)).min(l.cat_list_rc.bottom),
        };
        let cb_sz = px(16.0);
        let cy = (row.top + row.bottom) / 2;
        let cb = RECT {
            left: row.left + px(8.0),
            top: cy - cb_sz / 2,
            right: row.left + px(8.0) + cb_sz,
            bottom: cy + cb_sz / 2,
        };
        (row, cb)
    }

    fn tree_row_rects(&self, l: &AppsLayout, vi: usize, indented: bool, scale: f32) -> (RECT, RECT, RECT) {
        let px = |v: f32| (v * scale).round() as i32;
        let top = l.app_list_rc.top + vi as i32 * l.app_row_h;
        let row = RECT {
            left: l.app_list_rc.left,
            top,
            right: l.app_list_rc.right,
            bottom: (top + l.app_row_h - px(3.0)).min(l.app_list_rc.bottom),
        };
        let cy = (row.top + row.bottom) / 2;
        let indent = if indented { px(20.0) } else { 0 };
        let arrow = RECT {
            left: row.left + px(6.0) + indent,
            top: cy - px(11.0),
            right: row.left + px(24.0) + indent,
            bottom: cy + px(11.0),
        };
        let cb_sz = px(16.0);
        let cb_x = row.left + px(8.0) + indent + if indented { 0 } else { px(16.0) };
        let cb = RECT {
            left: cb_x,
            top: cy - cb_sz / 2,
            right: cb_x + cb_sz,
            bottom: cy + cb_sz / 2,
        };
        (row, arrow, cb)
    }

    fn manual_remove_rect(&self, row: &RECT, scale: f32) -> RECT {
        let px = |v: f32| (v * scale).round() as i32;
        let sz = px(20.0);
        let cy = (row.top + row.bottom) / 2;
        RECT {
            left: row.right - sz - px(10.0),
            top: cy - sz / 2,
            right: row.right - px(10.0),
            bottom: cy + sz / 2,
        }
    }

    pub fn hit_test(&self, l: &AppsLayout, scale: f32, x: i32, y: i32) -> AppsHit {
        if !self.search_query().is_empty() && inside(&l.search_clear, x, y) {
            return AppsHit::SearchClear;
        }
        if inside(&l.checked_only, x, y) {
            return AppsHit::CheckedOnlyToggle;
        }
        if inside(&l.btn_reset, x, y) {
            return AppsHit::ResetDefaults;
        }
        if self.categories.len() > l.cat_vis && inside(&l.cat_track, x, y) {
            return AppsHit::CatScrollBar;
        }
        if self.tree_rows.len() > l.app_vis && inside(&l.app_track, x, y) {
            return AppsHit::AppScrollBar;
        }
        if !self.show_checked_only {
            for vi in 0..l.cat_vis {
                let ci = self.cat_scroll + vi;
                let Some(cat) = self.categories.get(ci) else { break };
                let (row, cb) = self.cat_row_rects(l, vi, scale);
                if inside(&row, x, y) {
                    if !cat.is_manual && inside(&cb, x, y) {
                        return AppsHit::CatCheck(ci);
                    }
                    return AppsHit::CatRow(ci);
                }
            }
            if let Some(cat) = self.categories.get(self.selected_cat) {
                if cat.is_manual {
                    if inside(&l.btn_add_manual, x, y) {
                        return AppsHit::AddManual;
                    }
                } else {
                    if cat.is_tree && inside(&l.btn_expand_all, x, y) {
                        return AppsHit::ExpandAll;
                    }
                    if inside(&l.btn_select_all, x, y) {
                        return AppsHit::SelectAll;
                    }
                }
            }
        }
        if inside(&l.app_list_rc, x, y) {
            for vi in 0..l.app_vis {
                let idx = self.app_scroll + vi;
                let Some(tr) = self.tree_rows.get(idx) else { break };
                match tr {
                    TreeRow::Folder { .. } => {
                        let (row, _, cb) = self.tree_row_rects(l, vi, false, scale);
                        if inside(&row, x, y) {
                            return if inside(&cb, x, y) {
                                AppsHit::TreeFolderCheck(idx)
                            } else {
                                AppsHit::TreeFolderToggle(idx)
                            };
                        }
                    }
                    TreeRow::App { sub_idx, indented, .. } => {
                        let (row, _, _) = self.tree_row_rects(l, vi, *indented, scale);
                        if inside(&row, x, y) {
                            let is_manual = self
                                .categories
                                .get(self.selected_cat)
                                .and_then(|c| c.subfolders.get(*sub_idx))
                                .is_some_and(|g| g.is_manual);
                            if is_manual && inside(&self.manual_remove_rect(&row, scale), x, y) {
                                return AppsHit::RemoveManual(idx);
                            }
                            return AppsHit::TreeItem(idx);
                        }
                    }
                    TreeRow::CheckedApp { checked_idx } => {
                        let (row, _, _) = self.tree_row_rects(l, vi, false, scale);
                        if inside(&row, x, y) {
                            let is_manual = self
                                .checked_items
                                .get(*checked_idx)
                                .is_some_and(|it| it.is_manual);
                            if is_manual && inside(&self.manual_remove_rect(&row, scale), x, y) {
                                return AppsHit::RemoveManual(idx);
                            }
                            return AppsHit::TreeItem(idx);
                        }
                    }
                }
            }
        }
        AppsHit::None
    }

    pub fn tip_for(&self, l: &AppsLayout, hit: AppsHit) -> Option<(RECT, &'static str)> {
        match hit {
            AppsHit::SearchClear => Some((l.search_clear, "清空搜索关键词")),
            AppsHit::CheckedOnlyToggle => Some((l.checked_only, "仅看已在启动台展示的应用")),
            AppsHit::ResetDefaults => Some((l.btn_reset, "恢复默认应用筛选与手动添加设置")),
            AppsHit::AddManual => Some((l.btn_add_manual, "浏览或拖放程序到启动台")),
            AppsHit::ExpandAll => Some((l.btn_expand_all, "展开或折叠全部分类目录")),
            AppsHit::SelectAll => Some((l.btn_select_all, "全选或取消当前大类下全部条目")),
            AppsHit::RemoveManual(_) => Some((l.right_pane, "移除该手动添加的应用")),
            _ => None,
        }
    }

    pub fn scroll_wheel(&mut self, l: &AppsLayout, x: i32, y: i32, delta: i16) -> bool {
        let step = if delta > 0 { -2isize } else { 2isize };
        if inside(&l.left_pane, x, y) && self.categories.len() > l.cat_vis {
            let max = self.categories.len().saturating_sub(l.cat_vis);
            let next = (self.cat_scroll as isize + step).clamp(0, max as isize) as usize;
            if next != self.cat_scroll {
                self.cat_scroll = next;
                return true;
            }
        } else if inside(&l.right_pane, x, y) && self.tree_rows.len() > l.app_vis {
            let max = self.tree_rows.len().saturating_sub(l.app_vis);
            let next = (self.app_scroll as isize + step).clamp(0, max as isize) as usize;
            if next != self.app_scroll {
                self.app_scroll = next;
                return true;
            }
        }
        false
    }

    pub fn click(&mut self, app: &mut App, l: &AppsLayout, hit: AppsHit) {
        // 变更前先与启动台实时设置对齐，防止未消费同步消息时覆盖最新手动添加记录
        if let Some(lp) = &app.launchpad {
            app.config.launchpad = lp.settings.clone();
        }
        let mut changed = false;
        match hit {
            AppsHit::SearchClear => self.clear_search(),
            AppsHit::CheckedOnlyToggle => {
                self.show_checked_only = !self.show_checked_only;
                self.app_scroll = 0;
                self.rebuild_tree();
            }
            AppsHit::ResetDefaults => {
                app.config.launchpad.folder_overrides.clear();
                app.config.launchpad.app_overrides.clear();
                changed = true;
            }
            AppsHit::AddManual => {
                if let Some(lp) = &mut app.launchpad {
                    lp.open_add_dialog();
                }
            }
            AppsHit::CatRow(ci) => {
                if ci < self.categories.len() {
                    // 切换分类时同步刷新最新分组与手动应用列表，确保新添加项立即显示
                    self.selected_cat = ci;
                    self.app_scroll = 0;
                    self.rebuild_groups(app);
                    self.request_visible_icons(app, l);
                }
            }
            AppsHit::CatCheck(ci) => {
                if let Some(cat) = self.categories.get(ci).cloned() {
                    if !cat.is_manual {
                        let next = self.category_check_state(&app.config.launchpad, &cat) != CheckState::Checked;
                        for g in &cat.subfolders {
                            app.config.launchpad.folder_overrides.insert(g.id.clone(), next);
                            for e in &g.entries {
                                e.set_visibility(&mut app.config.launchpad, None);
                            }
                        }
                        changed = true;
                    }
                }
            }
            AppsHit::ExpandAll => {
                if let Some(cat) = self.categories.get(self.selected_cat) {
                    if self.all_tree_expanded() {
                        for g in &cat.subfolders {
                            self.expanded_folders.remove(&g.id);
                        }
                    } else {
                        for g in &cat.subfolders {
                            if !g.entries.is_empty() {
                                self.expanded_folders.insert(g.id.clone());
                            }
                        }
                    }
                    self.rebuild_tree();
                }
            }
            AppsHit::SelectAll => {
                if let Some(cat) = self.categories.get(self.selected_cat).cloned() {
                    if !cat.is_manual {
                        let next = self.category_check_state(&app.config.launchpad, &cat) != CheckState::Checked;
                        for g in &cat.subfolders {
                            app.config.launchpad.folder_overrides.insert(g.id.clone(), next);
                            for e in &g.entries {
                                e.set_visibility(&mut app.config.launchpad, None);
                            }
                        }
                        changed = true;
                    }
                }
            }
            AppsHit::TreeFolderToggle(idx) => {
                if let Some(TreeRow::Folder { sub_idx }) = self.tree_rows.get(idx).copied() {
                    if let Some(g) = self.categories.get(self.selected_cat).and_then(|c| c.subfolders.get(sub_idx)) {
                        if !self.expanded_folders.insert(g.id.clone()) {
                            self.expanded_folders.remove(&g.id);
                        }
                        self.rebuild_tree();
                    }
                }
            }
            AppsHit::TreeFolderCheck(idx) => {
                if let Some(TreeRow::Folder { sub_idx }) = self.tree_rows.get(idx).copied() {
                    if let Some(g) = self.categories.get(self.selected_cat).and_then(|c| c.subfolders.get(sub_idx)).cloned() {
                        if !g.is_manual {
                            let next = self.folder_check_state(&app.config.launchpad, &g) != CheckState::Checked;
                            app.config.launchpad.folder_overrides.insert(g.id.clone(), next);
                            for e in &g.entries {
                                e.set_visibility(&mut app.config.launchpad, None);
                            }
                            changed = true;
                        }
                    }
                }
            }
            AppsHit::TreeItem(idx) => {
                match self.tree_rows.get(idx).copied() {
                    Some(TreeRow::App { sub_idx, entry_idx, .. }) => {
                        if let Some(g) = self.categories.get(self.selected_cat).and_then(|c| c.subfolders.get(sub_idx)) {
                            if !g.is_manual {
                                if let Some(e) = g.entries.get(entry_idx) {
                                    let cur = catalog::is_entry_visible(e, &app.config.launchpad);
                                    e.set_visibility(&mut app.config.launchpad, Some(!cur));
                                    changed = true;
                                }
                            }
                        }
                    }
                    Some(TreeRow::CheckedApp { checked_idx }) => {
                        if let Some(it) = self.checked_items.get(checked_idx) {
                            if !it.is_manual {
                                let cur = catalog::is_entry_visible(&it.entry, &app.config.launchpad);
                                it.entry.set_visibility(&mut app.config.launchpad, Some(!cur));
                                changed = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            AppsHit::RemoveManual(idx) => {
                let target_id = match self.tree_rows.get(idx).copied() {
                    Some(TreeRow::App { sub_idx, entry_idx, .. }) => self
                        .categories
                        .get(self.selected_cat)
                        .and_then(|c| c.subfolders.get(sub_idx))
                        .filter(|g| g.is_manual)
                        .and_then(|g| g.entries.get(entry_idx))
                        .map(|e| e.id.clone()),
                    Some(TreeRow::CheckedApp { checked_idx }) => self
                        .checked_items
                        .get(checked_idx)
                        .filter(|it| it.is_manual)
                        .map(|it| it.entry.id.clone()),
                    _ => None,
                };
                if let Some(id) = target_id {
                    app.config.launchpad.manual.retain(|m| m.id != id);
                    app.config.launchpad.remove_app_from_folders(&id);
                    changed = true;
                }
            }
            _ => {}
        }
        if changed {
            let _ = app.store.save_config(&app.config);
            if let Some(lp) = &mut app.launchpad {
                lp.settings = app.config.launchpad.clone();
                lp.rebuild_view();
                lp.request_page_icons();
                if lp.visible {
                    lp.invalidate();
                }
            }
            self.rebuild_groups(app);
            self.request_visible_icons(app, l);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        app: &mut App,
        l: &AppsLayout,
        sf: &mut Surface,
        dc: HDC,
        pal: &Palette,
        dark: bool,
        font_section: HFONT,
        font_body: HFONT,
        font_sub: HFONT,
        hover: AppsHit,
        pressed: AppsHit,
        scale: f32,
    ) {
        self.request_visible_icons(app, l);
        let px = |v: f32| (v * scale).round() as i32;
        let sep = (pal.separator.0, pal.separator.1, pal.separator.2, pal.separator.3 * 0.7);
        let accent_bg = (pal.accent.0, pal.accent.1, pal.accent.2, if dark { 0.24 } else { 0.14 });

        // 顶部工具栏
        sf.fill_rrect(&l.search_box, 8.0 * scale, if dark { rgb(0x252B36, 1.0) } else { pal.input_bg });
        sf.stroke_rrect(&l.search_box, 8.0 * scale, scale.max(1.0), sep);
        if !self.search_query().is_empty() {
            let cx = (l.search_clear.left + l.search_clear.right) as f32 * 0.5;
            let cy = (l.search_clear.top + l.search_clear.bottom) as f32 * 0.5;
            if hover == AppsHit::SearchClear {
                sf.fill_circle(cx, cy, 9.0 * scale, (pal.text.0, pal.text.1, pal.text.2, 0.09));
            }
            let a = 3.2 * scale;
            let cc = if hover == AppsHit::SearchClear { pal.text } else { pal.text_secondary };
            sf.thick_line(cx - a, cy - a, cx + a, cy + a, (1.5 * scale).max(1.0), cc);
            sf.thick_line(cx - a, cy + a, cx + a, cy - a, (1.5 * scale).max(1.0), cc);
        }
        draw_button(
            sf,
            dc,
            &l.checked_only,
            "仅看已显示",
            font_sub,
            if self.show_checked_only { BtnStyle::Primary } else { BtnStyle::Secondary },
            hover == AppsHit::CheckedOnlyToggle,
            pressed == AppsHit::CheckedOnlyToggle,
            scale,
        );
        draw_button(
            sf,
            dc,
            &l.btn_reset,
            "恢复默认勾选",
            font_sub,
            BtnStyle::Secondary,
            hover == AppsHit::ResetDefaults,
            pressed == AppsHit::ResetDefaults,
            scale,
        );

        // 左列分类卡片
        sf.fill_rrect(&l.left_pane, 10.0 * scale, pal.card);
        sf.stroke_rrect(&l.left_pane, 10.0 * scale, scale.max(1.0), sep);
        draw_text(
            dc,
            "应用分类",
            font_section,
            &RECT { left: l.left_pane.left + px(12.0), top: l.left_pane.top, right: l.left_pane.right - px(10.0), bottom: l.left_pane.top + px(38.0) },
            pal.text_secondary,
            TextAlign::Left,
            true,
            false,
        );
        // 与分组构建保持一致，优先读取启动台实时配置，避免同步前勾选状态错位
        let lp_cfg = app.launchpad.as_ref().map(|lp| &lp.settings).unwrap_or(&app.config.launchpad);
        for vi in 0..l.cat_vis {
            let ci = self.cat_scroll + vi;
            let Some(cat) = self.categories.get(ci) else { break };
            let (row, cb) = self.cat_row_rects(l, vi, scale);
            let sel = !self.show_checked_only && ci == self.selected_cat;
            let hov = matches!(hover, AppsHit::CatRow(i) | AppsHit::CatCheck(i) if i == ci);
            if sel {
                sf.fill_rrect(&row, 7.0 * scale, accent_bg);
            } else if hov {
                sf.fill_rrect(&row, 7.0 * scale, pal.card_hover);
            }
            let tx = if !cat.is_manual {
                let st = self.category_check_state(lp_cfg, cat);
                draw_checkbox(sf, &cb, st, hover == AppsHit::CatCheck(ci), pressed == AppsHit::CatCheck(ci), scale);
                cb.right + px(8.0)
            } else {
                row.left + px(10.0)
            };
            draw_text(
                dc,
                cat.name,
                font_body,
                &RECT { left: tx, top: row.top, right: row.right - px(8.0), bottom: row.bottom },
                if sel { pal.accent } else { pal.text },
                TextAlign::Left,
                true,
                false,
            );
        }
        draw_scrollbar_with_state(
            sf,
            &l.cat_track,
            self.categories.len(),
            l.cat_vis,
            self.cat_scroll,
            self.drag_sb.filter(|d| d.0 == ScrollBarKind::CatList).map(|d| d.2),
            hover == AppsHit::CatScrollBar,
            self.drag_sb.is_some_and(|d| d.0 == ScrollBarKind::CatList),
            dark,
            scale,
        );

        // 右列条目卡片
        sf.fill_rrect(&l.right_pane, 10.0 * scale, pal.card);
        sf.stroke_rrect(&l.right_pane, 10.0 * scale, scale.max(1.0), sep);
        sf.fill_rect(
            &RECT { left: l.right_pane.left + px(10.0), top: l.right_hdr.bottom, right: l.right_pane.right - px(10.0), bottom: l.right_hdr.bottom + 1 },
            sep,
        );
        let q = self.search_query().trim().to_lowercase();
        let hdr_title = if self.show_checked_only {
            "已在启动台展示"
        } else {
            self.categories.get(self.selected_cat).map(|c| c.name).unwrap_or("应用列表")
        };
        let hdr_r = if !self.show_checked_only && self.categories.get(self.selected_cat).is_some_and(|c| c.is_tree) {
            l.btn_expand_all.left - px(8.0)
        } else if !self.show_checked_only {
            l.btn_select_all.left - px(8.0)
        } else {
            l.right_hdr.right - px(12.0)
        };
        draw_text(
            dc,
            hdr_title,
            font_section,
            &RECT { left: l.right_hdr.left + px(12.0), top: l.right_hdr.top, right: hdr_r, bottom: l.right_hdr.bottom },
            pal.text,
            TextAlign::Left,
            true,
            false,
        );
        if !self.show_checked_only {
            if let Some(cat) = self.categories.get(self.selected_cat) {
                if cat.is_manual {
                    draw_button(
                        sf,
                        dc,
                        &l.btn_add_manual,
                        "+ 添加应用",
                        font_sub,
                        BtnStyle::Primary,
                        hover == AppsHit::AddManual,
                        pressed == AppsHit::AddManual,
                        scale,
                    );
                } else {
                    if cat.is_tree {
                        let exp_lbl = if self.all_tree_expanded() { "全部折叠" } else { "全部展开" };
                        draw_button(
                            sf,
                            dc,
                            &l.btn_expand_all,
                            exp_lbl,
                            font_sub,
                            BtnStyle::Secondary,
                            hover == AppsHit::ExpandAll,
                            pressed == AppsHit::ExpandAll,
                            scale,
                        );
                    }
                    let all_on = self.category_check_state(lp_cfg, cat) == CheckState::Checked;
                    draw_button(
                        sf,
                        dc,
                        &l.btn_select_all,
                        if all_on { "取消全选" } else { "全选" },
                        font_sub,
                        BtnStyle::Secondary,
                        hover == AppsHit::SelectAll,
                        pressed == AppsHit::SelectAll,
                        scale,
                    );
                }
            }
        }

        if self.tree_rows.is_empty() {
            draw_text(
                dc,
                if self.show_checked_only { "暂无已展示的应用" } else { "暂无匹配的应用条目" },
                font_body,
                &l.app_list_rc,
                pal.text_secondary,
                TextAlign::Center,
                false,
                false,
            );
        } else {
            sf.set_clip(Some(l.app_list_rc));
            let cat_opt = self.categories.get(self.selected_cat);
            for vi in 0..l.app_vis {
                let idx = self.app_scroll + vi;
                let Some(tr) = self.tree_rows.get(idx) else { break };
                match tr {
                    TreeRow::Folder { sub_idx } => {
                        let Some(g) = cat_opt.and_then(|c| c.subfolders.get(*sub_idx)) else { continue };
                        let (row, arrow, cb) = self.tree_row_rects(l, vi, false, scale);
                        let is_hov = matches!(hover, AppsHit::TreeFolderToggle(i) | AppsHit::TreeFolderCheck(i) if i == idx);
                        if is_hov {
                            sf.fill_rrect(&row, 7.0 * scale, pal.card_hover);
                        }
                        let is_open = !q.is_empty() || self.expanded_folders.contains(&g.id);
                        let acx = (arrow.left + arrow.right) as f32 * 0.5;
                        let acy = (arrow.top + arrow.bottom) as f32 * 0.5;
                        let sw = (1.5 * scale).max(1.1);
                        if is_open {
                            sf.thick_line(acx - 3.2 * scale, acy - 1.5 * scale, acx, acy + 2.0 * scale, sw, pal.text_secondary);
                            sf.thick_line(acx, acy + 2.0 * scale, acx + 3.2 * scale, acy - 1.5 * scale, sw, pal.text_secondary);
                        } else {
                            sf.thick_line(acx - 1.5 * scale, acy - 3.2 * scale, acx + 2.0 * scale, acy, sw, pal.text_secondary);
                            sf.thick_line(acx + 2.0 * scale, acy, acx - 1.5 * scale, acy + 3.2 * scale, sw, pal.text_secondary);
                        }
                        let st = self.folder_check_state(lp_cfg, g);
                        draw_checkbox(sf, &cb, st, hover == AppsHit::TreeFolderCheck(idx), pressed == AppsHit::TreeFolderCheck(idx), scale);
                        draw_text(
                            dc,
                            &g.name,
                            font_section,
                            &RECT { left: cb.right + px(10.0), top: row.top, right: row.right - px(8.0), bottom: row.bottom },
                            if st == CheckState::Unchecked { pal.text_secondary } else { pal.text },
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    TreeRow::App { sub_idx, entry_idx, indented } => {
                        let Some(g) = cat_opt.and_then(|c| c.subfolders.get(*sub_idx)) else { continue };
                        let Some(e) = g.entries.get(*entry_idx) else { continue };
                        let (row, _, cb) = self.tree_row_rects(l, vi, *indented, scale);
                        let is_hov = matches!(hover, AppsHit::TreeItem(i) | AppsHit::RemoveManual(i) if i == idx);
                        if is_hov {
                            sf.fill_rrect(&row, 7.0 * scale, pal.card_hover);
                        }
                        let mut icon_left = if *indented { cb.left } else { row.left + px(10.0) };
                        let on = catalog::is_entry_visible(e, lp_cfg);
                        if !g.is_manual {
                            let cbox = if *indented {
                                cb
                            } else {
                                let sz = px(16.0);
                                let cy = (row.top + row.bottom) / 2;
                                RECT { left: icon_left, top: cy - sz / 2, right: icon_left + sz, bottom: cy + sz / 2 }
                            };
                            draw_checkbox(sf, &cbox, if on { CheckState::Checked } else { CheckState::Unchecked }, is_hov, pressed == AppsHit::TreeItem(idx), scale);
                            icon_left = cbox.right + px(10.0);
                        }
                        let isz = 22.0 * scale;
                        let icx = icon_left as f32 + isz * 0.5;
                        let icy = (row.top + row.bottom) as f32 * 0.5;
                        if let Some(icon) = app.launchpad.as_ref().and_then(|lp| lp.cached_icon(&e.icon_key)) {
                            sf.draw_icon_lanczos(&icon, icx, icy, isz);
                        } else {
                            let h = isz * 0.5;
                            sf.fill_rrect(&RECT { left: (icx - h) as i32, top: (icy - h) as i32, right: (icx + h) as i32, bottom: (icy + h) as i32 }, 5.0 * scale, pal.control_bg);
                        }
                        let rm = self.manual_remove_rect(&row, scale);
                        let right_lim = if g.is_manual { rm.left - px(6.0) } else { row.right - px(10.0) };
                        draw_text(
                            dc,
                            &e.name,
                            font_body,
                            &RECT { left: icon_left + isz.round() as i32 + px(10.0), top: row.top, right: right_lim, bottom: row.bottom },
                            if on { pal.text } else { pal.text_secondary },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        if g.is_manual {
                            paint_remove_x(sf, rm, hover == AppsHit::RemoveManual(idx), pal.text_secondary, scale);
                        }
                    }
                    TreeRow::CheckedApp { checked_idx } => {
                        let Some(it) = self.checked_items.get(*checked_idx) else { continue };
                        let (row, _, _) = self.tree_row_rects(l, vi, false, scale);
                        let is_hov = matches!(hover, AppsHit::TreeItem(i) | AppsHit::RemoveManual(i) if i == idx);
                        if is_hov {
                            sf.fill_rrect(&row, 7.0 * scale, pal.card_hover);
                        }
                        let sz = px(16.0);
                        let cy = (row.top + row.bottom) / 2;
                        let mut icon_left = row.left + px(10.0);
                        let on = if it.is_manual {
                            sf.fill_circle(icon_left as f32 + sz as f32 * 0.5, cy as f32, 3.8 * scale, pal.accent);
                            icon_left += sz + px(10.0);
                            true
                        } else {
                            let cbox = RECT { left: icon_left, top: cy - sz / 2, right: icon_left + sz, bottom: cy + sz / 2 };
                            let vis = catalog::is_entry_visible(&it.entry, lp_cfg);
                            draw_checkbox(sf, &cbox, if vis { CheckState::Checked } else { CheckState::Unchecked }, is_hov, pressed == AppsHit::TreeItem(idx), scale);
                            icon_left = cbox.right + px(10.0);
                            vis
                        };
                        let isz = 22.0 * scale;
                        let icx = icon_left as f32 + isz * 0.5;
                        let icy = (row.top + row.bottom) as f32 * 0.5;
                        if let Some(icon) = app.launchpad.as_ref().and_then(|lp| lp.cached_icon(&it.entry.icon_key)) {
                            sf.draw_icon_lanczos(&icon, icx, icy, isz);
                        } else {
                            let h = isz * 0.5;
                            sf.fill_rrect(&RECT { left: (icx - h) as i32, top: (icy - h) as i32, right: (icx + h) as i32, bottom: (icy + h) as i32 }, 5.0 * scale, pal.control_bg);
                        }
                        let rm = self.manual_remove_rect(&row, scale);
                        let right_lim = if it.is_manual { rm.left - px(6.0) } else { row.right - px(10.0) };
                        draw_text(
                            dc,
                            &it.entry.name,
                            font_body,
                            &RECT { left: icon_left + isz.round() as i32 + px(10.0), top: row.top, right: right_lim, bottom: row.bottom },
                            if on { pal.text } else { pal.text_secondary },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        if it.is_manual {
                            paint_remove_x(sf, rm, hover == AppsHit::RemoveManual(idx), pal.text_secondary, scale);
                        }
                    }
                }
            }
            sf.set_clip(None);
        }
        draw_scrollbar_with_state(
            sf,
            &l.app_track,
            self.tree_rows.len(),
            l.app_vis,
            self.app_scroll,
            self.drag_sb.filter(|d| d.0 == ScrollBarKind::AppList).map(|d| d.2),
            hover == AppsHit::AppScrollBar,
            self.drag_sb.is_some_and(|d| d.0 == ScrollBarKind::AppList),
            dark,
            scale,
        );
    }
}

fn cat_matches(cat: &CategoryGroup, q: &str) -> bool {
    q.is_empty()
        || cat.name.to_lowercase().contains(q)
        || cat.subfolders.iter().any(|g| {
            g.name.to_lowercase().contains(q) || g.entries.iter().any(|e| e.name.to_lowercase().contains(q))
        })
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn paint_remove_x(sf: &mut Surface, r: RECT, hovered: bool, muted: Rgba, scale: f32) {
    let cx = (r.left + r.right) as f32 * 0.5;
    let cy = (r.top + r.bottom) as f32 * 0.5;
    if hovered {
        sf.fill_circle(cx, cy, 9.5 * scale, rgb(0xFEE2E2, 0.9));
    }
    let a = 3.4 * scale;
    let c = if hovered { rgb(0xDC2626, 1.0) } else { muted };
    sf.thick_line(cx - a, cy - a, cx + a, cy + a, (1.5 * scale).max(1.0), c);
    sf.thick_line(cx - a, cy + a, cx + a, cy - a, (1.5 * scale).max(1.0), c);
}

unsafe extern "system" fn search_edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    owner: usize,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 as u32 == VK_ESCAPE.0 as u32 {
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let _ = SetWindowTextW(hwnd, w!(""));
            let _ = SetFocus(HWND(owner as *mut _));
            return LRESULT(0);
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

pub fn handle_edit_ctlcolor(state: &LpAppsState, wparam: WPARAM) -> Option<LRESULT> {
    if state.edit_brush.is_invalid() {
        return None;
    }
    unsafe {
        let dc = HDC(wparam.0 as *mut _);
        let _ = SetTextColor(dc, state.edit_text_cr);
        let _ = SetBkColor(dc, state.edit_bg_cr);
    }
    Some(LRESULT(state.edit_brush.0 as isize))
}
