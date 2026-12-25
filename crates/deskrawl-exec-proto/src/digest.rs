//! 入口代码摘要：组件（读进程内存）与适配包生成器（读磁盘文件）必须用同一算法。
//!
//! 取方法入口处固定 [`CODE_DIGEST_LEN`] 字节，计算 SHA-256 并保留前 16 字节，
//! 以 32 个小写十六进制字符表示，与 `actions.json` 的 `code_sha256_16` 字段一致。
//! 固定长度而不依赖 `.pdata` 或反汇编，是因为进程内组件没有可靠的函数边界信息，
//! 两端只有长度一致才能得到同一个摘要。

use sha2::{Digest, Sha256};

/// 参与摘要的入口代码字节数。
pub const CODE_DIGEST_LEN: usize = 64;

/// 摘要的十六进制字符数。
pub const CODE_DIGEST_HEX_LEN: usize = 32;

/// 计算入口代码摘要。`code` 不足 [`CODE_DIGEST_LEN`] 字节时返回 `None`：
/// 读取被截断时宁可拒绝，也不能对残缺数据得出一个“看似可比较”的摘要。
#[must_use]
pub fn code_digest_hex(code: &[u8]) -> Option<String> {
    let window = code.get(..CODE_DIGEST_LEN)?;
    let digest = Sha256::digest(window);
    Some(
        digest
            .iter()
            .take(CODE_DIGEST_HEX_LEN / 2)
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}
