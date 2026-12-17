//! 日历历法引擎：1900–2100 年农历换算、二十四节气天文计算、干支生肖、中西节日与法定放假调休。

/// 1900–2100 年农历编码表（bits 0..=3 为闰月 0..12，bits 4..=15 为 1..12 月大/小月，bit 16 为闰月是否 30 天）。
/// 1901–2100 年逐年与 Windows `.NET ChineseLunisolarCalendar` 核对一致。
#[rustfmt::skip]
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, // 1900（基准年：正月初一为 1900-01-31）
    0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2, 0x04ae0,
    0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977, 0x04970,
    0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970, 0x06566,
    0x0d4a0, 0x0ea50, 0x16a95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950, 0x0d4a0,
    0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557, 0x06ca0,
    0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0, 0x0aea6,
    0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0, 0x096d0,
    0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6, 0x095b0,
    0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570, 0x04af5,
    0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x05ac0, 0x0ab60, 0x096d5, 0x092e0, 0x0c960,
    0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5, 0x0a950,
    0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930, 0x07954,
    0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530, 0x05aa0,
    0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45, 0x0b5a0,
    0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0, 0x14b63,
    0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0, 0x092e0,
    0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4, 0x052d0,
    0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0, 0x0b273,
    0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d260, 0x0e968,
    0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a4d0, 0x0d150, 0x0f252, 0x0d520,
];

const HEAVENLY_STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const EARTHLY_BRANCHES: [&str; 12] = ["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"];
const ZODIAC_ANIMALS: [&str; 12] = ["鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪"];
const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月",
    "七月", "八月", "九月", "十月", "冬月", "腊月",
];
const LUNAR_DAY_NAMES: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
    "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
    "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

/// 按格里高利历顺序排列的 24 节气（1 月小寒起，12 月冬至止）与太阳视黄经目标角度。
const SOLAR_TERMS: [(&str, f64, i32, i32); 24] = [
    ("小寒", 285.0, 1, 6), ("大寒", 300.0, 1, 20),
    ("立春", 315.0, 2, 4), ("雨水", 330.0, 2, 19),
    ("惊蛰", 345.0, 3, 6), ("春分", 0.0, 3, 21),
    ("清明", 15.0, 4, 5), ("谷雨", 30.0, 4, 20),
    ("立夏", 45.0, 5, 6), ("小满", 60.0, 5, 21),
    ("芒种", 75.0, 6, 6), ("夏至", 90.0, 6, 21),
    ("小暑", 105.0, 7, 7), ("大暑", 120.0, 7, 23),
    ("立秋", 135.0, 8, 8), ("处暑", 150.0, 8, 23),
    ("白露", 165.0, 9, 8), ("秋分", 180.0, 9, 23),
    ("寒露", 195.0, 10, 8), ("霜降", 210.0, 10, 23),
    ("立冬", 225.0, 11, 7), ("小雪", 240.0, 11, 22),
    ("大雪", 255.0, 12, 7), ("冬至", 270.0, 12, 22),
];

/// 单元格副文字高亮分类，便于日历网格按语义分层着色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellSubKind {
    Normal,
    LunarMonth,
    SolarTerm,
    Festival,
    MajorFestival,
}

/// 国家法定放假与调休补班状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStatus {
    Holiday {
        name: &'static str,
        start: (i32, i32, i32),
        end: (i32, i32, i32),
    },
    Workday {
        name: &'static str,
    },
}

/// 某公历日期对应的完整历法信息。
#[derive(Clone, Debug)]
pub struct DayInfo {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub weekday_mon0: i32,
    pub lunar: Option<LunarDate>,
    pub solar_term: Option<&'static str>,
    pub festivals: Vec<&'static str>,
    pub cell_sub: String,
    pub cell_sub_kind: CellSubKind,
    pub work_status: Option<WorkStatus>,
    pub ganzhi_line: String,
    pub next_term_name: &'static str,
    pub next_term_days: i32,
    pub focus_pill: (String, FocusPillKind),
    pub focus_sub: String,
    pub tooltip: String,
}

/// 聚焦卡右侧状态胶囊的语义配色类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusPillKind {
    Holiday,
    Workday,
    Festival,
    SolarTerm,
}

/// 农历日期结构。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub is_leap: bool,
    pub is_eve: bool,
}

impl LunarDate {
    /// 格式化为“农历冬月初九”或“农历闰六月初一”。
    pub fn full_label(self) -> String {
        let leap = if self.is_leap { "闰" } else { "" };
        let m = LUNAR_MONTH_NAMES[(self.month - 1).clamp(0, 11) as usize];
        let d = LUNAR_DAY_NAMES[(self.day - 1).clamp(0, 29) as usize];
        format!("农历{leap}{m}{d}")
    }

    /// 格子内副标签：初一显示农历月名，其余显示初二至三十。
    pub fn cell_label(self) -> String {
        if self.day == 1 {
            let leap = if self.is_leap { "闰" } else { "" };
            let m = LUNAR_MONTH_NAMES[(self.month - 1).clamp(0, 11) as usize];
            format!("{leap}{m}")
        } else {
            LUNAR_DAY_NAMES[(self.day - 1).clamp(0, 29) as usize].to_string()
        }
    }
}

/// 公历转儒略日序号（JDN，中午时刻整数日）。
pub fn gregorian_to_jdn(y: i32, m: i32, d: i32) -> i32 {
    let a = (14 - m) / 12;
    let yy = y + 4800 - a;
    let mm = m + 12 * a - 3;
    d + (153 * mm + 2) / 5 + 365 * yy + yy / 4 - yy / 100 + yy / 400 - 32045
}

/// 儒略日序号（JDN）还原公历 (年, 月, 日)。
pub fn jdn_to_gregorian(jdn: i32) -> (i32, i32, i32) {
    let a = jdn + 32044;
    let b = (4 * a + 3) / 146097;
    let c = a - (146097 * b) / 4;
    let d = (4 * c + 3) / 1461;
    let e = c - (1461 * d) / 4;
    let m = (5 * e + 2) / 153;
    let day = e - (153 * m + 2) / 5 + 1;
    let month = m + 3 - 12 * (m / 10);
    let year = 100 * b + d - 4800 + (m / 10);
    (year, month, day)
}

/// 公历星期（0=周一 .. 6=周日）。
pub fn weekday_mon0(y: i32, m: i32, d: i32) -> i32 {
    (gregorian_to_jdn(y, m, d)).rem_euclid(7)
}

/// 计算两个公历日期之间的整天数差 `(b - a)`。
pub fn days_between(a: (i32, i32, i32), b: (i32, i32, i32)) -> i32 {
    gregorian_to_jdn(b.0, b.1, b.2) - gregorian_to_jdn(a.0, a.1, a.2)
}

fn weekday_cn(wd_mon0: i32) -> &'static str {
    const NAMES: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    NAMES[wd_mon0.clamp(0, 6) as usize]
}

fn weekday_full_cn(wd_mon0: i32) -> &'static str {
    const NAMES: [&str; 7] = ["星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日"];
    NAMES[wd_mon0.clamp(0, 6) as usize]
}

#[inline]
fn lunar_leap_month(year: i32) -> i32 {
    (LUNAR_INFO[(year - 1900) as usize] & 0xF) as i32
}

#[inline]
fn lunar_leap_days(year: i32) -> i32 {
    if lunar_leap_month(year) == 0 {
        0
    } else if (LUNAR_INFO[(year - 1900) as usize] & 0x1_0000) != 0 {
        30
    } else {
        29
    }
}

#[inline]
fn lunar_month_days(year: i32, month: i32) -> i32 {
    let bit = 1u32 << (16 - month as u32);
    if (LUNAR_INFO[(year - 1900) as usize] & bit) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(year: i32) -> i32 {
    let code = LUNAR_INFO[(year - 1900) as usize];
    let mut sum = 12 * 29;
    let mut mask = 0x8000u32;
    while mask > 0x8 {
        if (code & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + lunar_leap_days(year)
}

/// 将 1900–2100 范围内的公历日期转换为农历日期。
pub fn gregorian_to_lunar(year: i32, month: i32, day: i32) -> Option<LunarDate> {
    if !(1900..=2101).contains(&year) {
        return None;
    }
    // 基准：1900-01-31 为农历 1900 年正月初一
    let base_jdn = gregorian_to_jdn(1900, 1, 31);
    let mut offset = gregorian_to_jdn(year, month, day) - base_jdn;
    if offset < 0 {
        return None;
    }
    let mut ly = 1900;
    let mut year_total = 0;
    while ly <= 2100 {
        year_total = lunar_year_days(ly);
        if offset < year_total {
            break;
        }
        offset -= year_total;
        ly += 1;
    }
    if ly > 2100 {
        return None;
    }
    let is_eve = offset == year_total - 1;
    let leap = lunar_leap_month(ly);
    let mut lm = 1;
    let mut is_leap = false;
    let mut leap_done = false;
    let mut days_in_cur;
    loop {
        if leap > 0 && lm == leap + 1 && !is_leap && !leap_done {
            lm -= 1;
            is_leap = true;
            leap_done = true;
            days_in_cur = lunar_leap_days(ly);
        } else {
            is_leap = false;
            days_in_cur = lunar_month_days(ly, lm);
        }
        if offset < days_in_cur {
            break;
        }
        offset -= days_in_cur;
        lm += 1;
    }
    Some(LunarDate {
        year: ly,
        month: lm,
        day: offset + 1,
        is_leap,
        is_eve,
    })
}

/// Meeus 第 25 章：计算太阳视黄经（度，0..360）。
fn sun_apparent_lon_deg(jd_tt: f64) -> f64 {
    let t = (jd_tt - 2451545.0) / 36525.0;
    let l0 = (280.46646 + 36000.76983 * t + 0.0003032 * t * t).rem_euclid(360.0);
    let m = 357.52911 + 35999.05029 * t - 0.0001537 * t * t;
    let m_rad = m.to_radians();
    let c = (1.914602 - 0.004817 * t - 0.000014 * t * t) * m_rad.sin()
        + (0.019993 - 0.000101 * t) * (2.0 * m_rad).sin()
        + 0.000289 * (3.0 * m_rad).sin();
    let true_lon = l0 + c;
    let omega = (125.04 - 1934.136 * t).to_radians();
    (true_lon - 0.00569 - 0.00478 * omega.sin()).rem_euclid(360.0)
}

/// 计算指定年份第 `idx`（0=小寒 .. 23=冬至）节气对应的北京时间公历 `(年, 月, 日)`。
pub fn solar_term_ymd(year: i32, idx: usize) -> (i32, i32, i32) {
    let (_, target_deg, approx_m, approx_d) = SOLAR_TERMS[idx % 24];
    let mut jd = gregorian_to_jdn(year, approx_m, approx_d) as f64;
    for _ in 0..5 {
        // 加 ΔT（约 65 秒）并按太阳每日约 0.9856° 均速牛顿逼近
        let lon = sun_apparent_lon_deg(jd + 0.00075);
        let diff = (target_deg - lon + 180.0).rem_euclid(360.0) - 180.0;
        jd += diff / 0.98564736;
    }
    // JD(UT) 转北京时间（UTC+8），并在 +0.5 基准上取整得到北京时间民用日期
    let bjt_jdn = (jd + 8.0 / 24.0 + 0.5).floor() as i32;
    jdn_to_gregorian(bjt_jdn)
}

/// 若当日恰为 24 节气之一，返回节气名称。
pub fn solar_term_on(year: i32, month: i32, day: i32) -> Option<&'static str> {
    for (idx, &(name, _, approx_m, _)) in SOLAR_TERMS.iter().enumerate() {
        // 只求解当月附近节气，避免每次调用计算全套 24 个节气
        if (approx_m - month).abs() <= 1 && solar_term_ymd(year, idx) == (year, month, day) {
            return Some(name);
        }
    }
    None
}

/// 从给定日期起查找当日或下一个最近的节气 `(名称, 距今天数)`。
pub fn next_solar_term_from(year: i32, month: i32, day: i32) -> (&'static str, i32) {
    let cur = (year, month, day);
    let mut best: Option<(&'static str, i32)> = None;
    for yr in [year, year + 1] {
        for (idx, &(name, _, _, _)) in SOLAR_TERMS.iter().enumerate() {
            let term_d = solar_term_ymd(yr, idx);
            let diff = days_between(cur, term_d);
            if diff >= 0 && best.is_none_or(|(_, bd)| diff < bd) {
                best = Some((name, diff));
                if diff == 0 {
                    return (name, 0);
                }
            }
        }
    }
    best.unwrap_or(("立春", 1))
}

/// 计算年干支与生肖（随农历正月初一切换，超出农历表年份时按公历年近似）。
pub fn year_ganzhi_zodiac(lunar_year: i32) -> (String, &'static str) {
    let s = (lunar_year - 4).rem_euclid(10) as usize;
    let b = (lunar_year - 4).rem_euclid(12) as usize;
    (format!("{}{}", HEAVENLY_STEMS[s], EARTHLY_BRANCHES[b]), ZODIAC_ANIMALS[b])
}

/// 按二十四节气（12 个交节）与五虎遁月计算干支纪月。
pub fn month_ganzhi(year: i32, month: i32, day: i32) -> String {
    let cur = (year, month, day);
    // 节气偶数索引对应 12 节令：0=小寒(丑), 2=立春(寅), ..., 22=大雪(子)
    let lichun = solar_term_ymd(year, 2);
    let solar_year = if days_between(lichun, cur) >= 0 { year } else { year - 1 };
    let year_stem = (solar_year - 4).rem_euclid(10) as usize;

    // 从最近已交节的节令确定月支（相对正月寅月偏移 0..11）
    let mut best_diff = i32::MAX;
    let mut offset_from_yin = 0usize;
    for yr in [year - 1, year] {
        for k in 0..12 {
            let term_idx = k * 2;
            let td = solar_term_ymd(yr, term_idx);
            let diff = days_between(td, cur);
            if diff >= 0 && diff < best_diff {
                best_diff = diff;
                // 0=小寒->丑(11), 1=立春->寅(0), 2=惊蛰->卯(1), ..., 11=大雪->子(10)
                offset_from_yin = (k + 11) % 12;
            }
        }
    }
    // 五虎遁：甲己之年丙作首（寅月天干起于 丙=2，依次每差一干加 2）
    let yin_stem = ((year_stem % 5) * 2 + 2) % 10;
    let month_stem = (yin_stem + offset_from_yin) % 10;
    let month_branch = (2 + offset_from_yin) % 12;
    format!("{}{}月", HEAVENLY_STEMS[month_stem], EARTHLY_BRANCHES[month_branch])
}

/// 按儒略日序号计算日干支（2000-01-01 = JDN 2451545 为戊午日）。
pub fn day_ganzhi(year: i32, month: i32, day: i32) -> String {
    let jdn = gregorian_to_jdn(year, month, day);
    let s = (jdn + 9).rem_euclid(10) as usize;
    let b = (jdn + 1).rem_euclid(12) as usize;
    format!("{}{}日", HEAVENLY_STEMS[s], EARTHLY_BRANCHES[b])
}

/// 2024–2027 年国务院办公厅公布的法定节假日放假区间。
const HOLIDAY_RANGES: &[(&str, (i32, i32, i32), (i32, i32, i32))] = &[
    // 2024
    ("元旦", (2023, 12, 30), (2024, 1, 1)),
    ("春节", (2024, 2, 10), (2024, 2, 17)),
    ("清明节", (2024, 4, 4), (2024, 4, 6)),
    ("劳动节", (2024, 5, 1), (2024, 5, 5)),
    ("端午节", (2024, 6, 8), (2024, 6, 10)),
    ("中秋节", (2024, 9, 15), (2024, 9, 17)),
    ("国庆节", (2024, 10, 1), (2024, 10, 7)),
    // 2025
    ("元旦", (2025, 1, 1), (2025, 1, 1)),
    ("春节", (2025, 1, 28), (2025, 2, 4)),
    ("清明节", (2025, 4, 4), (2025, 4, 6)),
    ("劳动节", (2025, 5, 1), (2025, 5, 5)),
    ("端午节", (2025, 5, 31), (2025, 6, 2)),
    ("国庆中秋", (2025, 10, 1), (2025, 10, 8)),
    // 2026
    ("元旦", (2026, 1, 1), (2026, 1, 3)),
    ("春节", (2026, 2, 15), (2026, 2, 23)),
    ("清明节", (2026, 4, 4), (2026, 4, 6)),
    ("劳动节", (2026, 5, 1), (2026, 5, 5)),
    ("端午节", (2026, 6, 19), (2026, 6, 21)),
    ("中秋节", (2026, 9, 25), (2026, 9, 27)),
    ("国庆节", (2026, 10, 1), (2026, 10, 7)),
    // 2027
    ("元旦", (2027, 1, 1), (2027, 1, 3)),
    ("春节", (2027, 2, 5), (2027, 2, 13)),
    ("清明节", (2027, 4, 3), (2027, 4, 5)),
    ("劳动节", (2027, 5, 1), (2027, 5, 5)),
    ("端午节", (2027, 6, 9), (2027, 6, 9)),
    ("中秋节", (2027, 9, 15), (2027, 9, 15)),
    ("国庆节", (2027, 10, 1), (2027, 10, 7)),
];

/// 2024–2027 年法定调休补班日。
const WORKDAY_ADJUSTMENTS: &[(&str, (i32, i32, i32))] = &[
    // 2024
    ("春节调休", (2024, 2, 4)),
    ("春节调休", (2024, 2, 18)),
    ("清明调休", (2024, 4, 7)),
    ("五一调休", (2024, 4, 28)),
    ("五一调休", (2024, 5, 11)),
    ("中秋调休", (2024, 9, 14)),
    ("国庆调休", (2024, 9, 29)),
    ("国庆调休", (2024, 10, 12)),
    // 2025
    ("春节调休", (2025, 1, 26)),
    ("春节调休", (2025, 2, 8)),
    ("五一调休", (2025, 4, 27)),
    ("国庆调休", (2025, 9, 28)),
    ("国庆调休", (2025, 10, 11)),
    // 2026
    ("元旦调休", (2026, 1, 4)),
    ("春节调休", (2026, 2, 14)),
    ("春节调休", (2026, 2, 28)),
    ("五一调休", (2026, 5, 9)),
    ("国庆调休", (2026, 9, 20)),
    ("国庆调休", (2026, 10, 10)),
    // 2027
    ("春节调休", (2027, 1, 31)),
    ("春节调休", (2027, 2, 14)),
    ("五一调休", (2027, 5, 8)),
    ("国庆调休", (2027, 9, 26)),
    ("国庆调休", (2027, 10, 9)),
];

/// 查询指定公历日期的法定放假或调休补班状态。
pub fn work_status_on(y: i32, m: i32, d: i32) -> Option<WorkStatus> {
    let cur = (y, m, d);
    for &(name, start, end) in HOLIDAY_RANGES {
        if days_between(start, cur) >= 0 && days_between(cur, end) >= 0 {
            return Some(WorkStatus::Holiday { name, start, end });
        }
    }
    for &(name, date) in WORKDAY_ADJUSTMENTS {
        if date == cur {
            return Some(WorkStatus::Workday { name });
        }
    }
    None
}

/// 判断公历 `(m, d)` 是否为指定年月的第 `nth`（1 起）个星期 `wd_mon0`（0=周一..6=周日）。
fn is_nth_weekday_of_month(y: i32, m: i32, d: i32, target_m: i32, nth: i32, wd_mon0: i32) -> bool {
    m == target_m && weekday_mon0(y, m, d) == wd_mon0 && (d - 1) / 7 + 1 == nth
}

/// 收集指定日期的所有节日（按优先级从高到低排列），并返回主标签种类。
fn collect_festivals(
    y: i32,
    m: i32,
    d: i32,
    lunar: Option<LunarDate>,
    solar_term: Option<&'static str>,
) -> (Vec<&'static str>, bool) {
    let mut major = Vec::new();
    let mut secondary = Vec::new();

    // 1. 中国法定主节日（公历 + 农历 + 清明）
    match (m, d) {
        (1, 1) => major.push("元旦"),
        (5, 1) => major.push("劳动节"),
        (10, 1) => major.push("国庆节"),
        _ => {}
    }
    if solar_term == Some("清明") {
        major.push("清明节");
    }
    if let Some(l) = lunar {
        if !l.is_leap {
            if l.is_eve {
                major.push("除夕");
            } else {
                match (l.month, l.day) {
                    (1, 1) => major.push("春节"),
                    (5, 5) => major.push("端午节"),
                    (8, 15) => major.push("中秋节"),
                    _ => {}
                }
            }
        }
    }

    // 2. 传统重要节日（非闰月）
    if let Some(l) = lunar {
        if !l.is_leap {
            match (l.month, l.day) {
                (1, 15) => secondary.push("元宵节"),
                (2, 2) => secondary.push("龙抬头"),
                (7, 7) => secondary.push("七夕"),
                (7, 15) => secondary.push("中元节"),
                (9, 9) => secondary.push("重阳节"),
                (12, 8) => secondary.push("腊八节"),
                (12, 23) => secondary.push("小年"),
                _ => {}
            }
        }
    }

    // 3. 国内常见公历纪念日 + 少数出名外国/国际节日
    match (m, d) {
        (2, 14) => secondary.push("情人节"),
        (3, 8) => secondary.push("妇女节"),
        (3, 12) => secondary.push("植树节"),
        (4, 1) => secondary.push("愚人节"),
        (5, 4) => secondary.push("青年节"),
        (6, 1) => secondary.push("儿童节"),
        (7, 1) => secondary.push("建党节"),
        (8, 1) => secondary.push("建军节"),
        (9, 10) => secondary.push("教师节"),
        (10, 31) => secondary.push("万圣夜"),
        (12, 24) => secondary.push("平安夜"),
        (12, 25) => secondary.push("圣诞节"),
        _ => {}
    }
    if is_nth_weekday_of_month(y, m, d, 5, 2, 6) {
        secondary.push("母亲节");
    }
    if is_nth_weekday_of_month(y, m, d, 6, 3, 6) {
        secondary.push("父亲节");
    }
    if is_nth_weekday_of_month(y, m, d, 11, 4, 3) {
        secondary.push("感恩节");
    }

    let has_major = !major.is_empty();
    major.extend(secondary);
    (major, has_major)
}

/// 推算某日之后最近的法定假日倒计时（2024–2027 走精确国务院表，之外走元旦/春节/清明/劳动/端午/中秋/国庆推算）。
fn upcoming_holiday_from(y: i32, m: i32, d: i32) -> Option<(&'static str, i32)> {
    let cur = (y, m, d);
    let mut best: Option<(&'static str, i32)> = None;
    for &(name, start, _) in HOLIDAY_RANGES {
        let diff = days_between(cur, start);
        if diff > 0 && best.is_none_or(|(_, bd)| diff < bd) {
            best = Some((name, diff));
        }
    }
    if best.is_some() {
        return best;
    }
    // 2027 年表外兜底：按来年公历/农历主要法定节日估算下一场假期
    let mut fallback: Option<(&'static str, i32)> = None;
    for yr in [y, y + 1] {
        for &(name, mm, dd) in &[("元旦", 1, 1), ("劳动节", 5, 1), ("国庆节", 10, 1)] {
            let diff = days_between(cur, (yr, mm, dd));
            if diff > 0 && fallback.is_none_or(|(_, bd)| diff < bd) {
                fallback = Some((name, diff));
            }
        }
        let qingming = solar_term_ymd(yr, 6);
        let qdiff = days_between(cur, qingming);
        if qdiff > 0 && fallback.is_none_or(|(_, bd)| qdiff < bd) {
            fallback = Some(("清明节", qdiff));
        }
    }
    // 同时检查近 380 天内的农历春节、端午、中秋
    let cur_jdn = gregorian_to_jdn(y, m, d);
    for off in 1..=380 {
        let (yy, mm, dd) = jdn_to_gregorian(cur_jdn + off);
        if let Some(l) = gregorian_to_lunar(yy, mm, dd) {
            if !l.is_leap {
                let name = match (l.month, l.day) {
                    (1, 1) => Some("春节"),
                    (5, 5) => Some("端午节"),
                    (8, 15) => Some("中秋节"),
                    _ => None,
                };
                if let Some(n) = name {
                    if fallback.is_none_or(|(_, bd)| off < bd) {
                        fallback = Some((n, off));
                    }
                }
            }
        }
    }
    fallback
}

/// 格式化日期差为简洁中文提示（如“明天”或“15天后”）。
fn format_days_away(days: i32) -> String {
    match days {
        0 => "今天".to_string(),
        1 => "明天".to_string(),
        2 => "后天".to_string(),
        n => format!("{n}天后"),
    }
}

/// 构建指定公历日期的完整展示数据（用于月历格、顶部聚焦卡和 100ms Tooltip）。
pub fn day_info(year: i32, month: i32, day: i32) -> DayInfo {
    let wd = weekday_mon0(year, month, day);
    let lunar = gregorian_to_lunar(year, month, day);
    let solar_term = solar_term_on(year, month, day);
    let (festivals, has_major) = collect_festivals(year, month, day, lunar, solar_term);
    let work_status = work_status_on(year, month, day);

    // 格子副文字展示优先级：主要节日 > 节气（非清明）> 次要节日 > 农历月首/日
    let (cell_sub, cell_sub_kind) = if has_major {
        let lbl = if festivals.len() >= 2 && matches!(festivals[0], "国庆节" | "春节") && matches!(festivals[1], "中秋节") {
            "国庆中秋".to_string()
        } else {
            festivals[0].to_string()
        };
        (lbl, CellSubKind::MajorFestival)
    } else if let Some(term) = solar_term {
        (term.to_string(), CellSubKind::SolarTerm)
    } else if let Some(&fest) = festivals.first() {
        (fest.to_string(), CellSubKind::Festival)
    } else if let Some(l) = lunar {
        let kind = if l.day == 1 {
            CellSubKind::LunarMonth
        } else {
            CellSubKind::Normal
        };
        (l.cell_label(), kind)
    } else {
        (String::new(), CellSubKind::Normal)
    };

    // 干支与生肖信息
    let gz_year = lunar.map(|l| l.year).unwrap_or(year);
    let (ygz, zodiac) = year_ganzhi_zodiac(gz_year);
    let mgz = month_ganzhi(year, month, day);
    let dgz = day_ganzhi(year, month, day);
    let ganzhi_line = format!("{ygz}{zodiac}年 · {mgz} {dgz}");

    let (next_term_name, next_term_days) = next_solar_term_from(year, month, day);

    // 聚焦卡右侧状态胶囊与副标签
    let focus_pill = match work_status {
        Some(WorkStatus::Holiday { name, start, end }) => {
            let txt = if start == end {
                format!("{name} · 休 {}/{}", start.1, start.2)
            } else {
                format!("休 · {}/{}-{}/{}", start.1, start.2, end.1, end.2)
            };
            (txt, FocusPillKind::Holiday)
        }
        Some(WorkStatus::Workday { name }) => (format!("班 · {name}"), FocusPillKind::Workday),
        None => {
            if let Some(&fest) = festivals.first() {
                (format!("节日 · {fest}"), FocusPillKind::Festival)
            } else if let Some((hname, hdays)) = upcoming_holiday_from(year, month, day) {
                (
                    format!("{hname}假期 · {}", format_days_away(hdays)),
                    FocusPillKind::Holiday,
                )
            } else {
                (
                    format!("{next_term_name} · {}", format_days_away(next_term_days)),
                    FocusPillKind::SolarTerm,
                )
            }
        }
    };

    let focus_sub = if !festivals.is_empty() {
        if work_status.is_some() {
            let joined = festivals.join(" · ");
            format!("节日 · {joined}")
        } else if let Some(term) = solar_term {
            format!("今日节气 · {term}")
        } else if festivals.len() > 1 {
            festivals[1..].join(" · ")
        } else {
            format!("节气 · {} {next_term_name}", format_days_away(next_term_days))
        }
    } else if let Some(term) = solar_term {
        format!("今日节气 · {term}")
    } else {
        format!("节气 · {} {next_term_name}", format_days_away(next_term_days))
    };

    // 悬停 100ms Tooltip 完整内容
    let mut tip_parts = vec![format!("{year}年{month}月{day}日 {}", weekday_full_cn(wd))];
    if let Some(l) = lunar {
        tip_parts.push(l.full_label());
    }
    if let Some(term) = solar_term {
        tip_parts.push(format!("节气：{term}"));
    }
    if !festivals.is_empty() {
        tip_parts.push(festivals.join(" / "));
    }
    match work_status {
        Some(WorkStatus::Holiday { name, start, end }) => {
            if start == end {
                tip_parts.push(format!("{name}法定放假"));
            } else {
                tip_parts.push(format!("{name}放假（{}/{}-{}/{}）", start.1, start.2, end.1, end.2));
            }
        }
        Some(WorkStatus::Workday { name }) => tip_parts.push(format!("{name}补班")),
        None => {}
    }
    let tooltip = tip_parts.join(" · ");

    DayInfo {
        year,
        month,
        day,
        weekday_mon0: wd,
        lunar,
        solar_term,
        festivals,
        cell_sub,
        cell_sub_kind,
        work_status,
        ganzhi_line,
        next_term_name,
        next_term_days,
        focus_pill,
        focus_sub,
        tooltip,
    }
}

/// 聚焦卡左侧主标签，如“农历冬月初九”。
pub fn focus_lunar_title(info: &DayInfo) -> String {
    info.lunar
        .map(LunarDate::full_label)
        .unwrap_or_else(|| format!("{}月{}日", info.month, info.day))
}

/// 聚焦卡左侧星期标签，如“周四”。
pub fn focus_weekday_label(info: &DayInfo) -> &'static str {
    weekday_cn(info.weekday_mon0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lunar_dates_match_known_years_and_leap_months() {
        // 2026-12-17 为丙午年农历冬月初九
        let d1 = gregorian_to_lunar(2026, 12, 17).unwrap();
        assert_eq!((d1.year, d1.month, d1.day, d1.is_leap), (2026, 11, 9, false));
        assert_eq!(d1.full_label(), "农历冬月初九");

        // 2026-12-09 为农历冬月初一，格内显示“冬月”
        let d2 = gregorian_to_lunar(2026, 12, 9).unwrap();
        assert_eq!((d2.year, d2.month, d2.day), (2026, 11, 1));
        assert_eq!(d2.cell_label(), "冬月");

        // 2025 年有闰六月：2025-07-25 为闰六月初一，2025-08-22 为闰六月廿九，2025-08-23 为七月初一
        let leap = gregorian_to_lunar(2025, 7, 25).unwrap();
        assert_eq!((leap.year, leap.month, leap.day, leap.is_leap), (2025, 6, 1, true));
        assert_eq!(leap.cell_label(), "闰六月");
        let leap_end = gregorian_to_lunar(2025, 8, 22).unwrap();
        assert_eq!((leap_end.year, leap_end.month, leap_end.day, leap_end.is_leap), (2025, 6, 29, true));
        let post_leap = gregorian_to_lunar(2025, 8, 23).unwrap();
        assert_eq!((post_leap.year, post_leap.month, post_leap.day, post_leap.is_leap), (2025, 7, 1, false));

        // 2027-02-05 为除夕，2027-02-06 为丁未年春节正月初一，2101-01-28 为表尾 2100 年腊月廿九
        let eve = gregorian_to_lunar(2027, 2, 5).unwrap();
        assert!(eve.is_eve);
        let cny = gregorian_to_lunar(2027, 2, 6).unwrap();
        assert_eq!((cny.year, cny.month, cny.day, cny.is_leap), (2027, 1, 1, false));
        let tail = gregorian_to_lunar(2101, 1, 28).unwrap();
        assert_eq!((tail.year, tail.month, tail.day, tail.is_leap), (2100, 12, 29, false));
        assert!(gregorian_to_lunar(2101, 1, 29).is_none());
    }

    #[test]
    fn solar_terms_and_ganzhi_are_accurate() {
        assert_eq!(solar_term_on(2026, 12, 7), Some("大雪"));
        assert_eq!(solar_term_on(2026, 12, 22), Some("冬至"));
        assert_eq!(solar_term_on(2027, 1, 5), Some("小寒"));
        assert_eq!(solar_term_on(2026, 4, 5), Some("清明"));
        assert_eq!(solar_term_on(2024, 12, 6), Some("大雪"));

        let dec17 = day_info(2026, 12, 17);
        assert_eq!(dec17.ganzhi_line, "丙午马年 · 庚子月 乙丑日");
        assert_eq!(dec17.next_term_name, "冬至");
        assert_eq!(dec17.next_term_days, 5);

        let oct1 = day_info(2026, 10, 1);
        assert_eq!(oct1.ganzhi_line, "丙午马年 · 丁酉月 戊申日");
        assert_eq!(oct1.cell_sub, "国庆节");
        assert_eq!(oct1.cell_sub_kind, CellSubKind::MajorFestival);
    }

    #[test]
    fn foreign_festivals_and_holiday_adjustments_are_recognized() {
        let val = day_info(2026, 2, 14);
        assert!(val.festivals.contains(&"情人节"));
        assert!(matches!(val.work_status, Some(WorkStatus::Workday { .. })));

        let xmas = day_info(2026, 12, 25);
        assert_eq!(xmas.cell_sub, "圣诞节");
        assert_eq!(xmas.cell_sub_kind, CellSubKind::Festival);

        let xmas_eve = day_info(2026, 12, 24);
        assert_eq!(xmas_eve.cell_sub, "平安夜");

        let mothers = day_info(2026, 5, 10);
        assert!(mothers.festivals.contains(&"母亲节"));

        let fathers = day_info(2026, 6, 21);
        assert!(fathers.festivals.contains(&"父亲节"));

        let thanksgiving = day_info(2026, 11, 26);
        assert!(thanksgiving.festivals.contains(&"感恩节"));

        let oct10 = day_info(2026, 10, 10);
        assert!(matches!(oct10.work_status, Some(WorkStatus::Workday { .. })));
        assert_eq!(oct10.cell_sub, "九月");
    }
}
