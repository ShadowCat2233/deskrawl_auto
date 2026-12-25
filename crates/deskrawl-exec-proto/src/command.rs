use crate::actions::ArmPayload;

/// 分解的品质参数。
///
/// 数值与分解面板四个按钮传入的 0–3 一致；名称只用于内部显示，
/// 某个值能否真正使用由 `actions.json` 分解条目的 `args` 决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rarity {
    /// 0。
    Common = 0,
    /// 1。
    Uncommon = 1,
    /// 2。
    Rare = 2,
    /// 3。
    Epic = 3,
}

impl Rarity {
    /// 全部取值，按数值升序。
    pub const ALL: [Rarity; 4] = [Self::Common, Self::Uncommon, Self::Rare, Self::Epic];

    /// 数值。
    pub fn value(self) -> u32 {
        self as u32
    }

    /// 从数值解析；超出 0–3 返回 `None`。
    pub fn from_value(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Common),
            1 => Some(Self::Uncommon),
            2 => Some(Self::Rare),
            3 => Some(Self::Epic),
            _ => None,
        }
    }
}

/// 命令种类在共享内存中的编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    /// 1：启用，载荷为 [`ArmPayload`]。
    Arm = 1,
    /// 2：探测，不调用游戏方法。
    Probe = 2,
    /// 3：按品质全部分解。
    SalvageAll = 3,
    /// 4：全部出售。
    SellAll = 4,
    /// 5：全部存入。
    DepositAll = 5,
    /// 6：卸载，不调用游戏方法。
    Unload = 6,
}

impl CommandKind {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析；0 与未知值返回 `None`。
    pub fn from_code(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::Arm),
            2 => Some(Self::Probe),
            3 => Some(Self::SalvageAll),
            4 => Some(Self::SellAll),
            5 => Some(Self::DepositAll),
            6 => Some(Self::Unload),
            _ => None,
        }
    }
}

/// 宿主发给组件的命令。
///
/// 协议中没有方法名、token、地址或任意参数：方法身份只来自 `Arm` 时交给组件、
/// 并由组件在进程内核对过的三个条目，之后的命令只能按种类引用它们。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 启用执行器。
    Arm(ArmPayload),
    /// 探测线程与解析结果。
    Probe,
    /// 按品质全部分解。
    SalvageAll {
        /// 品质参数。
        rarity: Rarity,
    },
    /// 全部出售。
    SellAll,
    /// 全部存入。
    DepositAll,
    /// 释放映射、清空缓存。
    Unload,
}

impl Command {
    /// 命令种类。
    pub fn kind(&self) -> CommandKind {
        match self {
            Self::Arm(_) => CommandKind::Arm,
            Self::Probe => CommandKind::Probe,
            Self::SalvageAll { .. } => CommandKind::SalvageAll,
            Self::SellAll => CommandKind::SellAll,
            Self::DepositAll => CommandKind::DepositAll,
            Self::Unload => CommandKind::Unload,
        }
    }

    /// 写入 `arg` 字段的值。
    pub fn arg(&self) -> u32 {
        match self {
            Self::SalvageAll { rarity } => rarity.value(),
            _ => 0,
        }
    }
}
