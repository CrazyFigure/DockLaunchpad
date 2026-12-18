//! 顶部栏共用预乘 DIB，透明玻璃按像素合成，其他材质通过 GDI 双缓冲显示。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, GetDC, ReleaseDC, ValidateRect, HDC, PAINTSTRUCT, SRCCOPY,
};

use crate::config::{Appearance, TopbarCfg};
use crate::topbar::tray_mirror::TrayIconCache;
use crate::topbar::{tray_slots_sorted, ColorMode, Hit, TopBar};
use crate::ui::*;

/// 将顶部栏内容绘制到离线 DIB 缓冲，供 `WM_PAINT` 与拖拽即时直绘共用。
pub(crate) fn render_buffer(bar: &mut TopBar, _cfg: &TopbarCfg, appearance: &Appearance, tray_icons: &TrayIconCache) -> Option<(HDC, i32, i32)> {
    let w = bar.monitor.width();
    let h = bar.height;
    if !bar.target.ensure(w.max(1), h.max(1)) {
        return None;
    }
    let dc = bar.target.mem_dc?;
    let mut sf = bar.target.surface()?;
    // 全透明黑 = 透出 DWM 毛玻璃
    sf.clear_rect_transparent(w, h);
    let s = bar.dpi as f32 / 96.0;
    let text: Rgba = if bar.dark_text { rgb(0x1D1D1F, 1.0) } else { rgb(0xF5F5F7, 1.0) };
    let text_dim: Rgba = if bar.dark_text { rgb(0x3A3A3C, 1.0) } else { rgb(0xD1D1D6, 1.0) };

    let has_strip = bar.desktop_w == w && bar.desktop_h == h && bar.desktop_bgra.len() == (w as usize).saturating_mul(h as usize);
    let transparent = appearance.dock_material == "transparent";
    let from_glass = bar.fused_from_desktop && bar.fused_t < 1.0;
    if transparent && (bar.mode == ColorMode::Glass || from_glass) {
        // 与 Dock 一样透出实时桌面。转入最大化时逐渐覆盖标题栏色，避免先闪回磨砂壁纸。
        let bounds = RECT { left: 0, top: 0, right: w, bottom: h };
        sf.fill_rect(&bounds, transparent_glass_tint(!bar.desktop_dark_text, appearance.opacity));
        if from_glass {
            let c = bar.fused_to;
            sf.fill_rect(&bounds, (c.r as f32 / 255., c.g as f32 / 255., c.b as f32 / 255., bar.fused_t));
        }
    } else if bar.mode == ColorMode::Fused {
        if bar.fused_from_desktop && bar.fused_t < 1.0 && has_strip {
            sf.blit_lerped_bgra(w, h, &bar.desktop_bgra, (bar.fused_to.r, bar.fused_to.g, bar.fused_to.b), bar.fused_t);
        } else {
            let bg_rgb = bar.cur_fused;
            sf.fill_rect(
                &RECT { left: 0, top: 0, right: w, bottom: h },
                (bg_rgb.r as f32 / 255.0, bg_rgb.g as f32 / 255.0, bg_rgb.b as f32 / 255.0, 1.0),
            );
        }
    } else if has_strip {
        // 桌面态直接使用高斯模糊 + macOS Vibrancy 调色的本地壁纸顶部条带，自然融于背景
        sf.blit_opaque_bgra(w, h, &bar.desktop_bgra);
    } else {
        let bg_rgb = appearance.topbar_base_rgb();
        sf.fill_rect(
            &RECT { left: 0, top: 0, right: w, bottom: h },
            (bg_rgb.r as f32 / 255.0, bg_rgb.g as f32 / 255.0, bg_rgb.b as f32 / 255.0, 1.0),
        );
    }

    // 激活态高亮（面板/浮层展开时的常驻胶囊底色）
    if let Some(ah) = &bar.active_hit {
        if let Some(r) = bar.rect_of(ah) {
            let hr = RECT {
                left: r.left + (1.0 * s) as i32,
                top: (3.0 * s) as i32,
                right: r.right - (1.0 * s) as i32,
                bottom: h - (3.0 * s) as i32,
            };
            let bg = if bar.dark_text {
                (0.0, 0.0, 0.0, 0.14)
            } else {
                (1.0, 1.0, 1.0, 0.24)
            };
            sf.fill_rrect(&hr, 5.0 * s, bg);
        }
    }

    // 悬停高亮（拖拽期间隐藏原槽位悬停底色，改为目标落位提示）
    if bar.drag.is_none() {
        if let Some(hv) = &bar.hover {
            if bar.active_hit.as_ref() != Some(hv) {
                if let Some(r) = bar.rect_of(hv) {
                    let hr = RECT {
                        left: r.left + (1.0 * s) as i32,
                        top: (3.0 * s) as i32,
                        right: r.right - (1.0 * s) as i32,
                        bottom: h - (3.0 * s) as i32,
                    };
                    let hl = if bar.dark_text {
                        (0.0, 0.0, 0.0, 0.10)
                    } else {
                        (1.0, 1.0, 1.0, 0.18)
                    };
                    sf.fill_rrect(&hr, 5.0 * s, hl);
                }
            }
        }
    }

    // 拖拽时的目标落位胶囊指示（紧贴空出槽位，与释放实际落位 1:1 对齐）
    let accent = accent_from_config(appearance);
    if let Some(drag) = &bar.drag {
        let tr = RECT {
            left: drag.target_rect.left + (1.0 * s) as i32,
            top: (3.0 * s) as i32,
            right: drag.target_rect.right - (1.0 * s) as i32,
            bottom: h - (3.0 * s) as i32,
        };
        let fill_a = if bar.dark_text { 0.16 } else { 0.24 };
        sf.fill_rrect(&tr, 5.0 * s, (accent.0, accent.1, accent.2, fill_a));
        sf.stroke_rrect(&tr, 5.0 * s, (1.1 * s).max(1.0), (accent.0, accent.1, accent.2, 0.78));
    }

    // 左侧：单色徽标 + 前台应用名 + 文件/窗口/前往 菜单；右侧：托盘收纳/状态图标/时钟
    let text_shadow = transparent && bar.mode == ColorMode::Glass && !bar.dark_text;
    let popover_progress = bar.popover.as_ref().map(|p| p.visual_progress()).unwrap_or(0.0);
    let app_icons = crate::app::app_icon_cache();
    for (r, hit) in bar.hits.iter() {
        match hit {
            Hit::ProductMenu => {
                let cx = (r.left + r.right) as f32 * 0.5;
                draw_topbar_logo(&mut sf, cx, h as f32 * 0.5, 16.0 * s, text);
            }
            Hit::AppMenu => {
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, &bar.active_app, bar.font_bold, r, text, TextAlign::Center, text_shadow, s);
            }
            Hit::MenuFile => {
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, "文件", bar.font, r, text, TextAlign::Center, text_shadow, s);
            }
            Hit::MenuWindow => {
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, "窗口", bar.font, r, text, TextAlign::Center, text_shadow, s);
            }
            Hit::MenuGo => {
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, "前往", bar.font, r, text, TextAlign::Center, text_shadow, s);
            }
            Hit::TrayToggle => {
                let cx = (r.left + r.right) as f32 * 0.5;
                draw_chevron_animated(&mut sf, cx, h as f32 * 0.5, 11.0 * s, popover_progress, text_dim);
            }
            Hit::TrayIcon(key) => {
                if bar.drag.as_ref().is_some_and(|d| &d.key == key) {
                    continue;
                }
                let cx = bar.tray_draw_center(key).unwrap_or((r.left + r.right) as f32 * 0.5);
                let cy = h as f32 * 0.5;
                if let Some(item) = bar.tray_items.iter().find(|t| &t.key == key) {
                    // 绘制与事件使用同一个已注册实例键。未绑定的旧 UIA 键可能随枚举顺序变化。
                    let attention = item.registration
                        .and(item.uia_key.as_deref())
                        .and_then(|key| tray_icons.attention_visual(key));
                    crate::topbar::tray_popover::draw_shelf_item_icon_with_attention(
                        &mut sf, &mut bar.scratch, bar.font, item, &app_icons, tray_icons, cx, cy, 16.0 * s, !bar.dark_text, s, attention,
                    );
                } else if let Some(p) = tray_icons.get_for_display(key) {
                    sf.draw_tray_icon(&p, cx, cy, 16.0 * s, !bar.dark_text);
                }
            }
            Hit::Ime => {
                // macOS 紧凑输入法微边框胶囊（扣除两侧 item_pad，仅围绕内容宽度居中绘制，保证中/英/ZH 一致且不过宽）
                let cx = (r.left + r.right) / 2;
                let badge_w = ((r.right - r.left) - (16.0 * s).round() as i32).max((22.0 * s).round() as i32);
                let half_w = badge_w / 2;
                let badge = RECT {
                    left: cx - half_w,
                    top: (5.5 * s).round() as i32,
                    right: cx + (badge_w - half_w),
                    bottom: h - (5.5 * s).round() as i32,
                };
                sf.stroke_rrect(&badge, 4.0 * s, 1.0, (text.0, text.1, text.2, 0.42));
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, &bar.status.ime, bar.font, r, text, TextAlign::Center, text_shadow, s);
            }
            Hit::Network => {
                draw_glyph(&mut sf, if bar.status.network { Glyph::Wifi } else { Glyph::WifiOff }, (r.left + r.right) as f32 * 0.5, h as f32 * 0.5, 15.0 * s, text);
            }
            Hit::Brightness => {
                draw_glyph(&mut sf, Glyph::Sun, (r.left + r.right) as f32 * 0.5, h as f32 * 0.5, 15.0 * s, text);
            }
            Hit::Volume => {
                let (vol, mute) = bar.status.volume.unwrap_or((0, false));
                let cx = (r.left + r.right) as f32 * 0.5;
                draw_glyph(&mut sf, if mute || vol == 0 { Glyph::SpeakerMute } else { Glyph::Speaker }, cx, h as f32 * 0.5, 15.0 * s, text);
            }
            Hit::Battery => {
                if let Some((pct, charging)) = bar.status.battery {
                    let cx = r.left as f32 + 16.0 * s;
                    draw_battery_filled(&mut sf, cx, h as f32 * 0.5, 15.0 * s, pct, charging, text);
                    let rc = RECT {
                        left: r.left + (28.0 * s) as i32,
                        top: 0,
                        right: r.right,
                        bottom: h,
                    };
                    draw_transparent_text_aligned(&mut sf, &mut bar.scratch, &format!("{pct}%"), bar.font, &rc, text, TextAlign::Left, text_shadow, s);
                }
            }
            Hit::Control => {
                draw_glyph(&mut sf, Glyph::ControlCenter, (r.left + r.right) as f32 * 0.5, h as f32 * 0.5, 14.0 * s, text);
            }
            Hit::Clock => {
                draw_transparent_text_aligned(&mut sf, &mut bar.scratch, &bar.status.clock, bar.font, r, text, TextAlign::Center, text_shadow, s);
            }
        }
    }

    // 顶部栏拖拽重排时的跟随浮起图标（限定在托盘图标区横向区间内，紧贴抓手偏移跟随鼠标）
    if let Some(drag) = &bar.drag {
        let slots = tray_slots_sorted(&bar.hits);
        let draw_cx = if let (Some((_, first)), Some((_, last))) = (slots.first(), slots.last()) {
            let min_cx = (first.left + first.right) as f32 * 0.5 - 4.0 * s;
            let max_cx = (last.left + last.right) as f32 * 0.5 + 4.0 * s;
            ((drag.x + drag.grab_dx) as f32).clamp(min_cx, max_cx)
        } else {
            (drag.x + drag.grab_dx) as f32
        };
        let half_pill = (12.0 * s).round() as i32;
        let pill = RECT {
            left: (draw_cx.round() as i32) - half_pill,
            top: (3.0 * s) as i32,
            right: (draw_cx.round() as i32) + half_pill,
            bottom: h - (3.0 * s) as i32,
        };
        let pill_bg = if bar.dark_text {
            (1.0, 1.0, 1.0, 0.72)
        } else {
            (0.16, 0.17, 0.20, 0.72)
        };
        sf.fill_rrect(&pill, 6.0 * s, pill_bg);
        sf.stroke_rrect(&pill, 6.0 * s, (1.0 * s).max(1.0), (accent.0, accent.1, accent.2, 0.75));
        if let Some(item) = bar.tray_items.iter().find(|t| t.key == drag.key) {
            crate::topbar::tray_popover::draw_shelf_item_icon(&mut sf, &mut bar.scratch, bar.font, item, &app_icons, tray_icons, draw_cx, h as f32 * 0.5, 17.5 * s, !bar.dark_text, s);
        } else if let Some(p) = tray_icons.get_for_display(&drag.key) {
            sf.draw_tray_icon(&p, draw_cx, h as f32 * 0.5, 17.5 * s, !bar.dark_text);
        }
    }

    // 自动主题让壁纸自然衔接，显式主题保留原有底边层次线
    if bar.mode == ColorMode::Glass && appearance.theme != "system" {
        let line_col = if bar.dark_text { (0.0, 0.0, 0.0, 0.06) } else { (1.0, 1.0, 1.0, 0.04) };
        sf.fill_rect(&RECT { left: 0, top: h - 1, right: w, bottom: h }, line_col);
    }
    drop(sf);
    Some((dc, w, h))
}

/// 顶栏背景半透明，菜单、文字和托盘图标保留各自的 Alpha 与命中区域。
unsafe fn present(hwnd: HWND, dest: HDC, dc: HDC, w: i32, h: i32, appearance: &Appearance) {
    use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
    use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
    use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};
    if appearance.dock_material == "transparent" {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default()
        };
        let _ = UpdateLayeredWindow(hwnd, None, None, Some(&SIZE { cx: w, cy: h }),
            dc, Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
    } else {
        let _ = BitBlt(dest, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    }
}

pub fn paint(hwnd: HWND, bar: &mut TopBar, cfg: &TopbarCfg, appearance: &Appearance, tray_icons: &TrayIconCache) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }
    if let Some((dc, w, h)) = render_buffer(bar, cfg, appearance, tray_icons) {
        unsafe {
            present(hwnd, hdc, dc, w, h, appearance);
        }
    }
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

/// 在鼠标拖拽回调内直接同步刷屏，规避 `handler_busy()` 与 `WM_PAINT` 合并导致的拖影滞后。
pub fn paint_immediate(hwnd: HWND, bar: &mut TopBar, cfg: &TopbarCfg, appearance: &Appearance, tray_icons: &TrayIconCache) {
    if let Some((dc, w, h)) = render_buffer(bar, cfg, appearance, tray_icons) {
        unsafe {
            let wdc = GetDC(hwnd);
            if !wdc.is_invalid() {
                present(hwnd, wdc, dc, w, h, appearance);
                let _ = ReleaseDC(hwnd, wdc);
                let _ = ValidateRect(hwnd, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topbar::color_sync::Rgb;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::GetPixel;
    use windows::Win32::UI::WindowsAndMessaging::*;

    /// 真实分层窗口下切换黑白底窗，验证桌面玻璃实时透出、最大化融合与切回原材质。
    #[test]
    #[ignore = "需交互桌面，短暂覆盖顶部栏"]
    fn native_transparent_topbar() {
        let _lock = crate::win32::FOREGROUND_TEST_LOCK.lock().unwrap();
        let mon = crate::win32::primary_monitor().unwrap();
        let cfg = TopbarCfg::default();
        let mut appearance = Appearance { dock_material: "classic".into(), ..Default::default() };
        let icons = TrayIconCache::default();
        unsafe {
            let make = |style| CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                windows::core::w!("Static"), None, WS_POPUP | WS_VISIBLE | WINDOW_STYLE(style),
                mon.rect.left, mon.rect.top, mon.width(), 180, None, None,
                crate::win32::hinstance(), None,
            ).unwrap();
            let black = make(4);
            let white = make(6);
            let mut bar = TopBar::new(std::ptr::null_mut(), mon, &cfg, &appearance).unwrap();
            appearance = Appearance::default();
            bar.apply_config(&cfg, &appearance);
            bar.layout(&cfg);
            let _ = ShowWindow(bar.hwnd, SW_SHOWNOACTIVATE);
            let read = || {
                for _ in 0..4 { DwmFlush().unwrap(); }
                let dc = GetDC(None);
                let c = GetPixel(dc, mon.rect.left + mon.width()/2, mon.rect.top + 4).0;
                ReleaseDC(None, dc);
                c
            };
            paint_immediate(bar.hwnd, &mut bar, &cfg, &appearance, &icons);
            let light = read();
            let _ = ShowWindow(white, SW_HIDE);
            let dark = read();
            // 背景保持命中，点击不能穿透到桌面。
            let hit = WindowFromPoint(windows::Win32::Foundation::POINT {
                x: mon.rect.left + mon.width() / 2, y: mon.rect.top + 4,
            }) == bar.hwnd;
            bar.set_fused_target(Some(Rgb::new(42, 42, 42)), bar.desktop_base, true);
            paint(bar.hwnd, &mut bar, &cfg, &appearance, &icons);
            let fused = read();
            bar.set_fused_target(None, bar.desktop_base, true);
            paint_immediate(bar.hwnd, &mut bar, &cfg, &appearance, &icons);
            let restored = read();
            appearance.dock_material = "classic".into();
            bar.apply_config(&cfg, &appearance);
            paint_immediate(bar.hwnd, &mut bar, &cfg, &appearance, &icons);
            let classic = read();
            let layered = GetWindowLongPtrW(bar.hwnd, GWL_EXSTYLE) & WS_EX_LAYERED.0 as isize;
            bar.destroy();
            DestroyWindow(white).unwrap();
            DestroyWindow(black).unwrap();
            eprintln!("白底 {light:x} 深底 {dark:x} 融合 {fused:x} 恢复 {restored:x} 磨砂 {classic:x}");
            assert!(hit);
            assert!(light != 0xffffff && light != dark);
            assert_eq!(fused, 0x2a2a2a);
            assert_eq!(restored, dark);
            assert_eq!(layered, 0);
        }
    }
}
