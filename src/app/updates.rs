//! 主窗口统一协调自动检测、WinLaunchpad 样式更新弹窗与设置「关于」页一键更新。

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use windows::Win32::UI::WindowsAndMessaging::IsWindow;

use super::App;
use crate::config::{General, Store, AUTO_UPDATE_RETRY_SECS, AUTO_UPDATE_STARTUP_DELAY_MS};
use crate::update::{self, CheckResult, UpdateBundle, WorkerEvent};

/// 只保存提醒版本，下载地址和本地安装路径始终由本次检测决定。
const UPDATE_NOTICE: &str = "update_notice.txt";
const STARTUP_DELAY: Duration = Duration::from_millis(AUTO_UPDATE_STARTUP_DELAY_MS as u64);
const RETRY_INTERVAL: Duration = Duration::from_secs(AUTO_UPDATE_RETRY_SECS);

/// 首次检查和失败重试使用固定时间，正常周期从上次完成时按当前档位计算。
enum CheckSchedule {
    At(Instant),
    AfterSuccess(Instant),
}

/// 只有自动检查的可用结果会触发居中更新弹窗。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Idle,
    AutomaticCheck,
    ManualCheck,
    Downloading,
}

pub struct UpdateState {
    /// 与临时检测结果分开，查看弹窗、下载失败或重启均不清除。
    notice_version: Option<String>,
    pub status: String,
    pub failed: bool,
    /// 下载进度，单位为万分比。
    pub progress: Option<usize>,
    pub bundle: Option<Box<UpdateBundle>>,
    /// 两个更新入口共用一次性交接，普通退出时保持为空。
    pub(super) pending_install: Option<std::path::PathBuf>,
    activity: Activity,
    worker: Option<Receiver<WorkerEvent>>,
    next_check: CheckSchedule,
    prompted_versions: HashSet<String>,
    /// 启动台遮挡或弹窗正忙时暂存最新版本，空闲后再展示。
    pending_popup: Option<UpdateBundle>,
}

impl UpdateState {
    /// 更新结果和下载进度由主窗口持有，打开或关闭设置页时均可继续更新。
    pub fn new(now: Instant) -> Self {
        Self {
            notice_version: None,
            status: "检测可用的正式版本".into(),
            failed: false,
            progress: None,
            bundle: None,
            pending_install: None,
            activity: Activity::Idle,
            worker: None,
            next_check: CheckSchedule::At(now + STARTUP_DELAY),
            prompted_versions: HashSet::new(),
            pending_popup: None,
        }
    }

    /// 以实际运行版本确认升级成功，较低的中间版本仍需保留提醒。
    pub(super) fn restore(now: Instant, store: &Store, installed: &str) -> Self {
        let mut state = Self::new(now);
        let path = store.dir.join(UPDATE_NOTICE);
        if let Ok(version) = std::fs::read_to_string(&path) {
            if update::stable_version(&version) > update::stable_version(installed) {
                state.status = format!("发现新版本 v{version}，请重新检测");
                state.notice_version = Some(version);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
        state
    }

    /// 自动检测和手动检测共用最高版本，重复检测不写盘。
    fn remember_update(&mut self, store: &Store, version: &str) {
        let known = self.notice_version.as_deref().unwrap_or(update::VERSION);
        if update::stable_version(version) > update::stable_version(known) {
            self.notice_version = Some(version.to_owned());
            crate::config::write_atomic(&store.dir.join(UPDATE_NOTICE), version.as_bytes(), false);
        }
    }

    pub fn has_update_notice(&self) -> bool {
        self.notice_version.is_some()
    }

    /// 仅登记已验签的安装包，避免退出期间提前启动更新器或留下可被清理的临时副本。
    pub fn queue_install(&mut self, setup: &std::path::Path) -> Result<(), String> {
        if !setup.is_file() {
            return Err("更新安装包不存在".into());
        }
        self.pending_install = Some(setup.to_owned());
        Ok(())
    }

    pub fn busy(&self) -> bool {
        matches!(self.activity, Activity::ManualCheck | Activity::Downloading)
    }

    /// 修改周期立即生效，其他设置的变动不会重置计时。
    fn auto_check_due(&self, general: &General, now: Instant) -> bool {
        if !general.auto_check_update || self.activity != Activity::Idle {
            return false;
        }
        let due = match self.next_check {
            CheckSchedule::At(at) => at,
            CheckSchedule::AfterSuccess(last) => last + Duration::from_secs(general.update_interval_secs()),
        };
        now >= due
    }

    fn schedule_after_check(&mut self, now: Instant, result: &CheckResult) {
        self.next_check = match result {
            CheckResult::Failed(_) => CheckSchedule::At(now + RETRY_INTERVAL),
            CheckResult::Latest(_) | CheckResult::Available(_) => CheckSchedule::AfterSuccess(now),
        };
    }

    pub fn sync_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.pending_popup = None;
        }
    }
}

impl App {
    /// 定时器接收后台检测/下载结果，并触发到期的自动更新检查。
    pub(super) fn poll_updates(&mut self) {
        self.flush_pending_update_popup();
        let mut progress = None;
        let mut result = None;
        if let Some(worker) = &self.update.worker {
            loop {
                match worker.try_recv() {
                    Ok(WorkerEvent::Progress(value)) => progress = Some(value),
                    Ok(WorkerEvent::Finished(value)) => {
                        result = Some(value);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        result = Some(CheckResult::Failed("更新线程异常退出".into()));
                        break;
                    }
                }
            }
        }
        if let Some(result) = result {
            self.update.worker = None;
            self.on_update_result(result);
        } else if let Some(progress) = progress {
            self.update.progress = Some(progress);
            self.invalidate_update_settings();
        }
        if !self.exiting
            && self
                .update
                .auto_check_due(&self.config.general, Instant::now())
        {
            self.start_update_check(Activity::AutomaticCheck);
        }
    }

    fn start_update_check(&mut self, activity: Activity) {
        self.update.activity = activity;
        match update::spawn_check() {
            Ok(worker) => self.update.worker = Some(worker),
            Err(err) => {
                self.on_update_result(CheckResult::Failed(format!("启动更新检测线程失败：{err}")))
            }
        }
    }

    /// 打开 WinLaunchpad 样式居中更新弹窗，立即检测或管理已发现更新。
    pub fn open_update_check_dialog(&mut self) {
        update::dialog::open_check(self);
    }

    /// 供「设置 → 关于」触发检测或一键更新。
    pub fn request_update(&mut self) {
        if self.update.busy() {
            return;
        }
        self.update.pending_popup = None;
        if self.update.bundle.is_some() {
            self.start_available_update();
        } else if self.update.activity == Activity::AutomaticCheck {
            self.update.activity = Activity::ManualCheck;
            self.show_update_status("正在检测新版本", false);
        } else {
            self.show_update_status("正在检测新版本", false);
            self.start_update_check(Activity::ManualCheck);
        }
    }

    pub fn clear_pending_update_popup(&mut self) {
        self.update.pending_popup = None;
    }

    pub fn mark_update_shown(&mut self, version: String) {
        self.update.pending_popup = None;
        self.update.prompted_versions.insert(version);
    }

    pub fn sync_manual_update_result(&mut self, bundle: Option<UpdateBundle>) {
        self.update.next_check = CheckSchedule::AfterSuccess(Instant::now());
        match bundle {
            Some(b) => {
                self.update.remember_update(&self.store, &b.version);
                self.update.prompted_versions.insert(b.version.clone());
                self.show_update_status(
                    &format!("发现新版本 v{} · {}", b.version, b.channel.name()),
                    false,
                );
                self.update.bundle = Some(Box::new(b));
            }
            None => {
                self.update.bundle = None;
                self.show_no_update_result();
            }
        }
    }

    /// 已有弹窗直接刷新内容，启动台遮罩只阻止新建窗口。
    pub(super) fn flush_pending_update_popup(&mut self) {
        if self.exiting || self.update.pending_popup.is_none() {
            return;
        }
        if !self.config.general.auto_check_update {
            self.update.pending_popup = None;
            return;
        }
        if unsafe { !self.update_hwnd.is_invalid() && IsWindow(self.update_hwnd).as_bool() } {
            update::dialog::refresh_pending(self.update_hwnd);
        } else if !self.launchpad_visible() {
            if let Some(bundle) = self.update.pending_popup.take() {
                if !update::dialog::open(self, bundle) {
                    self.update.next_check = CheckSchedule::At(Instant::now() + RETRY_INTERVAL);
                }
            }
        }
    }

    /// 弹窗确认空闲后再取走结果，避免丢失下载期间发现的新版。
    pub(crate) fn take_pending_update_popup(&mut self) -> Option<UpdateBundle> {
        self.update.pending_popup.take()
    }

    fn start_available_update(&mut self) {
        self.update.worker = None;
        self.update.activity = Activity::Idle;
        self.update.next_check = CheckSchedule::AfterSuccess(Instant::now());
        self.install_available_update();
    }

    fn install_available_update(&mut self) {
        let Some(bundle) = self.update.bundle.as_deref() else {
            return;
        };
        if let Some(path) = bundle.local_path.clone() {
            match self.update.queue_install(&path) {
                Ok(()) => self.quit(),
                Err(err) => {
                    crate::log::log(&format!("启动更新失败：{err}"));
                    self.show_update_status("更新启动失败，可稍后重试", true);
                }
            }
            return;
        }
        let bundle = bundle.clone();
        self.update.activity = Activity::Downloading;
        self.show_update_status("正在下载并验证签名", false);
        match update::spawn_download(bundle) {
            Ok(worker) => self.update.worker = Some(worker),
            Err(err) => {
                self.on_update_result(CheckResult::Failed(format!("启动下载线程失败：{err}")))
            }
        }
    }

    fn on_update_result(&mut self, result: CheckResult) {
        let activity = std::mem::replace(&mut self.update.activity, Activity::Idle);
        match activity {
            Activity::AutomaticCheck | Activity::ManualCheck => {
                self.finish_update_check(activity == Activity::AutomaticCheck, result);
            }
            Activity::Downloading => match result {
                CheckResult::Available(bundle) => {
                    self.update.bundle = Some(bundle);
                    self.show_update_status("正在安装更新并重启", false);
                    self.install_available_update();
                }
                CheckResult::Failed(err) => {
                    crate::log::log(&format!("下载更新失败：{err}"));
                    self.show_update_status("下载失败，可稍后重试", true);
                }
                CheckResult::Latest(_) => {}
            },
            Activity::Idle => {}
        }
    }

    /// 测试直接注入后台检测结果，避免访问真实发布渠道。
    #[cfg(test)]
    pub(crate) fn simulate_auto_update(&mut self, bundle: UpdateBundle) {
        self.finish_update_check(true, CheckResult::Available(Box::new(bundle)));
    }

    fn finish_update_check(&mut self, automatic: bool, result: CheckResult) {
        if automatic && !self.config.general.auto_check_update {
            return;
        }
        self.update.schedule_after_check(Instant::now(), &result);
        match result {
            CheckResult::Available(bundle) => {
                // 镜像同步可能滞后，不能用较旧的检测结果覆盖已发现的新版。
                if automatic && self.update.bundle.as_ref().is_some_and(|current| {
                    update::stable_version(&current.version) > update::stable_version(&bundle.version)
                }) {
                    return;
                }
                self.update.remember_update(&self.store, &bundle.version);
                let version = bundle.version.clone();
                self.show_update_status(
                    &format!("发现新版本 v{version} · {}", bundle.channel.name()),
                    false,
                );
                if automatic {
                    crate::log::log(&format!("自动检测更新：发现 v{version}"));
                }
                if automatic && !self.update.prompted_versions.contains(&version) {
                    self.update.pending_popup = Some((*bundle).clone());
                    self.flush_pending_update_popup();
                }
                self.update.bundle = Some(bundle);
            }
            CheckResult::Latest(_) => {
                self.update.bundle = None;
                self.update.pending_popup = None;
                self.show_no_update_result();
                if automatic {
                    crate::log::log("自动检测更新：当前已是最新版本");
                }
            }
            CheckResult::Failed(err) => {
                crate::log::log(&format!("检查更新失败：{err}"));
                if !automatic {
                    self.show_update_status("检测失败，请检查网络后重试", true);
                }
            }
        }
    }

    /// 渠道暂时查不到曾发现的版本时，避免「已是最新」与未升级红点矛盾。
    fn show_no_update_result(&mut self) {
        if let Some(version) = &self.update.notice_version {
            self.show_update_status(&format!("本次未检测到 v{version}，请稍后重试"), false);
        } else {
            self.show_update_status("当前已是最新版本", false);
        }
    }

    fn show_update_status(&mut self, status: &str, failed: bool) {
        self.update.status = status.into();
        self.update.progress = None;
        self.update.failed = failed;
        self.invalidate_update_settings();
    }

    fn invalidate_update_settings(&self) {
        if let Some(settings) = &self.settings {
            settings.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_notice_survives_restart_until_target_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_owned());
        let now = Instant::now();
        let mut state = UpdateState::new(now);
        state.remember_update(&store, "99.0.10");
        state.remember_update(&store, "99.0.9");
        state.sync_enabled(false);
        assert!(state.has_update_notice());
        assert!(UpdateState::restore(now, &store, "99.0.9").has_update_notice());
        assert!(!UpdateState::restore(now, &store, "99.0.10").has_update_notice());
        assert!(!store.dir.join(UPDATE_NOTICE).exists());
    }

    #[test]
    fn install_is_deferred_until_shutdown_and_consumed_once() {
        let mut state = UpdateState::new(Instant::now());
        let dir = tempfile::tempdir().unwrap();
        let setup = dir.path().join("测试更新包.exe");
        assert!(state.queue_install(&setup).is_err());
        assert!(state.pending_install.is_none());
        // 空文件无法执行，登记阶段只保留路径，关闭自动检测也不能丢失交接。
        std::fs::write(&setup, []).unwrap();
        state.queue_install(&setup).unwrap();
        state.sync_enabled(false);
        assert_eq!(state.pending_install.take(), Some(setup));
        assert!(state.pending_install.is_none());
    }

    #[test]
    fn failed_check_retries_early_and_success_restores_normal_interval() {
        let general = General::default();
        let disabled = General { auto_check_update: false, ..general.clone() };
        let now = Instant::now();
        let mut state = UpdateState::new(now);
        let retry = now + Duration::from_secs(300);
        state.schedule_after_check(now, &CheckResult::Failed("网络不可用".into()));
        assert!(!state.auto_check_due(&general, retry - Duration::from_secs(1)));
        assert!(!state.auto_check_due(&disabled, retry));
        assert!(state.auto_check_due(&general, retry));
        state.schedule_after_check(retry, &CheckResult::Latest(crate::update::Channel::GitHub));
        assert!(!state.auto_check_due(&general, retry + RETRY_INTERVAL));
        let regular = retry + Duration::from_secs(10 * 60);
        assert!(!state.auto_check_due(&general, regular - Duration::from_secs(1)));
        assert!(state.auto_check_due(&general, regular));
        // 切换长短周期后，仍以最近一次检测完成时间为基准。
        let mut changed = general;
        changed.auto_update_interval_secs = 86400;
        assert!(!state.auto_check_due(&changed, regular));
        assert!(state.auto_check_due(&changed, retry + Duration::from_secs(86400)));
        changed.auto_update_interval_secs = 300;
        assert!(state.auto_check_due(&changed, retry + Duration::from_secs(300)));
    }

    #[test]
    fn automatic_check_waits_for_startup_and_suspends_while_busy_or_disabled() {
        let general = General::default();
        let disabled = General { auto_check_update: false, ..general.clone() };
        let now = Instant::now();
        let mut state = UpdateState::new(now);
        let first_check = now + STARTUP_DELAY;
        assert!(!state.auto_check_due(&general, first_check - Duration::from_secs(1)));
        assert!(!state.auto_check_due(&disabled, first_check));
        assert!(state.auto_check_due(&general, first_check));
        for activity in [
            Activity::AutomaticCheck,
            Activity::ManualCheck,
            Activity::Downloading,
        ] {
            state.activity = activity;
            assert!(!state.auto_check_due(&general, first_check));
        }
    }
}
