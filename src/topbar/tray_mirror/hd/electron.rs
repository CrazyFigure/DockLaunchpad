//! Electron 有时将托盘 PNG 与双倍图放在 app.asar 中。仅按目录索引读取这对图片，
//! 不执行脚本、不解包到磁盘。索引过大、外置资源、异常偏移或尺寸一律跳过。
use super::Group;
use crate::ui::IconPixels;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

pub(super) fn tray_pair(root: &Path) -> Option<Group> {
    let path = root.join("resources/app.asar");
    if path.is_symlink() || !path.is_file() {
        return None;
    }
    super::with_com(|| read_pair(&mut std::fs::File::open(path).ok()?)).flatten()
}

fn read_pair(file: &mut (impl Read + Seek)) -> Option<Group> {
    // Chromium Pickle 前缀包含头部总长度和 JSON 字节数。先校验再分配。
    let mut prefix = [0u8; 16];
    file.read_exact(&mut prefix).ok()?;
    let word = |i: usize| u32::from_le_bytes(prefix[i..i + 4].try_into().unwrap()) as usize;
    let (header, len) = (word(4), word(12));
    if word(0) != 4 || header > 512 * 1024 || header < 8 || len > header - 8 {
        return None;
    }
    let mut buf = vec![0; len];
    file.read_exact(&mut buf).ok()?;
    let index: serde_json::Value = serde_json::from_slice(&buf).ok()?;
    let paths = [
        "/files/main/files/assets/files",
        "/files/assets/files",
        "/files/resources/files",
        "/files",
    ];
    let folder = paths
        .iter()
        .filter_map(|p| index.pointer(p))
        .find(|f| f.get("tray.png").is_some() && f.get("tray@2x.png").is_some())?;
    // PNG 有明确的透明度格式。使用与注册快照相同的 WIC 转换，避免深色图案被误判为已预乘。
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let mut image = |name: &str| -> Option<IconPixels> {
        let entry = folder.get(name)?;
        let offset = entry.get("offset")?.as_str()?.parse::<u64>().ok()?;
        let size = entry.get("size")?.as_u64()?;
        if !(24..=256 * 1024).contains(&size) {
            return None;
        }
        file.seek(SeekFrom::Start(offset.checked_add(header as u64 + 8)?))
            .ok()?;
        let mut png = vec![0; size as usize];
        file.read_exact(&mut png).ok()?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
            return None;
        }
        let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
        if !(16..=96).contains(&w) || png[16..20] != png[20..24] {
            return None;
        }
        super::tray_registry::decode_snapshot(&factory, &png)
    };
    let small = image("tray.png")?;
    let high = image("tray@2x.png")?;
    if high.w != small.w * 2 {
        return None;
    }
    Some(Group {
        high: super::fit_tray_icon(high),
        small: vec![small],
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_truncated_or_oversized_headers() {
        for header in [0u32, 4, 16, u32::MAX] {
            let input = [4, header, 12, 8].map(u32::to_le_bytes).concat();
            assert!(super::read_pair(&mut std::io::Cursor::new(input)).is_none());
        }
    }
}
