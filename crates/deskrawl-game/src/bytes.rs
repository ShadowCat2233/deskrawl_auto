//! 带边界检查的小端读取。所有越界访问都返回 [`GameError::OutOfBounds`]。

use crate::error::GameError;

pub(crate) fn slice<'a>(
    data: &'a [u8],
    offset: u64,
    len: u64,
    context: &'static str,
) -> Result<&'a [u8], GameError> {
    let out_of_bounds = || GameError::OutOfBounds {
        context,
        offset,
        len,
        size: data.len() as u64,
    };
    let end = offset.checked_add(len).ok_or_else(out_of_bounds)?;
    let start = usize::try_from(offset).map_err(|_| out_of_bounds())?;
    let end = usize::try_from(end).map_err(|_| out_of_bounds())?;
    data.get(start..end).ok_or_else(out_of_bounds)
}

fn array<const N: usize>(
    data: &[u8],
    offset: u64,
    context: &'static str,
) -> Result<[u8; N], GameError> {
    let bytes = slice(data, offset, N as u64, context)?;
    let mut out = [0u8; N];
    out.copy_from_slice(bytes);
    Ok(out)
}

pub(crate) fn u16_at(data: &[u8], offset: u64, context: &'static str) -> Result<u16, GameError> {
    array(data, offset, context).map(u16::from_le_bytes)
}

pub(crate) fn u32_at(data: &[u8], offset: u64, context: &'static str) -> Result<u32, GameError> {
    array(data, offset, context).map(u32::from_le_bytes)
}

pub(crate) fn u64_at(data: &[u8], offset: u64, context: &'static str) -> Result<u64, GameError> {
    array(data, offset, context).map(u64::from_le_bytes)
}

/// 读取从 `offset` 开始、以 NUL 结尾的字节串（不含 NUL）。找不到 NUL 视为越界。
pub(crate) fn cstr_at<'a>(
    data: &'a [u8],
    offset: u64,
    context: &'static str,
) -> Result<&'a [u8], GameError> {
    let tail = slice(
        data,
        offset,
        (data.len() as u64).saturating_sub(offset),
        context,
    )?;
    match tail.iter().position(|&b| b == 0) {
        Some(end) => Ok(&tail[..end]),
        None => Err(GameError::OutOfBounds {
            context,
            offset,
            len: tail.len() as u64 + 1,
            size: data.len() as u64,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_little_endian_values() {
        let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        assert_eq!(u16_at(&data, 0, "t").unwrap(), 0x0201);
        assert_eq!(u32_at(&data, 4, "t").unwrap(), 0x0807_0605);
        assert_eq!(u64_at(&data, 0, "t").unwrap(), 0x0807_0605_0403_0201);
    }

    #[test]
    fn rejects_out_of_bounds_and_overflow() {
        let data = [0u8; 4];
        assert!(matches!(
            u32_at(&data, 1, "t"),
            Err(GameError::OutOfBounds {
                offset: 1,
                len: 4,
                size: 4,
                ..
            })
        ));
        assert!(slice(&data, u64::MAX, 2, "t").is_err());
        assert!(u16_at(&data, 3, "t").is_err());
    }

    #[test]
    fn cstr_requires_terminator() {
        let data = b"ab\0cd";
        assert_eq!(cstr_at(data, 0, "t").unwrap(), b"ab");
        assert!(cstr_at(data, 3, "t").is_err());
        assert!(cstr_at(data, 9, "t").is_err());
    }
}
