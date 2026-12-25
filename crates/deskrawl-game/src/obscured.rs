//! 词条数值防篡改包装类型的解码（`docs/game-spec.md` 第 3.5 节）。
//!
//! 算法由 `GameAssembly.dll` 中“包装类型 → 浮点数”转换方法所调用的实例取值方法反汇编得出，
//! 推导过程见 `docs/game-types.md`。包装结构有四个相关的 32 位字段：完整性校验值、隐藏值、
//! 当前密钥与诱饵值。
//!
//! - 解码：交换隐藏值的第 1、2 字节（从 0 计，小端），再与密钥异或，结果按 IEEE-754 单精度解释；
//! - 校验：对解码结果的 4 个小端字节做变体 FNV-1a（偏移基与乘数见下方常量），最后把最低位
//!   置 1，必须等于校验值；
//! - 三个字段全为 0 表示从未赋值的默认结构，游戏取值时会就地重新初始化为 0.0，这里直接视为 0.0。

/// 变体 FNV-1a 的初始值。
const HASH_BASIS: u32 = 0x811C_9DC6;
/// 变体 FNV-1a 的乘数。
const HASH_PRIME: u32 = 0x0100_0192;

/// 包装结构中各字段相对结构起点的偏移（来自 M3a 布局）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObscuredFloatLayout {
    /// 完整性校验值。
    pub hash: usize,
    /// 隐藏值。
    pub hidden: usize,
    /// 当前密钥。
    pub key: usize,
    /// 诱饵值（只在游戏的作弊检测开启时写入，不参与解码）。
    pub fake: usize,
}

/// 完整性校验失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegrityError {
    /// 结构中的校验值。
    pub stored: u32,
    /// 按解码结果计算的校验值。
    pub computed: u32,
}

impl std::fmt::Display for IntegrityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "完整性校验失败：存储值 0x{:08X}，计算值 0x{:08X}",
            self.stored, self.computed
        )
    }
}

/// 解码结果的完整性校验值。
pub fn integrity_hash(bits: u32) -> u32 {
    let mut hash = HASH_BASIS;
    for byte in bits.to_le_bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(HASH_PRIME);
    }
    hash | 1
}

/// 由隐藏值与密钥得到浮点数的位模式。
pub fn decrypt_bits(hidden: u32, key: u32) -> u32 {
    let [b0, b1, b2, b3] = hidden.to_le_bytes();
    u32::from_le_bytes([b0, b2, b1, b3]) ^ key
}

/// 由浮点数位模式与密钥得到隐藏值（解码的逆运算，用于测试与自检）。
pub fn encrypt_bits(bits: u32, key: u32) -> u32 {
    let [b0, b1, b2, b3] = (bits ^ key).to_le_bytes();
    u32::from_le_bytes([b0, b2, b1, b3])
}

/// 解码并校验。
pub fn decode(hash: u32, hidden: u32, key: u32) -> Result<f32, IntegrityError> {
    if hash == 0 && hidden == 0 && key == 0 {
        return Ok(0.0);
    }
    let bits = decrypt_bits(hidden, key);
    let computed = integrity_hash(bits);
    if computed != hash {
        return Err(IntegrityError {
            stored: hash,
            computed,
        });
    }
    Ok(f32::from_bits(bits))
}

/// 从结构的原始字节解码。`raw` 必须覆盖布局中的全部字段，否则返回 `None`。
pub fn decode_raw(raw: &[u8], layout: &ObscuredFloatLayout) -> Option<Result<f32, IntegrityError>> {
    let word = |at: usize| -> Option<u32> {
        let bytes = raw.get(at..at + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    Some(decode(
        word(layout.hash)?,
        word(layout.hidden)?,
        word(layout.key)?,
    ))
}

/// `ObscuredInt` 的解码（M11a，`docs/m11a-spike.md` 第 5 节）：`value = (hidden - key) ^ key`，
/// 校验与 `ObscuredFloat` 相同（对 4 字节做变体 FNV-1a，最低位置 1）。
pub fn decode_int(hash: u32, hidden: u32, key: u32) -> Result<i32, IntegrityError> {
    if hash == 0 && hidden == 0 && key == 0 {
        return Ok(0);
    }
    let bits = hidden.wrapping_sub(key) ^ key;
    let computed = integrity_hash(bits);
    if computed != hash {
        return Err(IntegrityError {
            stored: hash,
            computed,
        });
    }
    Ok(bits as i32)
}

/// `ObscuredInt` 的加密（解码的逆运算，用于测试）：返回 `(校验值, 隐藏值)`。
pub fn encrypt_int(value: i32, key: u32) -> (u32, u32) {
    let bits = value as u32;
    (integrity_hash(bits), (bits ^ key).wrapping_add(key))
}

/// `ObscuredLong` 的校验值：低 4 字节的变体 FNV 结果算术右移 2 位，异或高 4 字节的变体 FNV
/// 结果（最低位置 1）。
pub fn integrity_hash_long(bits: u64) -> u32 {
    let bytes = bits.to_le_bytes();
    let mut low = HASH_BASIS;
    for byte in &bytes[..4] {
        low = (low ^ u32::from(*byte)).wrapping_mul(HASH_PRIME);
    }
    let mut high = HASH_BASIS;
    for byte in &bytes[4..] {
        high = (high ^ u32::from(*byte)).wrapping_mul(HASH_PRIME);
    }
    (((low as i32) >> 2) as u32) ^ (high | 1)
}

/// `ObscuredLong` 的解码：与 `ObscuredInt` 相同的 `(hidden - key) ^ key`，校验方式见上。
pub fn decode_long(hash: u32, hidden: u64, key: u64) -> Result<i64, IntegrityError> {
    if hash == 0 && hidden == 0 && key == 0 {
        return Ok(0);
    }
    let bits = hidden.wrapping_sub(key) ^ key;
    let computed = integrity_hash_long(bits);
    if computed != hash {
        return Err(IntegrityError {
            stored: hash,
            computed,
        });
    }
    Ok(bits as i64)
}

/// `ObscuredLong` 的加密（解码的逆运算，用于测试）：返回 `(校验值, 隐藏值)`。
pub fn encrypt_long(value: i64, key: u64) -> (u32, u64) {
    let bits = value as u64;
    (integrity_hash_long(bits), (bits ^ key).wrapping_add(key))
}

/// `ObscuredDouble` 的校验值：位模式的中间 32 位加常量，再加高低 32 位异或值的 31 倍。
fn integrity_hash_double(bits: u64) -> u32 {
    let lo = bits as u32;
    let hi = (bits >> 32) as u32;
    let mid = ((bits >> 16) & 0xFFFF_FFFF) as u32;
    mid.wrapping_add(0x7E37_79B9)
        .wrapping_add((hi ^ lo).wrapping_mul(0x1F))
}

/// `ObscuredDouble` 的解码（M11a）：隐藏值 8 字节按 `[1,0,2,3,7,4,6,5]` 置换后与密钥异或。
pub fn decode_double(hash: u32, hidden: u64, key: u64) -> Result<f64, IntegrityError> {
    if hash == 0 && hidden == 0 && key == 0 {
        return Ok(0.0);
    }
    let p = hidden.to_le_bytes();
    let q = [p[1], p[0], p[2], p[3], p[7], p[4], p[6], p[5]];
    let bits = u64::from_le_bytes(q) ^ key;
    let computed = integrity_hash_double(bits);
    if computed != hash {
        return Err(IntegrityError {
            stored: hash,
            computed,
        });
    }
    Ok(f64::from_bits(bits))
}

/// `ObscuredDouble` 的加密（解码的逆运算，用于测试）：返回 `(校验值, 隐藏值)`。
pub fn encrypt_double(value: f64, key: u64) -> (u32, u64) {
    let bits = value.to_bits();
    let q = (bits ^ key).to_le_bytes();
    let p = [q[1], q[0], q[2], q[3], q[5], q[7], q[6], q[4]];
    (integrity_hash_double(bits), u64::from_le_bytes(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_values() {
        for (value, key) in [
            (1.05f32, 0x1234_5678u32),
            (-3.5, 0xDEAD_BEEF),
            (0.0, 0x0BAD_F00D),
            (123_456.79, 0),
            (f32::MIN_POSITIVE, 0xFFFF_FFFF),
        ] {
            let bits = value.to_bits();
            let hidden = encrypt_bits(bits, key);
            assert_eq!(decrypt_bits(hidden, key), bits);
            let hash = integrity_hash(bits);
            assert_eq!(decode(hash, hidden, key).unwrap().to_bits(), bits);
        }
    }

    #[test]
    fn swaps_middle_bytes() {
        assert_eq!(decrypt_bits(0x4433_2211, 0), 0x4422_3311);
        assert_eq!(encrypt_bits(0x4422_3311, 0), 0x4433_2211);
        assert_eq!(decrypt_bits(0x4433_2211, 0xFF00_00FF), 0xBB22_33EE);
    }

    #[test]
    fn hash_matches_hand_computed_value() {
        // 0.0 的四个字节都是 0：每步只做乘法。
        let mut expected = HASH_BASIS;
        for _ in 0..4 {
            expected = expected.wrapping_mul(HASH_PRIME);
        }
        assert_eq!(integrity_hash(0), expected | 1);
        assert_eq!(integrity_hash(0x3F86_6666) & 1, 1);
    }

    #[test]
    fn detects_integrity_failure() {
        let bits = 2.5f32.to_bits();
        let key = 0x0102_0304;
        let hidden = encrypt_bits(bits, key);
        let hash = integrity_hash(bits);
        let err = decode(hash ^ 0x10, hidden, key).unwrap_err();
        assert_eq!(err.computed, hash);
        assert!(err.to_string().contains("完整性校验失败"));
        assert!(decode(hash, hidden ^ 0x100, key).is_err());
    }

    #[test]
    fn default_struct_is_zero() {
        assert_eq!(decode(0, 0, 0).unwrap(), 0.0);
    }

    #[test]
    fn integer_types_round_trip() {
        for (value, key) in [(1i32, 0x78E8_893Fu32), (-42, 1), (1_000_000, 0xDEAD_BEEF)] {
            let (hash, hidden) = encrypt_int(value, key);
            assert_eq!(decode_int(hash, hidden, key).unwrap(), value);
            assert!(decode_int(hash ^ 0x10, hidden, key).is_err());
            assert_eq!(decode_int(0, 0, 0).unwrap(), 0);
        }
        for (value, key) in [(0i64, 0x1234_5678_9ABCu64), (-7, 3), (i64::MAX, 1)] {
            let (hash, hidden) = encrypt_long(value, key);
            assert_eq!(decode_long(hash, hidden, key).unwrap(), value);
            assert!(decode_long(hash ^ 1, hidden, key).is_err());
            assert_eq!(decode_long(0, 0, 0).unwrap(), 0);
        }
        for (value, key) in [
            (0.05f64, 0xABCDu64),
            (10.0, 0),
            (-3.5, 0x1122_3344_5566_7788),
        ] {
            let (hash, hidden) = encrypt_double(value, key);
            assert_eq!(
                decode_double(hash, hidden, key).unwrap().to_bits(),
                value.to_bits()
            );
            assert!(decode_double(hash ^ 2, hidden, key).is_err());
            assert_eq!(decode_double(0, 0, 0).unwrap(), 0.0);
        }
    }

    #[test]
    fn integer_algorithms_match_disassembly() {
        // ObscuredInt：value = (hidden - key) ^ key，校验与 Float 相同。
        let (hash, hidden) = encrypt_int(1, 0x78E8_893F);
        assert_eq!(hidden.wrapping_sub(0x78E8_893F) ^ 0x78E8_893F, 1);
        assert_eq!(integrity_hash(1), hash);
    }

    #[test]
    fn decodes_raw_struct() {
        let layout = ObscuredFloatLayout {
            hash: 0,
            hidden: 4,
            key: 8,
            fake: 12,
        };
        let bits = 1.05f32.to_bits();
        let key = 0x7788_99AAu32;
        let mut raw = Vec::new();
        raw.extend_from_slice(&integrity_hash(bits).to_le_bytes());
        raw.extend_from_slice(&encrypt_bits(bits, key).to_le_bytes());
        raw.extend_from_slice(&key.to_le_bytes());
        raw.extend_from_slice(&0f32.to_le_bytes());
        assert_eq!(decode_raw(&raw, &layout).unwrap().unwrap(), 1.05);
        assert!(decode_raw(&raw[..10], &layout).is_none());
    }
}
