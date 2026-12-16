//! 启动时只读 Windows 固定项。系统快照随本地列表原子保存，不随拖动或取消固定更新。
use crate::config::{DockItem, DockItems, TopbarCfg};
use crate::dock::items;
use crate::topbar::tray_registry;
use crate::win32::{fnv1a64, read_lnk};
use std::path::{Path, PathBuf};
use windows::core::w;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;

/// 仅首次或共有项相对顺序改变时重排共有槽位。单纯增删时保留用户自己的顺序。
fn merge<T: Clone>(
    local: &mut Vec<T>,
    snapshot: &mut Option<Vec<String>>,
    system: Vec<T>,
    key: impl Fn(&T) -> String,
) -> bool {
    let now: Vec<_> = system.iter().map(&key).collect();
    if snapshot.as_ref() == Some(&now) {
        return false;
    }
    let old = snapshot.as_deref().unwrap_or_default();
    let reorder = snapshot.is_none()
        || old
            .iter()
            .filter(|k| now.contains(k))
            .ne(now.iter().filter(|k| old.contains(k)));
    let mut rows: Vec<_> = local
        .drain(..)
        .map(|item| (key(&item), item))
        .filter(|(k, _)| !old.contains(k) || now.contains(k))
        .collect();
    for (i, item) in system.into_iter().enumerate() {
        let k = &now[i];
        // 原来就在系统中、但用户已从本地移除的项不能重新补回。
        if old.contains(k) || rows.iter().any(|r| &r.0 == k) {
            continue;
        }
        let at = if reorder {
            rows.len()
        } else {
            // 优先紧跟最近仍在本地的前项，首项则放在下一个共有项之前。
            now[..i]
                .iter()
                .rev()
                .find_map(|p| rows.iter().position(|r| &r.0 == p).map(|j| j + 1))
                .or_else(|| {
                    now[i + 1..]
                        .iter()
                        .find_map(|p| rows.iter().position(|r| &r.0 == p))
                })
                .unwrap_or(rows.len())
        };
        rows.insert(at, (k.clone(), item));
    }
    if reorder {
        let slots: Vec<_> = now
            .iter()
            .filter_map(|k| rows.iter().position(|r| &r.0 == k))
            .collect();
        let ordered: Vec<_> = slots.iter().map(|&i| rows[i].clone()).collect();
        let mut positions = slots;
        positions.sort_unstable();
        for (i, row) in positions.into_iter().zip(ordered) {
            rows[i] = row;
        }
    }
    local.extend(rows.into_iter().map(|(_, item)| item));
    *snapshot = Some(now);
    true
}

pub fn sync_tray(bar: &mut TopbarCfg) -> bool {
    tray_registry::promoted_keys().is_some_and(|pins| {
        merge(
            &mut bar.pinned_tray_keys,
            &mut bar.system_tray_snapshot,
            pins,
            String::clone,
        )
    })
}

/// 同一程序的不同启动参数可能对应不同配置文件。快照只存摘要。
fn app_key(item: &DockItem) -> String {
    if item.kind == "uwp" {
        return format!("uwp:{}", item.aumid.to_lowercase());
    }
    if item.kind != "app" {
        return format!("{}:{}", item.kind, item.id);
    }
    let path = Path::new(&item.target);
    let link = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
        .then(|| read_lnk(path))
        .flatten()
        .filter(|l| !l.target.is_empty());
    let (target, args) = link
        .as_ref()
        .map_or((&item.target, &item.args), |l| (&l.target, &l.args));
    let exe = crate::taskbar::canonical_exe_lower(target);
    // 任务栏来源标记不代表另一个应用。非默认浏览器配置仍须独立匹配。
    let args = args
        .strip_suffix(" --source-shortcut-location=taskbar")
        .unwrap_or(args);
    let args = match args {
        "--scene=taskbarpins"
        | "--source-shortcut-location=taskbar"
        | "--profile-directory=Default" => "",
        other => other,
    };
    format!("{:016x}", fnv1a64(format!("{exe}\0{args}").as_bytes()))
}

/// Taskband 是 Explorer 私有格式。只接受完整的标记、长度、数据和结束符，
/// 不把缺失、截断或未知结构解释为一次取消全部固定。
fn records(mut bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut result = Vec::new();
    while bytes != [0xff] {
        if bytes.first() != Some(&0) || result.len() >= 512 {
            return None;
        }
        let len = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
        if len < 2 {
            return None;
        }
        result.push(bytes.get(5..5 + len)?);
        bytes = &bytes[5 + len..];
    }
    Some(result)
}

fn contains_wide(record: &[u8], value: &str) -> bool {
    let bytes: Vec<_> = crate::win32::wide(value)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    record.windows(bytes.len()).any(|s| s == bytes)
}

/// 商店应用可能没有快捷方式。只接收由本机 AppsFolder 再次确认的包应用标识。
fn packaged_pin(record: &[u8]) -> Option<DockItem> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    for offset in 0..2 {
        let words: Vec<_> = record[offset..]
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        for part in words.split(|&c| {
            c > 127 || !(c as u8).is_ascii_alphanumeric() && !b"._-!".contains(&(c as u8))
        }) {
            if part.len() > 128 || !part.contains(&(b'!' as u16)) || !part.contains(&(b'_' as u16))
            {
                continue;
            }
            let id = String::from_utf16(part).ok()?;
            let path = crate::win32::wide(format!(r"shell:AppsFolder\{id}"));
            let Ok(shell) = (unsafe {
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None)
            }) else {
                continue;
            };
            let label = crate::win32::take_pwstr(unsafe {
                shell.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?
            });
            let mut item = items::new_item("uwp", &id, &label);
            item.aumid = id;
            return Some(item);
        }
    }
    None
}

/// 只从真实固定目录匹配 UTF-16 文件名，绝不将注册表内的任意路径当启动目标。
fn taskbar_pins() -> Option<Vec<DockItem>> {
    let bytes = tray_registry::binary(
        HKEY_CURRENT_USER,
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband"),
        w!("Favorites"),
        1024 * 1024,
    )?;
    let records = records(&bytes)?;
    if records.is_empty() {
        return Some(Vec::new());
    }
    let dir = PathBuf::from(std::env::var_os("APPDATA")?)
        .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let mut links = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            let name: Vec<u8> = crate::win32::wide(path.file_name()?.to_str()?)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            links.push((name, path));
        }
    }
    // 防止短文件名误匹配长文件名的后缀。
    links.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let mut pins = Vec::new();
    for record in records {
        let Some((_, path)) = links
            .iter()
            .find(|(name, _)| record.windows(name.len()).any(|s| s == name))
        else {
            if let Some(item) = packaged_pin(record) {
                pins.push(item);
                continue;
            }
            // 缺失快捷方式时保留上次快照，纯 Shell 项没有可复用的 .lnk。
            if record.windows(8).any(|s| s == b".\0l\0n\0k\0") {
                return None;
            }
            continue;
        };
        // 资源管理器的系统快捷方式可能只有 Shell 标识，GetPath 返回空。
        if contains_wide(record, "Microsoft.Windows.Explorer") {
            let target = PathBuf::from(std::env::var_os("WINDIR")?).join("explorer.exe");
            pins.push(items::new_item(
                "app",
                target.to_str()?,
                crate::win32::FILE_MANAGER_NAME,
            ));
            continue;
        }
        let info = read_lnk(path)?;
        if info.target.is_empty() {
            return None;
        }
        // 系统取消固定时会删除原快捷方式，Dock 只保存解析后的启动目标和参数。
        let mut item = items::new_item("app", &info.target, path.file_stem()?.to_str()?);
        item.args = info.args;
        let key = app_key(&item);
        if !item.args.is_empty() {
            item.id = key.clone();
        }
        pins.push(item);
    }
    let mut seen = std::collections::HashSet::new();
    pins.retain(|item| seen.insert(app_key(item)));
    if pins.is_empty() {
        return None;
    }
    Some(pins)
}

pub fn sync_dock(dock: &mut DockItems) -> bool {
    let Some(system) = taskbar_pins() else {
        return false;
    };
    let mut ordered: Vec<_> = dock.sorted().into_iter().cloned().collect();
    if !merge(&mut ordered, &mut dock.taskbar_snapshot, system, app_key) {
        return false;
    }
    for (i, item) in ordered.iter_mut().enumerate() {
        item.order = i as u32;
    }
    dock.items = ordered;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(s: &str) -> Vec<String> {
        s.chars().map(|c| c.to_string()).collect()
    }

    #[test]
    fn first_merge_then_preserve_local_edits_across_restarts() {
        let mut pins = keys("bxa");
        let mut snapshot = None;
        assert!(merge(&mut pins, &mut snapshot, keys("abc"), String::clone));
        assert_eq!(pins, keys("axbc"));
        pins = keys("cxay");
        for _ in 0..3 {
            assert!(!merge(&mut pins, &mut snapshot, keys("abc"), String::clone));
            assert_eq!(pins, keys("cxay"));
        }
        assert!(merge(&mut pins, &mut snapshot, keys("abdc"), String::clone));
        assert_eq!(pins, keys("cxady"));
        assert!(merge(&mut pins, &mut snapshot, keys("dcba"), String::clone));
        assert_eq!(pins, keys("dxcay"));
        assert!(merge(&mut pins, &mut snapshot, keys("ba"), String::clone));
        assert_eq!(pins, keys("xay"));
        assert!(merge(&mut pins, &mut snapshot, vec![], String::clone));
        assert_eq!(pins, keys("xy"));
    }

    #[test]
    fn malformed_records_are_not_an_empty_taskbar() {
        for bad in [
            &[][..],
            &[0, 2, 0, 0, 0, 1],
            &[0, 2, 0, 0, 0, 1, 2],
            &[1, 2, 0, 0, 0, 1, 2, 255],
        ] {
            assert!(records(bad).is_none());
        }
        assert!(records(&[255]).unwrap().is_empty());
        assert_eq!(
            records(&[0, 2, 0, 0, 0, 1, 2, 255]).unwrap(),
            vec![&[1, 2][..]]
        );
    }

    #[test]
    fn browser_is_not_a_default_pin() {
        assert!(items::seed_items().items.iter().all(|it| {
            let path = it.target.to_lowercase();
            !path.ends_with("msedge.exe") && !path.ends_with("chrome.exe")
        }));
    }

    #[test]
    fn taskbar_source_flags_do_not_duplicate_existing_pins() {
        let mut item = items::new_item("app", "browser.exe", "浏览器");
        let plain = app_key(&item);
        for args in [
            "--scene=taskbarpins",
            "--profile-directory=Default --source-shortcut-location=taskbar",
        ] {
            item.args = args.into();
            assert_eq!(app_key(&item), plain);
        }
        item.args = "--profile-directory=Work --source-shortcut-location=taskbar".into();
        assert_ne!(app_key(&item), plain);
    }

    #[test]
    fn keep_custom_icons_and_distinct_arguments() {
        let mut a = items::new_item("app", "A.exe", "自定义");
        a.custom_icon = "icon.ico".into();
        let mut local = vec![a];
        let plain = items::new_item("app", "a.exe", "A");
        let mut profile = plain.clone();
        profile.args = "--profile=2".into();
        assert!(merge(&mut local, &mut None, vec![plain, profile], app_key));
        assert_eq!(local.len(), 2);
        assert_eq!(local[0].label, "自定义");
        assert_eq!(local[0].custom_icon, "icon.ico");
    }

    #[test]
    #[ignore = "需要本机 Windows 任务栏和通知区域已初始化"]
    fn live_read_only_restart() {
        let mut dock = items::seed_items();
        assert!(sync_dock(&mut dock));
        eprintln!(
            "任务栏 {:?}",
            dock.items.iter().map(|p| &p.label).collect::<Vec<_>>()
        );
        let mut bar = TopbarCfg::default();
        assert!(sync_tray(&mut bar));
        eprintln!("常显托盘 {:?}", bar.pinned_tray_keys);
        dock.items.clear();
        bar.pinned_tray_keys.clear();
        let mut dock: DockItems =
            serde_json::from_slice(&serde_json::to_vec(&dock).unwrap()).unwrap();
        let mut bar: TopbarCfg =
            serde_json::from_slice(&serde_json::to_vec(&bar).unwrap()).unwrap();
        assert!(!sync_dock(&mut dock));
        assert!(!sync_tray(&mut bar));
        assert!(dock.items.is_empty() && bar.pinned_tray_keys.is_empty());
    }
}
