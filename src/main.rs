//! CLI 参数解析与角色分发：主进程 / guard / worker / updater / 命令转发。
//!
//! 单一可执行文件通过子命令切换运行模式：
//! - 守护进程：`--guard --parent-pid <pid> [--hotkey <spec>]`
//! - 重启等待：`--restart-wait --parent-pid <pid> [--guard-pid <pid>]`
//! - 提权/降权切换：`--enable-admin-mode` / `--disable-admin-mode` + `--wait-pid <pid>`
//! - 短时子进程：`--worker-dock-icons` / `--worker-lp-scan` / `--worker-lp-icons` / `--worker-lp-wallpaper`
//! - 恢复任务栏：`--restore-taskbar`
//! - 原生更新协调：`--apply-update --parent-pid <pid> --setup <path> --target <exe>`

#![cfg(windows)]
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod attention;
mod changelog;
mod config;
mod dock;
mod guard;
mod hotkey;
mod launchpad;
mod log;
mod menu;
mod menu_icon;
mod monitor;
mod pinyin;
mod remote;
mod remote_apps;
mod settings;
mod startup;
mod system_pins;
mod taskbar;
mod topbar;
mod touchpad;
mod tray;
mod ui;
mod update;
mod win32;

use std::path::Path;

use windows::Win32::Foundation::HWND;

use app::{
    forward, IPC_ADD_APP, IPC_RESTORE_TASKBAR, IPC_SETTINGS, IPC_SETTINGS_GESTURES,
    IPC_SETTINGS_LAUNCHPAD, IPC_SHOW_LAUNCHPAD, IPC_TOGGLE_DOCK, IPC_TOGGLE_LAUNCHPAD,
    IPC_TOGGLE_TOPBAR,
};

fn arg_value(args: &[String], key: &str) -> Option<String> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has(args: &[String], key: &str) -> bool {
    args.iter().any(|a| a == key)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = dispatch(&args);
    std::process::exit(code);
}

fn dispatch(args: &[String]) -> i32 {
    // 守护进程（任务栏保护保险丝）
    if has(args, "--guard") {
        let Some(pid) = arg_value(args, "--parent-pid").and_then(|v| v.parse::<u32>().ok()) else {
            return 2;
        };
        let hotkey = arg_value(args, "--hotkey").and_then(|s| hotkey::parse(&s));
        return guard::run(pid, hotkey);
    }

    // 重启等待：等待旧主进程与旧守护进程彻底退出后再启动新实例，避免单实例锁与恢复记录竞态
    if has(args, "--restart-wait") {
        let Some(parent) = arg_value(args, "--parent-pid").and_then(|v| v.parse::<u32>().ok()) else {
            return 2;
        };
        if !win32::wait_process(parent, std::time::Duration::from_secs(15)) {
            log::init(&win32::data_dir(), "restart");
            log::log(&format!("--restart-wait 等待旧主进程({parent})退出超时"));
            return 1;
        }
        if let Some(guard_pid) = arg_value(args, "--guard-pid")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&p| p != 0)
        {
            let _ = win32::wait_process(guard_pid, std::time::Duration::from_secs(5));
        }
        return app::run(app::StartupLaunch {
            initial_settings: has(args, "--settings").then_some(settings::Page::General),
            ..Default::default()
        });
    }

    // 短时隔离工作进程
    if let Some(req) = arg_value(args, "--worker-dock-icons") {
        dock::icons::worker_extract_from_file(Path::new(&req));
        return 0;
    }
    if let Some(out) = arg_value(args, "--worker-lp-scan") {
        let _ = launchpad::catalog::worker_scan_to_file(Path::new(&out));
        return 0;
    }
    if let Some(req) = arg_value(args, "--worker-lp-icons") {
        launchpad::icons::worker_extract_from_file(Path::new(&req));
        return 0;
    }
    if let Some(out) = arg_value(args, "--worker-lp-wallpaper") {
        let _ = launchpad::wallpaper::worker_build_cache(Path::new(&out));
        return 0;
    }

    // 独立紧急恢复：清理残留状态并还原 Windows 任务栏，同时通知运行中的主实例暂停隐藏
    if has(args, "--restore-taskbar") {
        log::init(&win32::data_dir(), "restore");
        let store = config::Store::open();
        match app::find_main_window() {
            Some(hwnd) if !hwnd.0.is_null() && forward(hwnd, IPC_RESTORE_TASKBAR) => {}
            _ => {
                if let Err(e) = taskbar::standalone_restore(&store) {
                    log::log(&format!("--restore-taskbar 失败: {e}"));
                    return 1;
                }
            }
        }
        return 0;
    }

    // 安装器钩子与原生更新协调器
    if has(args, "--installer-refresh-startup") {
        log::init(&win32::data_dir(), "installer");
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        return match startup::refresh_existing_shortcut() {
            Ok(()) => 0,
            Err(e) => {
                log::log(&format!("--installer-refresh-startup 失败: {e}"));
                1
            }
        };
    }
    if has(args, "--installer-remove-startup") {
        log::init(&win32::data_dir(), "installer");
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        return match startup::remove_current_shortcut() {
            Ok(()) => 0,
            Err(e) => {
                log::log(&format!("--installer-remove-startup 失败: {e}"));
                1
            }
        };
    }
    if has(args, "--apply-update") {
        let Some(parent) = arg_value(args, "--parent-pid").and_then(|v| v.parse::<u32>().ok()) else {
            return 2;
        };
        let Some(setup) = arg_value(args, "--setup") else {
            return 2;
        };
        let Some(target) = arg_value(args, "--target") else {
            return 2;
        };
        return update::apply::run(parent, Path::new(&setup), Path::new(&target));
    }

    // 提权/降权切换等待：先等待旧主进程完全释放锁并恢复任务栏
    let wait_pid = arg_value(args, "--wait-pid").and_then(|v| v.parse::<u32>().ok());
    if let Some(pid) = wait_pid {
        win32::wait_for_process_exit(pid, 15_000);
    }

    let background = has(args, "--background");
    let enable_admin_mode = has(args, "--enable-admin-mode");
    let disable_admin_mode = has(args, "--disable-admin-mode");
    let open_settings_general = has(args, "--settings");
    let open_settings_launchpad = has(args, "--settings-launchpad");
    let open_settings_gestures = has(args, "--settings-gestures");
    let open_add = has(args, "--add");
    let toggle_lp = has(args, "--toggle") || has(args, "--toggle-launchpad");
    let show_lp = has(args, "--show");
    let toggle_dock = has(args, "--toggle-dock");
    let toggle_topbar = has(args, "--toggle-topbar");

    // 已有运行实例时直接转发命令
    if wait_pid.is_none() && !enable_admin_mode && !disable_admin_mode {
        if let Some(other) = app::find_main_window().filter(|h: &HWND| !h.0.is_null()) {
            let cmd = if open_settings_gestures {
                Some(IPC_SETTINGS_GESTURES)
            } else if open_settings_launchpad {
                Some(IPC_SETTINGS_LAUNCHPAD)
            } else if open_settings_general {
                Some(IPC_SETTINGS)
            } else if open_add {
                Some(IPC_ADD_APP)
            } else if toggle_lp {
                Some(IPC_TOGGLE_LAUNCHPAD)
            } else if show_lp {
                Some(IPC_SHOW_LAUNCHPAD)
            } else if toggle_dock {
                Some(IPC_TOGGLE_DOCK)
            } else if toggle_topbar {
                Some(IPC_TOGGLE_TOPBAR)
            } else if !background {
                Some(IPC_SETTINGS)
            } else {
                None
            };
            if let Some(c) = cmd {
                if forward(other, c) {
                    return 0;
                }
            } else {
                return 0;
            }
        }
    }

    // 提权/降权完成交接时先同步持久化配置与启动项，避免重启后再重复拉起 UAC
    let store = config::Store::open();
    if enable_admin_mode && win32::is_process_elevated() {
        let mut cfg = store.load_config();
        cfg.general.elevate_for_admin_windows = true;
        let _ = store.save_config(&cfg);
        if startup::state() == startup::StartupState::Enabled {
            let _ = startup::set_enabled_with_elevation(true, true);
        }
    } else if disable_admin_mode && !win32::is_process_elevated() {
        let mut cfg = store.load_config();
        cfg.general.elevate_for_admin_windows = false;
        let _ = store.save_config(&cfg);
        if startup::state() == startup::StartupState::Enabled {
            let _ = startup::set_enabled_with_elevation(true, false);
        }
    } else if !background
        && wait_pid.is_none()
        && !win32::is_process_elevated()
        && store.load_config().general.elevate_for_admin_windows
    {
        // 交互冷启动且用户开启了管理员模式时，自动申请提权重启以兼容管理员窗口手势
        let mut fwd = Vec::new();
        if open_settings_gestures {
            fwd.push("--settings-gestures".to_string());
        } else if open_settings_launchpad {
            fwd.push("--settings-launchpad".to_string());
        } else if open_settings_general {
            fwd.push("--settings".to_string());
        } else if open_add {
            fwd.push("--add".to_string());
        } else if toggle_lp {
            fwd.push("--toggle".to_string());
        } else if show_lp {
            fwd.push("--show".to_string());
        } else if toggle_dock {
            fwd.push("--toggle-dock".to_string());
        } else if toggle_topbar {
            fwd.push("--toggle-topbar".to_string());
        }
        fwd.push(format!("--wait-pid {}", std::process::id()));
        if win32::relaunch_elevated(&fwd.join(" ")).is_ok() {
            return 0;
        }
    }

    let initial_settings = if open_settings_gestures {
        Some(settings::Page::Gestures)
    } else if open_settings_launchpad {
        Some(settings::Page::Launchpad)
    } else if open_settings_general {
        Some(settings::Page::General)
    } else {
        None
    };

    app::run(app::StartupLaunch {
        initial_settings,
        show_launchpad: show_lp || toggle_lp,
        open_add,
    })
}
