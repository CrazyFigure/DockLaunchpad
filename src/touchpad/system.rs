//! Windows 11 精确式触控板的高级手势。仅切换滑动预设，不改轻点、四指或快捷键参数。
use std::{ffi::c_void, fs, path::PathBuf};
use windows::core::{w, Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::{
    Foundation::*,
    System::{Com::*, Registry::*, Threading::*},
};

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad");
// 先写方向，最后切到自定义组合。系统预设可能只保存组合编号。
const NAMES: [PCWSTR; 5] = [
    w!("ThreeFingerLeft"),
    w!("ThreeFingerRight"),
    w!("ThreeFingerUp"),
    w!("ThreeFingerDown"),
    w!("ThreeFingerSlideEnabled"),
];
const IDS: [u32; 5] = [20, 24, 22, 26, 17];
const DEFAULTS: [u32; 5] = [1, 1, 2, 3, 1];
const CUSTOM: u32 = 0xffff;

// Explorer 的 IImmersiveSettingsCache 没有公开绑定。仅使用前三个方法，
// 每次都校验实际缓存值，接口或编号不兼容时放弃接管。
windows_core::imp::define_interface!(Cache, CacheVtbl, 0x4214f6fa_eb36_4e2f_9ca2_23fdc1832df7);
#[repr(C)]
pub struct CacheVtbl {
    base: windows_core::IUnknown_Vtbl,
    changed: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    get_bool: unsafe extern "system" fn(*mut c_void, u32, *mut i32) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> HRESULT,
}
impl Cache {
    fn open() -> Option<Self> {
        unsafe {
            let shell: IServiceProvider = CoCreateInstance(
                &GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239),
                None,
                CLSCTX_LOCAL_SERVER,
            )
            .ok()?;
            shell
                .QueryService(&GUID::from_u128(0x53660488_8855_460b_a9ab_5cfc6b5012ca))
                .ok()
        }
    }
    fn matches(&self, i: usize, value: Option<u32>) -> bool {
        let mut n = 0;
        unsafe {
            (self.vtable().get)(self.as_raw(), IDS[i], &mut n).is_ok()
                && n == value.unwrap_or(DEFAULTS[i])
        }
    }
    fn refresh(&self, i: usize, value: Option<u32>) -> bool {
        unsafe { (self.vtable().changed)(self.as_raw(), IDS[i]).is_ok() && self.matches(i, value) }
    }
}

/// 缺失和显式默认值分别保存，拒绝覆盖非 DWORD 类型。
fn read(i: usize) -> Result<Option<u32>, WIN32_ERROR> {
    let mut v = 0u32;
    let mut len = 4;
    match unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAMES[i],
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut len),
        )
    } {
        ERROR_SUCCESS => Ok(Some(v)),
        ERROR_FILE_NOT_FOUND => Ok(None),
        e => Err(e),
    }
}
fn write(i: usize, value: Option<u32>) -> bool {
    unsafe {
        match value {
            Some(v) => {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    NAMES[i],
                    REG_DWORD.0,
                    Some((&v as *const u32).cast()),
                    4,
                ) == ERROR_SUCCESS
            }
            None => matches!(
                RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAMES[i]),
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND
            ),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Backup {
    pid: u32,
    old: [Option<u32>; 5],
    applied: [Option<u32>; 5],
}
fn path() -> PathBuf {
    crate::win32::data_dir().join("touchpad-recovery.json")
}

/// 自定义时保留垂直动作原值。预设转自定义时显式带上该预设的垂直动作。
fn mapping(mut values: [Option<u32>; 5]) -> Option<[Option<u32>; 5]> {
    let vertical = match values[4].unwrap_or(1) {
        0 => Some([0, 0]),
        1 | 2 => Some([2, 3]),
        3 => Some([16, 17]),
        CUSTOM => None,
        _ => return None,
    };
    if let Some(actions) = vertical {
        // 与系统缺省动作一致时保留缺省状态，避免无谓改写上下滑。
        for (i, action) in [2, 3].into_iter().zip(actions) {
            if values[i].unwrap_or(DEFAULTS[i]) != action {
                values[i] = Some(action);
            }
        }
    }
    values[0] = Some(0);
    values[1] = Some(0);
    values[4] = Some(CUSTOM);
    Some(values)
}

/// 让旧守护和重启后的新实例串行处理同一份记录。进程被强杀时由内核释放。
struct SettingsLock(HANDLE);

impl SettingsLock {
    fn enter() -> Option<Self> {
        unsafe {
            let h = CreateMutexW(None, false, w!(r"Local\DockLaunchpad.TouchpadSettings")).ok()?;
            if matches!(WaitForSingleObject(h, 3000), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                Some(Self(h))
            } else {
                let _ = CloseHandle(h);
                None
            }
        }
    }
}
impl Drop for SettingsLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// 写入前先原子保存完整快照，任何一步失败都回滚已改动的部分。
pub(super) fn acquire() -> bool {
    let Some(_lock) = SettingsLock::enter() else {
        return false;
    };
    let Some(cache) = Cache::open() else {
        return false;
    };
    let mut old = [None; 5];
    for (i, v) in old.iter_mut().enumerate() {
        let Ok(current) = read(i) else { return false };
        if !cache.matches(i, current) {
            return false;
        }
        *v = current;
    }
    let Some(applied) = mapping(old) else {
        return false;
    };
    let file = path();
    let pid = std::process::id();
    if file.exists() || !crate::config::write_json(&file, &Backup { pid, old, applied }, false) {
        return false;
    }
    for i in 0..5 {
        if old[i] != applied[i]
            && (read(i) != Ok(old[i]) || !write(i, applied[i]) || !cache.refresh(i, applied[i]))
        {
            recover(Some(pid));
            return false;
        }
    }
    true
}

/// 只在准备触发时复核系统动作，避免逐帧访问注册表。
pub(super) fn owns_swipes() -> bool {
    read(4) == Ok(Some(CUSTOM)) && read(0) == Ok(Some(0)) && read(1) == Ok(Some(0))
}

/// 正常退出、独立守护及下次启动共用；用户在接管期间另行更改的值不覆盖。
pub(crate) fn recover(owner: Option<u32>) {
    let Some(_lock) = SettingsLock::enter() else {
        return;
    };
    let file = path();
    let Ok(bytes) = fs::read(&file) else { return };
    let Ok(b) = serde_json::from_slice::<Backup>(&bytes) else {
        return;
    };
    if owner.is_some_and(|p| p != b.pid) || mapping(b.old) != Some(b.applied) {
        return;
    }
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let cache = Cache::open();
        let mut ok = true;
        for i in 0..5 {
            if b.old[i] == b.applied[i] {
                continue;
            }
            let Ok(v) = read(i) else {
                ok = false;
                continue;
            };
            if v == b.applied[i] && !write(i, b.old[i]) {
                ok = false;
                continue;
            }
            if v == b.applied[i] || v == b.old[i] {
                ok &= cache.as_ref().is_some_and(|c| c.refresh(i, b.old[i]));
            }
        }
        drop(cache);
        if init.is_ok() {
            CoUninitialize()
        }
        if ok {
            let _ = fs::remove_file(file);
        } else {
            crate::log::log("触控板恢复未完全确认，保留恢复记录");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_vertical_actions_survive_all_presets() {
        for (mode, up, down) in [
            (None, 2, 3),
            (Some(0), 0, 0),
            (Some(1), 2, 3),
            (Some(2), 2, 3),
            (Some(3), 16, 17),
            (Some(CUSTOM), 7, 8),
        ] {
            let old = [None, None, Some(7), Some(8), mode];
            assert_eq!(mapping(old), Some([0, 0, up, down, CUSTOM].map(Some)));
        }
        assert!(mapping([Some(99); 5]).is_none());
    }

    // 显式运行才会临时修改当前用户的触控板设置。用独立进程验证强杀后守护恢复。
    #[test]
    #[ignore]
    fn native_recovery() {
        use std::{process::Command, thread, time::Duration};
        let pid = std::process::id();
        if let Ok(parent) = std::env::var("PAD_TEST_GUARD") {
            assert_eq!(crate::guard::run(parent.parse().unwrap(), None), 0);
            return;
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let snapshot = || [0, 1, 2, 3, 4].map(|i| read(i).unwrap());
        let original = snapshot();
        let child = || {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args([
                "--ignored",
                "--exact",
                "touchpad::system::tests::native_recovery",
            ]);
            c
        };
        if let Ok(ready) = std::env::var("PAD_TEST_READY") {
            let _beat = crate::guard::Heartbeat::create(pid).unwrap();
            assert!(acquire());
            fs::write(ready, b"ready").unwrap();
            thread::sleep(Duration::from_secs(10));
            recover(Some(pid));
            return;
        }
        assert!(!path().exists());
        assert!(acquire());
        let applied = snapshot();
        // 错误的守护 PID 不应撤销当前实例的接管。
        recover(Some(0));
        assert_eq!(snapshot(), applied);
        recover(Some(pid));
        assert_eq!(snapshot(), original);
        assert!(!path().exists());
        assert_eq!(applied, mapping(original).unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let ready = tmp.path().join("ready");
        let mut main = child().env("PAD_TEST_READY", &ready).spawn().unwrap();
        let mut guard = child()
            .env("PAD_TEST_GUARD", main.id().to_string())
            .spawn()
            .unwrap();
        for _ in 0..100 {
            if ready.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        thread::sleep(Duration::from_millis(250));
        let during = snapshot();
        let _ = main.kill();
        main.wait().unwrap();
        let status = guard.wait().unwrap();
        let after = snapshot();
        recover(Some(main.id()));
        assert!(ready.exists() && status.success());
        assert_eq!(during, applied);
        assert_eq!(after, original);
        assert!(!path().exists());
        let cache = Cache::open().unwrap();
        for (i, v) in original.into_iter().enumerate() {
            assert!(cache.matches(i, v));
        }
        drop(cache);
        unsafe {
            CoUninitialize();
        }
    }
}
