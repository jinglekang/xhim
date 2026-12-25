use anyhow::{Result, ensure};
use std::path::Path;
use windows::{
    Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
    core::{HSTRING, w},
};

pub(super) fn validate(version: &str) -> Result<()> {
    let parts = version
        .split('.')
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>();
    ensure!(
        matches!(parts.as_deref(), Ok([0..=255, 0..=255, _])),
        "MSI 版本须为 0.0.0 到 255.255.65535 之间的三段数字，当前为 {version}"
    );
    Ok(())
}

pub(super) fn check_engine(path: &Path, version: &str) -> Result<()> {
    let path = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    ensure!(size != 0, "无法读取后台程序的版本资源");
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    let block = data.as_mut_ptr().cast();
    unsafe { GetFileVersionInfoW(&path, None, size, block)? };
    let file_version = format!("{version}.0");
    for (key, expected) in [
        (
            w!(r"\StringFileInfo\080404B0\FileVersion"),
            file_version.as_str(),
        ),
        (w!(r"\StringFileInfo\080404B0\ProductVersion"), version),
    ] {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        // The queried UTF-16 string, including its terminator, borrows the version block.
        unsafe { VerQueryValueW(block, key, &mut ptr, &mut len) }.ok()?;
        ensure!(!ptr.is_null() && len > 0, "后台版本资源缺少文本");
        let value = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
        ensure!(
            String::from_utf16(value)?.trim_end_matches('\0') == expected,
            "后台程序的文件版本或产品版本与 Cargo 版本 {version} 不一致"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_version_must_fit_three_numeric_fields() {
        for version in ["0.0.0", "0.1.0", "255.255.65535"] {
            validate(version).unwrap();
        }
        for version in [
            "0.1",
            "1.2.3.4",
            "1.2.3-beta",
            "1.2.3+build",
            "256.0.0",
            "1.256.0",
            "1.2.65536",
        ] {
            assert!(validate(version).is_err(), "{version}");
        }
    }
}
