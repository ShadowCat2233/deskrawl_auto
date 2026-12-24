//! 本 crate 中唯一调用 Win32 API 的模块。
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::iter;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

/// 读取 `HKEY_CURRENT_USER\<subkey>` 下的字符串值。值不存在时返回 `Ok(None)`，
/// 其他失败返回 Win32 错误码。
pub(crate) fn read_current_user_string(subkey: &str, value: &str) -> Result<Option<OsString>, u32> {
    let subkey: Vec<u16> = wide(subkey);
    let value: Vec<u16> = wide(value);
    // 值可能在两次调用之间变长，最多重试几次。
    for _ in 0..4 {
        let mut bytes: u32 = 0;
        // SAFETY: 两个字符串指针指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区；pvdata 为空、
        // pcbdata 指向局部变量，表示只查询所需字节数。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut bytes,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(status);
        }
        let mut buffer = vec![0u16; (bytes as usize).div_ceil(2).max(1)];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: pvdata 指向长度为 size 字节的可写缓冲区，pcbdata 指向局部变量并给出该长度；
        // 系统写入不超过 size 字节，并在 size 中返回实际写入的字节数（含结尾 NUL）。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => {
                let len = (size as usize / 2).min(buffer.len());
                let text = &buffer[..len];
                let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                return Ok(Some(OsString::from_wide(&text[..end])));
            }
            ERROR_MORE_DATA => continue,
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(other),
        }
    }
    Err(ERROR_MORE_DATA)
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_value_is_none() {
        let value = read_current_user_string("Software\\deskrawl-auto-test-missing", "Nope");
        assert_eq!(value, Ok(None));
    }

    #[test]
    fn reads_existing_value() {
        // 每个 Windows 用户都有该值。
        let value = read_current_user_string("Control Panel\\International", "sShortDate")
            .unwrap()
            .unwrap();
        assert!(!value.is_empty());
    }
}
