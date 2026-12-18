//! 在后台按前台输入目标和 TSF 档案采集中英文模式，避免跨窗口复用状态。

use super::*;
use crate::topbar::tray_popup::{input_idle_for, last_input_tick};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

/// 微软拼音和微信输入法可以共用同一个 HKL，不能用语言 ID 区分。
const WETYPE: GUID = GUID::from_u128(0x86598fb9_66a2_463e_b9c2_aeb906d477ad);
const PINYIN: GUID = GUID::from_u128(0x81d4e9c9_1d3b_41bc_9e6c_4b40bf79e35e);

/// 焦点控件变化也可能改变模式，例如同一窗口中的正文和密码框。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
    window: isize,
    focus: isize,
    thread: u32,
}

impl Target {
    pub(super) fn new(window: HWND, focus: HWND, thread: u32) -> Self {
        Self {
            window: window.0 as isize,
            focus: focus.0 as isize,
            thread,
        }
    }

    pub(super) fn current() -> Self {
        let window = unsafe { GetForegroundWindow() };
        let (focus, thread, _) = resolve_ime_target(window);
        Self::new(window, focus, thread)
    }
}

/// 仅在有明确第三方档案且系统没有暴露模式文字时使用兼容读取。
/// 微信由 OpenStatus 表示中英文，切到英文后 ConversionMode 仍可能是 0x401。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    Open,
    Conversion,
}

fn fallback(profile: Option<ActiveTipCache>, name: &str) -> Option<Probe> {
    let tip = profile.filter(|p| p.is_tip && is_chinese_lang(p.langid))?;
    if tip.clsid == PINYIN || tip.clsid == GUID::zeroed() {
        return None;
    }
    if tip.clsid == WETYPE {
        return Some(Probe::Open);
    }
    // 其他厂商只在任务栏明确标明已知的第三方中文输入法时启用兼容路径。
    let lower = name.to_lowercase();
    [
        "搜狗",
        "百度输入法",
        "讯飞",
        "sogou",
        "baidu ime",
        "iflytek",
    ]
    .iter()
    .any(|vendor| lower.contains(vendor))
    .then_some(Probe::Conversion)
}

/// 仅保存当前目标的一条记录。输入暂停后按最后输入时间去重，不在每轮刷新时访问 IME。
#[derive(Default)]
pub(super) struct Sampler {
    scope: Option<(Target, Option<ActiveTipCache>, String)>,
    checked_input: Option<u32>,
    confirmed: Option<(UiaImeMode, Instant)>,
}

impl Sampler {
    /// 只在同一目标短暂缺失指示器时使用上次结果，回退本身不能延长有效期。
    fn recent(&self) -> UiaImeMode {
        self.confirmed
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
            .map_or(UiaImeMode::Unknown, |(mode, _)| mode)
    }

    pub(super) fn update(&mut self, target: Target, snap: &mut UiaImeSnapshot) {
        let profile = snap.session_profile;
        // TSF 不可用时仍用任务栏档案名区分同语言输入法。
        let name = if profile.is_none() {
            snap.raw.switcher_name.clone()
        } else {
            String::new()
        };
        let scope = (target, profile, name);
        if self.scope.as_ref() != Some(&scope) {
            *self = Self {
                scope: Some(scope),
                ..Default::default()
            };
        }
        snap.target = Some(target);
        if snap.mode == UiaImeMode::Disabled {
            self.confirmed = None;
            self.checked_input = None;
            return;
        }
        let probe = fallback(profile, &snap.raw.switcher_name);
        // 档案切换时任务栏文字会滞后一帧，不能将微软拼音的中英文标记记到微信名下。
        if probe == Some(Probe::Open)
            && (snap.raw.switcher_name.contains("微软拼音")
                || snap
                    .raw
                    .switcher_name
                    .to_ascii_lowercase()
                    .contains("microsoft pinyin"))
        {
            snap.mode = UiaImeMode::Unknown;
        }
        if snap.mode != UiaImeMode::Unknown {
            self.confirmed = Some((snap.mode, Instant::now()));
            self.checked_input = None;
            return;
        }
        // 使用缓存时保留原确认时间，避免覆盖用户刚从面板发起的切换。
        snap.updated_at = self.confirmed.map(|(_, at)| at);
        snap.mode = self.recent();
        let Some(probe) = probe else { return };
        let Some(tick) = last_input_tick() else {
            return;
        };
        if self.checked_input.is_some() {
            // 没有新输入时，已核实的第三方状态不需要重复查询。
            if let Some((mode, _)) = self.confirmed {
                snap.mode = mode;
            }
            if self.checked_input == Some(tick) {
                return;
            }
        }
        // 连续打字期间不发消息，等按键和输入法内部切换完成后再读取。
        if !input_idle_for(100) || target.focus == 0 || target != Target::current() {
            return;
        }
        let window = HWND(target.window as *mut _);
        if is_non_text_window(window) || read_session_profile() != profile {
            return;
        }
        let ime = default_ime_wnd(HWND(target.focus as *mut _), window);
        self.checked_input = Some(tick);
        let open = send_ime_control(ime, IMC_GETOPENSTATUS, 0);
        let conv = if probe == Probe::Conversion && open == Some(1) {
            send_ime_control(ime, IMC_GETCONVERSIONMODE, 0)
        } else {
            None
        };
        // 查询失败或期间发生输入时不把旧值当作本次结果，等下一次输入后重查。
        if last_input_tick() != Some(tick) {
            return;
        }
        self.confirmed = None;
        snap.mode = UiaImeMode::Unknown;
        if let Some(native) = eval_ime_native(open, conv) {
            snap.mode = if native {
                UiaImeMode::Chinese
            } else {
                UiaImeMode::English
            };
            let now = Instant::now();
            self.confirmed = Some((snap.mode, now));
            snap.updated_at = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(clsid: GUID) -> ActiveTipCache {
        ActiveTipCache {
            langid: 0x0804,
            clsid,
            guid_profile: GUID::from_u128(7),
            hkl: 0,
            is_tip: true,
        }
    }

    #[test]
    fn fallback_never_probes_pinyin_or_unidentified_profiles() {
        // 即使任务栏文字落后一帧，也不能用第三方逻辑查询微软拼音。
        assert_eq!(fallback(Some(profile(PINYIN)), "搜狗输入法"), None);
        assert_eq!(fallback(None, "微信输入法"), None);
        assert_eq!(fallback(Some(profile(WETYPE)), ""), Some(Probe::Open));
        let other = Some(profile(GUID::from_u128(9)));
        for name in ["搜狗拼音输入法", "百度输入法", "讯飞输入法"] {
            assert_eq!(fallback(other, name), Some(Probe::Conversion));
        }
        assert_eq!(fallback(other, "输入指示"), None);
    }

    #[test]
    fn previous_mode_cannot_leak_across_targets_or_profiles() {
        let target = Target {
            window: 1,
            focus: 2,
            thread: 3,
        };
        let tip = profile(PINYIN);
        let mut sampler = Sampler::default();
        for (next, profile) in [
            (
                Target {
                    window: 4,
                    ..target
                },
                tip,
            ),
            (Target { focus: 5, ..target }, tip),
            (
                Target {
                    thread: 6,
                    ..target
                },
                tip,
            ),
            (
                target,
                ActiveTipCache {
                    guid_profile: GUID::from_u128(8),
                    ..tip
                },
            ),
            (
                target,
                ActiveTipCache {
                    clsid: GUID::from_u128(9),
                    ..tip
                },
            ),
        ] {
            let mut snap = UiaImeSnapshot {
                mode: UiaImeMode::English,
                session_profile: Some(tip),
                ..Default::default()
            };
            sampler.update(target, &mut snap);
            snap.mode = UiaImeMode::Unknown;
            sampler.update(target, &mut snap);
            assert_eq!(snap.mode, UiaImeMode::English);
            snap.session_profile = Some(profile);
            snap.mode = UiaImeMode::Unknown;
            sampler.update(next, &mut snap);
            assert_eq!(snap.mode, UiaImeMode::Unknown);
        }
    }

    #[test]
    fn missing_indicator_expires_and_disabled_discards_previous_mode() {
        let target = Target {
            window: 1,
            focus: 2,
            thread: 3,
        };
        let mut sampler = Sampler::default();
        let mut snap = UiaImeSnapshot {
            mode: UiaImeMode::Chinese,
            ..Default::default()
        };
        sampler.update(target, &mut snap);
        sampler.confirmed.as_mut().unwrap().1 -= Duration::from_secs(3);
        snap.mode = UiaImeMode::Unknown;
        sampler.update(target, &mut snap);
        assert_eq!(snap.mode, UiaImeMode::Unknown);
        snap.mode = UiaImeMode::English;
        sampler.update(target, &mut snap);
        snap.mode = UiaImeMode::Disabled;
        sampler.update(target, &mut snap);
        assert!(sampler.confirmed.is_none());
    }
}
