//! 按 HID 描述符解析 Finger 集合，兼容每帧一个报告和混合分包。
use super::Finger;
use windows::Win32::{Devices::HumanInterfaceDevice::*, Foundation::*, UI::Input::*};

pub(super) struct Packet {
    pub id: isize,
    data: Vec<u64>,
    size: usize,
    end: usize,
}
const HEADER: usize = size_of::<RAWINPUTHEADER>();
impl Packet {
    /// RAWINPUTHEADER 后为两个 DWORD（单包大小及包数），校验后才切片。
    pub fn read(param: LPARAM) -> Option<Self> {
        let input = HRAWINPUT(param.0 as *mut _);
        let mut len = 0;
        unsafe {
            if GetRawInputData(input, RID_INPUT, None, &mut len, HEADER as u32) != 0
                || !(HEADER + 8..=65536).contains(&(len as usize))
            {
                return None;
            }
            let mut data = vec![0u64; (len as usize).div_ceil(8)];
            let ptr = data.as_mut_ptr();
            let received =
                GetRawInputData(input, RID_INPUT, Some(ptr.cast()), &mut len, HEADER as u32);
            if received != len || len as usize > data.len() * 8 || (len as usize) < HEADER + 8 {
                return None;
            }
            let header = &*ptr.cast::<RAWINPUTHEADER>();
            if header.dwType != RIM_TYPEHID.0 {
                return None;
            }
            let hid = ptr.cast::<u8>().add(HEADER).cast::<u32>();
            let size = *hid as usize;
            let count = *hid.add(1) as usize;
            let end = size.checked_mul(count)?.checked_add(HEADER + 8)?;
            if size == 0 || end > len as usize {
                return None;
            }
            Some(Self {
                id: header.hDevice.0 as isize,
                data,
                size,
                end,
            })
        }
    }
    pub fn reports(&self) -> impl Iterator<Item = &[u8]> {
        (unsafe { std::slice::from_raw_parts(self.data.as_ptr().cast::<u8>(), self.end) })
            [HEADER + 8..]
            .chunks_exact(self.size)
    }
}

pub(super) struct Device {
    pub id: isize,
    data: Vec<u64>,
    links: Vec<u16>,
    width: f32,
    height: f32,
    remaining: usize,
    fingers: Vec<Finger>,
}

impl Device {
    /// 从设备读取预解析数据和坐标逻辑范围，不能确认是精确式触控板则不接管。
    pub fn open(id: isize) -> Option<Self> {
        let h = HANDLE(id as *mut _);
        let mut len = 0;
        unsafe {
            if GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, None, &mut len) != 0
                || !(1..=1048576).contains(&len)
            {
                return None;
            }
            let mut data = vec![0u64; (len as usize).div_ceil(8)];
            let ptr = data.as_mut_ptr();
            if GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, Some(ptr.cast()), &mut len) == u32::MAX
            {
                return None;
            }
            let pp = PHIDP_PREPARSED_DATA(ptr as isize);
            let mut caps = HIDP_CAPS::default();
            if HidP_GetCaps(pp, &mut caps) != HIDP_STATUS_SUCCESS
                || (caps.UsagePage, caps.Usage) != (13, 5)
            {
                return None;
            }
            let mut n = caps.NumberInputValueCaps;
            let mut values = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if n == 0
                || HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut n, pp)
                    != HIDP_STATUS_SUCCESS
            {
                return None;
            }
            let mut links = Vec::new();
            let (mut width, mut height) = (0., 0.);
            for v in values.iter().take(n as usize) {
                if v.LinkUsagePage != 13 || v.LinkUsage != 0x22 || v.UsagePage != 1 {
                    continue;
                }
                let has = |u| {
                    if v.IsRange.as_bool() {
                        let r = v.Anonymous.Range;
                        (r.UsageMin..=r.UsageMax).contains(&u)
                    } else {
                        v.Anonymous.NotRange.Usage == u
                    }
                };
                let span = v.LogicalMax as f32 - v.LogicalMin as f32;
                if has(0x30) {
                    width = span;
                    links.push(v.LinkCollection)
                }
                if has(0x31) {
                    height = span
                }
            }
            links.sort_unstable();
            links.dedup();
            if links.is_empty() || width <= 0. || height <= 0. {
                return None;
            }
            Some(Self {
                id,
                data,
                links,
                width,
                height,
                remaining: 0,
                fingers: Vec::new(),
            })
        }
    }
    /// Contact Count 只在首包给出。Tip Switch 为零的抬起记录也占用报告槽位。
    pub fn decode(&mut self, report: &[u8]) -> Option<&mut [Finger]> {
        let pp = PHIDP_PREPARSED_DATA(self.data.as_ptr() as isize);
        let value = |page, link, usage| {
            let mut n = 0;
            (unsafe { HidP_GetUsageValue(HidP_Input, page, link, usage, &mut n, pp, report) }
                == HIDP_STATUS_SUCCESS)
                .then_some(n)
        };
        let count = value(13, 0, 0x54)? as usize;
        if count > 0 || self.remaining == 0 {
            self.fingers.clear();
            self.remaining = count;
        }
        let mut usages = [USAGE_AND_PAGE::default(); 32];
        for &link in &self.links {
            if self.remaining == 0 {
                break;
            }
            let mut n = usages.len() as u32;
            if unsafe {
                HidP_GetUsagesEx(HidP_Input, link, usages.as_mut_ptr(), &mut n, pp, report)
            } != HIDP_STATUS_SUCCESS
            {
                return None;
            }
            self.remaining -= 1;
            if usages[..n as usize]
                .iter()
                .any(|u| u.UsagePage == 13 && u.Usage == 0x42)
            {
                self.fingers.push(Finger {
                    id: value(13, link, 0x51)?,
                    x: value(1, link, 0x30)? as f32 / self.width,
                    y: value(1, link, 0x31)? as f32 / self.height,
                });
            }
        }
        (self.remaining == 0).then_some(self.fingers.as_mut_slice())
    }
}
