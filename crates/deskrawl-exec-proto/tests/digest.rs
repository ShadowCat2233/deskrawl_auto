//! 入口代码摘要的测试。

use deskrawl_exec_proto::{CODE_DIGEST_HEX_LEN, CODE_DIGEST_LEN, code_digest_hex};

#[test]
fn digest_uses_only_the_first_fixed_window() {
    let mut code = vec![0x90u8; CODE_DIGEST_LEN + 32];
    let a = code_digest_hex(&code).expect("长度足够");
    code[CODE_DIGEST_LEN + 5] = 0xcc;
    assert_eq!(code_digest_hex(&code).expect("长度足够"), a);
    code[CODE_DIGEST_LEN - 1] = 0xcc;
    assert_ne!(code_digest_hex(&code).expect("长度足够"), a);
}

#[test]
fn digest_is_lowercase_hex_of_expected_length() {
    let digest = code_digest_hex(&[0u8; CODE_DIGEST_LEN]).expect("长度足够");
    assert_eq!(digest.len(), CODE_DIGEST_HEX_LEN);
    assert!(
        digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
}

#[test]
fn digest_of_all_zero_window_is_pinned() {
    // SHA-256 of 64 zero bytes starts with this prefix (cross-checked with an independent tool).
    assert_eq!(
        code_digest_hex(&[0u8; CODE_DIGEST_LEN]).expect("长度足够"),
        "f5a5fd42d16a20302798ef6ed309979b"
    );
}

#[test]
fn short_input_is_rejected() {
    assert!(code_digest_hex(&[0u8; CODE_DIGEST_LEN - 1]).is_none());
    assert!(code_digest_hex(&[]).is_none());
}
