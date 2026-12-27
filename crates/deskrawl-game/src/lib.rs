//! deskrawl_auto 的游戏读取。
//!
//! 本 crate 实现 `docs/game-spec.md`：
//! - M3a：定位游戏安装，解析 `GameAssembly.dll`（PE32+）与 `global-metadata.dat`（IL2CPP metadata
//!   v39），在 DLL 中定位 IL2CPP 元数据注册结构以取得字段偏移，按结构规则识别逻辑类型并生成布局；
//! - M3b：以只读权限连接运行中的游戏，定位并核对逻辑类型的运行时类，读取背包与仓库的一致快照。
//!   常驻连接只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`。
//! - M5a：从 metadata 构建规则引擎的枚举目录，并把快照转换为 `deskrawl_core::Snapshot`。
//! - M5b：从游戏资源文件建立物品目录（资源名与各语言显示名，带来源指纹的缓存），
//!   并在快照中附上物品定义的资源名（`docs/catalog-spec.md`）。
//! - M7：锁定与解锁（`docs/write-spec.md`）。写入时另开带 `PROCESS_VM_WRITE | PROCESS_VM_OPERATION`
//!   的句柄，只写格子或装备实例的 `Locked` 字节与存档系统的待保存标志，用完立即关闭。
//! - M8：托管模式用的只读游戏状态（[`GameConnection::game_state`]）。
//! - M8c：按结构识别进程内执行器的三个批量入口，生成 `actions.json` 条目
//!   （[`discover_executor_entries`]，`docs/executor-spec.md` 第 5 节）。

pub mod assets;
pub mod auxiliary;
mod bytes;
pub mod catalog;
pub mod character;
mod code;
pub mod connection;
mod convert;
mod error;
pub mod executor_entries;
mod farm;
mod game_state;
pub mod icons;
pub mod identify;
pub mod il2cpp;
pub mod install;
pub mod item_catalog;
pub mod layouts;
mod m14_entries;
mod m16_entries;
pub mod managed_entries;
pub mod map_target;
pub mod metadata;
pub mod model;
pub mod obscured;
pub mod pe;
pub mod plan;
pub mod process;
pub mod registration;
pub mod runtime;
pub mod script_layout;
pub mod snapshot;
pub mod storage;
mod sys;
mod wave_plan;
pub mod write;

pub use catalog::enum_catalog;
pub use character::{CharacterEquipment, EquippedSlot};
pub use connection::GameConnection;
pub use error::GameError;
pub use executor_entries::{
    DiscoveredEntry, EntriesError, ExecutorEntries, discover_executor_entries,
    discover_executor_entries_with, discover_save_busy_read,
};
pub use farm::{
    ActiveRunSummary, FarmLogCounts, FarmMapSample, FarmObservedItem, FarmRequirementView,
    FarmSample,
};
pub use game_state::{CarriageAutomation, GameStatus};
pub use identify::{LogicalKey, LogicalTypes, identify};
pub use install::{GameInstall, steam_app_id, steam_build_id};
pub use layouts::{
    Layouts, build_layouts, generate_layouts, generate_layouts_and_entries, sha256_file,
};
pub use m14_entries::discover_m14_actions;
pub use m16_entries::discover_m16_actions;
pub use managed_entries::{ManagedEntriesError, discover_managed_actions};
pub use map_target::MapCandidate;
pub use metadata::Metadata;
pub use model::{
    EnumConstant, FieldInfo, GameModel, MethodInfo, ParameterInfo, TypeInfo, TypeNameFormat,
};
pub use pe::PeImage;
pub use process::{GameProcess, MemoryReader, MemoryWriter, ProcessWriter};
pub use registration::MetadataRegistration;
pub use snapshot::{AssetSource, Snapshot, capture, capture_with_assets};
pub use storage::{StoragePage, StorageState};
pub use wave_plan::{
    WavePlanDefData, WavePlanItem, WavePlanModifier, WavePlanPreview, WavePlanStatus, WavePlanWave,
};
pub use write::{
    ByteOutcome, ByteWrite, LockField, LockSlot, SaveState, compare_and_write, uid_digest,
};
