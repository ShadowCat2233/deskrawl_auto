//! 背包摘要（`docs/executor-spec.md` 第 3.4 节）。

use sha2::{Digest, Sha256};

/// 容器编号：背包。
pub const CONTAINER_INVENTORY: u32 = 0;
/// 容器编号：仓库。
pub const CONTAINER_STORAGE: u32 = 1;

/// 摘要的域分隔前缀；改变算法时必须同时改变前缀，旧摘要就不会与新摘要相等。
const DOMAIN: &[u8] = b"deskrawl-exec/inventory-signature/v1\n";

/// 空背包（没有任何非空格子）的摘要，由 [`inventory_signature`] 对空输入计算得到并在测试中固定。
pub const EMPTY_INVENTORY_SIGNATURE: u64 = 0x82e6_7916_3e41_f99a;

/// 参与摘要的一个格子。字段顺序即摘要中的编码顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotDigest {
    /// 格子序号。
    pub slot: u32,
    /// 容器编号，见 [`CONTAINER_INVENTORY`]、[`CONTAINER_STORAGE`]。
    pub container: u32,
    /// 物品定义编号。
    pub item_def: i32,
    /// 数量；不大于 0 的格子视为空格子，不参与摘要。
    pub count: i32,
    /// 锁定位（实例或格子的 `Locked`）。
    pub locked: bool,
    /// 品质（有实例时取实例品质，否则取物品定义的基础品质）。
    pub rarity: i32,
}

impl SlotDigest {
    /// 是否空格子。
    pub fn is_empty(&self) -> bool {
        self.count <= 0
    }

    fn encode(&self) -> [u8; 21] {
        let mut out = [0u8; 21];
        out[0..4].copy_from_slice(&self.slot.to_le_bytes());
        out[4..8].copy_from_slice(&self.container.to_le_bytes());
        out[8..12].copy_from_slice(&self.item_def.to_le_bytes());
        out[12..16].copy_from_slice(&self.count.to_le_bytes());
        out[16] = u8::from(self.locked);
        out[17..21].copy_from_slice(&self.rarity.to_le_bytes());
        out
    }
}

/// 计算背包摘要：对全部非空格子依次按格子序号、容器、物品定义编号、数量、锁定位、品质
/// 做定长小端编码，连同域前缀一起计算 SHA-256，取前 8 字节按小端解释为 `u64`。
///
/// 格子先按全部字段排序，因此组件与宿主枚举格子的先后顺序不同也得到同一摘要；
/// 物品换到别的格子、换了容器或任一字段变化，摘要都会变化。
pub fn inventory_signature(slots: impl IntoIterator<Item = SlotDigest>) -> u64 {
    let mut list: Vec<SlotDigest> = slots.into_iter().filter(|s| !s.is_empty()).collect();
    list.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN);
    for s in &list {
        hasher.update(s.encode());
    }
    let digest = hasher.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(first)
}
