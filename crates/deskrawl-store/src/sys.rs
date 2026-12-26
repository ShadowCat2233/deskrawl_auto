//! 本 crate 中唯一调用 Win32 API 的模块。
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::iter;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use zeroize::{Zeroize, Zeroizing};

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
/// 遇到 Windows 杀软/索引器或并发读导致的瞬时占用（ERROR_ACCESS_DENIED=5 / ERROR_SHARING_VIOLATION=32）
/// 时短暂退避重试。
pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let from_wide = to_wide(from);
    let to_wide = to_wide(to);
    for attempt in 0..6u64 {
        // SAFETY: 两个指针都指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区，调用期间有效。
        let ok = unsafe {
            MoveFileExW(
                from_wide.as_ptr(),
                to_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(5 | 32)) && attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10 * (attempt + 1)));
            continue;
        }
        return Err(err);
    }
    Err(io::Error::last_os_error())
}

/// 用 `CryptProtectData` 加密：只有当前 Windows 用户能解密，`entropy` 为附加熵。
pub(crate) fn protect(plain: &[u8], entropy: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(plain)?;
    let extra = blob(entropy)?;
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: input 与 extra 指向调用期间有效、长度正确的只读缓冲区（API 不写入）；
    // 描述、保留参数与提示结构均允许为空；output 为本函数内的有效变量，成功时由系统
    // 以 LocalAlloc 分配，下面复制后用 LocalFree 释放。
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            &extra,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 调用成功，output.pbData 指向 output.cbData 字节的系统缓冲区；复制后立即释放，
    // 之后不再使用该指针。密文无需在返回后清零，直接取出内部 Vec 避免重复拷贝。
    let mut bytes = unsafe { take_blob(&output, false) };
    Ok(std::mem::take(&mut *bytes))
}

/// 用 `CryptUnprotectData` 解密 [`protect`] 的结果；熵不符、他人加密或数据损坏时失败。
pub(crate) fn unprotect(cipher: &[u8], entropy: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    let input = blob(cipher)?;
    let extra = blob(entropy)?;
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: 同 protect；描述输出参数传空表示不需要；output 成功时由系统分配，
    // 在 take_blob 中复制、清零并释放。
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &extra,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 调用成功，output 描述系统分配的明文缓冲区；复制后清零并释放，之后不再使用。
    Ok(unsafe { take_blob(&output, true) })
}

fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "数据过大"))?;
    let pb_data = if bytes.is_empty() {
        // 空切片的 as_ptr() 为悬垂非空指针（0x1），传给 Win32 应使用 null。
        ptr::null_mut()
    } else {
        // API 只读取输入缓冲区，结构体字段类型要求可变指针。
        bytes.as_ptr().cast_mut()
    };
    Ok(CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: pb_data,
    })
}

/// RAII 守卫：无论复制是否成功或发生 unwind，退出作用域时均清零（若 `wipe`）并 `LocalFree`。
struct LocalBlobGuard {
    ptr: *mut u8,
    len: usize,
    wipe: bool,
}

impl Drop for LocalBlobGuard {
    fn drop(&mut self) {
        if self.wipe && !self.ptr.is_null() && self.len > 0 {
            // SAFETY: 由 take_blob 的调用契约保证 ptr 指向 len 字节的可写系统缓冲。
            let data = unsafe { slice::from_raw_parts_mut(self.ptr, self.len) };
            data.zeroize();
        }
        if !self.ptr.is_null() {
            // SAFETY: 缓冲区由 LocalAlloc 分配，文档要求调用方用 LocalFree 释放，只释放一次。
            unsafe { LocalFree(self.ptr.cast()) };
        }
    }
}

/// 复制系统分配的输出缓冲区并用 `LocalFree` 释放；`wipe` 为真时释放前先清零。
///
/// # Safety
///
/// `out.pbData` 必须为空，或指向由 `LocalAlloc` 分配的 `out.cbData` 字节，且之后不再使用。
unsafe fn take_blob(out: &CRYPT_INTEGER_BLOB, wipe: bool) -> Zeroizing<Vec<u8>> {
    if out.pbData.is_null() {
        return Zeroizing::new(Vec::new());
    }
    let guard = LocalBlobGuard {
        ptr: out.pbData,
        len: out.cbData as usize,
        wipe,
    };
    // SAFETY: 由调用方保证 ptr 指向 len 字节的可读缓冲区，guard 在本函数返回前保持其有效。
    let data = unsafe { slice::from_raw_parts(guard.ptr, guard.len) };
    Zeroizing::new(data.to_vec())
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

    #[test]
    fn dpapi_round_trip_requires_same_entropy() {
        let plain = b"test-only plaintext";
        let cipher = protect(plain, b"entropy-a").unwrap();
        assert!(!cipher.is_empty());
        assert!(!cipher.windows(plain.len()).any(|w| w == plain));
        assert_eq!(unprotect(&cipher, b"entropy-a").unwrap().as_slice(), plain);
        assert!(unprotect(&cipher, b"entropy-b").is_err());
        let mut broken = cipher.clone();
        let last = broken.len() - 1;
        broken[last] ^= 0xff;
        assert!(unprotect(&broken, b"entropy-a").is_err());
        assert!(unprotect(b"not dpapi", b"entropy-a").is_err());
    }

    #[test]
    fn empty_blob_uses_null_pointer_and_dpapi_rejects_empty_input() {
        let b = blob(&[]).unwrap();
        assert_eq!(b.cbData, 0);
        assert!(b.pbData.is_null());
        assert!(protect(&[], &[]).is_err());
        let cipher = protect(b"non-empty", &[]).unwrap();
        assert_eq!(unprotect(&cipher, &[]).unwrap().as_slice(), b"non-empty");
    }
}
