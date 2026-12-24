use subtle::ConstantTimeEq;

const TOKEN_BYTES: usize = 32;

/// 用操作系统安全随机数生成 32 字节令牌，编码为 64 位小写十六进制。
pub(crate) fn generate() -> Result<String, getrandom::Error> {
    let mut raw = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut raw)?;
    Ok(to_lower_hex(&raw))
}

fn to_lower_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// 常量时间比较；长度不同直接判为不等（令牌长度固定，不构成泄露）。
pub(crate) fn matches(expected: &str, provided: &[u8]) -> bool {
    bool::from(expected.as_bytes().ct_eq(provided))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_token_is_64_lowercase_hex() {
        let token = generate().unwrap();
        assert_eq!(token.len(), 64);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    #[test]
    fn generated_tokens_differ() {
        assert_ne!(generate().unwrap(), generate().unwrap());
    }

    #[test]
    fn hex_encoding_is_lowercase() {
        assert_eq!(to_lower_hex(&[0x00, 0x0f, 0xa0, 0xff]), "000fa0ff");
    }

    #[test]
    fn matches_requires_exact_bytes() {
        let token = "00ff";
        assert!(matches(token, b"00ff"));
        assert!(!matches(token, b"00FF"));
        assert!(!matches(token, b"00f"));
        assert!(!matches(token, b"00ff0"));
        assert!(!matches(token, b""));
    }
}
