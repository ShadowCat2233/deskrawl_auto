//! 本 crate 中唯一调用 Win32 API 的模块。
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::iter;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

/// 当前用户的 `FOLDERID_LocalAppData` 路径；失败时返回 HRESULT。
pub(crate) fn local_app_data() -> Result<PathBuf, i32> {
    let mut raw: *mut u16 = ptr::null_mut();
    // SAFETY: rfid 指向静态 GUID；htoken 为空表示当前用户；ppszpath 指向本函数内的有效指针变量。
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KF_FLAG_DEFAULT as u32,
            ptr::null_mut(),
            &mut raw,
        )
    };
    let result = if hr >= 0 && !raw.is_null() {
        let mut len = 0usize;
        // SAFETY: 调用成功时 raw 指向以 NUL 结尾的 UTF-16 字符串，释放前一直有效；
        // 逐个读取直到 NUL，不越过结尾，随后按该长度建立切片并立即复制。
        let wide = unsafe {
            while *raw.add(len) != 0 {
                len += 1;
            }
            slice::from_raw_parts(raw, len)
        };
        Ok(PathBuf::from(OsString::from_wide(wide)))
    } else {
        Err(hr)
    };
    // SAFETY: 文档要求无论调用成功与否都用 CoTaskMemFree 释放该指针；空指针同样允许。
    // 上面的切片已复制进 OsString，释放后不再使用。
    unsafe { CoTaskMemFree(raw.cast_const().cast()) };
    result
}

/// 以 `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` 把 `from` 替换为 `to`。
pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let from_wide = to_wide(from);
    let to_wide = to_wide(to);
    // SAFETY: 两个指针都指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区，调用期间有效。
    let ok = unsafe {
        MoveFileExW(
            from_wide.as_ptr(),
            to_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_app_data_is_absolute_existing_directory() {
        let path = local_app_data().unwrap();
        assert!(path.is_absolute());
        assert!(path.is_dir());
    }
}
