//! deskrawl_auto 进程内执行器的协议（`docs/executor-spec.md` 第 3 节）。
//!
//! 宿主（`deskrawl_auto`）与进程内组件经一块 64 KiB（`SHM_SIZE = 65536`）的命名共享内存一问一答：
//!
//! - [`layout`]：共享内存布局，偏移常量是权威定义；
//! - [`Request`]、[`Response`]、[`Block`]：定长小端编解码，解码对任何输入都不 panic；
//! - [`host_init`]、[`host_begin`]、[`host_cancel`]、[`component_claim`]、[`component_respond`]：
//!   纯函数状态转换，不合法的转换返回错误；
//! - [`inventory_signature`]：宿主与组件共用的背包摘要；
//! - [`ActionsFile`]、[`ArmPayload`]、[`ManagedActions`]、[`ManagedArmPayload`]：`data/actions.json`
//!   模型、校验与批量/托管 `Arm` 载荷。
//!
//! 纯计算：无 I/O、无 `unsafe`、不依赖其他内部 crate。
//!
//! ```
//! use deskrawl_exec_proto::{
//!     Command, Outcome, Request, Response, SHM_SIZE, component_claim, component_respond,
//!     host_begin, host_init,
//! };
//!
//! let mut shm = [0u8; SHM_SIZE];
//! host_init(&mut shm, 4242);
//! let request = Request {
//!     command: Command::Probe,
//!     adapter_digest: [0; 32],
//!     expected_signature: 0,
//!     deadline_ms: 1_000,
//! };
//! let seq = host_begin(&mut shm, &request)?;
//! let claimed = component_claim(&mut shm)?;
//! assert_eq!(claimed.seq, seq);
//! component_respond(&mut shm, &Response::with_outcome(Outcome::Ok))?;
//! assert_eq!(Response::decode(&shm)?.outcome, Outcome::Ok);
//! # Ok::<(), deskrawl_exec_proto::ProtoError>(())
//! ```

#![forbid(unsafe_code)]

mod actions;
mod block;
mod command;
mod digest;
mod error;
pub mod layout;
mod m14;
mod m16;
mod managed;
mod response;
mod signature;

pub use actions::{
    ACTIONS_SCHEMA, ActionKey, ActionsFile, ArmPayload, ClassRef, ExecutorEntry, MAX_FIELD_OFFSET,
    MAX_STRING_LEN, MOVE_ARG_COUNT, MethodSig, MoveKey, Reads, ReceiverRef, SALVAGE_ARG_COUNT,
    SALVAGE_ARG_MAX, SaveBusyRead, TYPE_BOOLEAN, TYPE_INT32, TYPE_INT32_PAIR, TYPE_VOID,
    validate_adapter_id, validate_entries, validate_moves,
};
pub use block::{
    Block, Claimed, Request, State, adapter_digest, component_claim, component_respond, host_begin,
    host_begin_at, host_cancel, host_init,
};
pub use command::{
    AuctionLocalRemoveParams, AuctionUploadParams, Command, CommandKind, CubeTransmuteParams,
    LifeSkillLearnParams, M14QueryKind, M16CraftParams, M16EquipSkillParams, M16IngredientSpec,
    M16MerchantBuyParams, M16QueryKind, MoveDirection, Rarity, TalentAddPointParams,
    validate_map_id,
};
pub use digest::{CODE_DIGEST_HEX_LEN, CODE_DIGEST_LEN, code_digest_hex};
pub use error::{ActionsError, ProtoError};
pub use layout::{
    LEN_MOVE_FIELDS, LEN_PARAM_WORDS, LEN_RESERVED_180, MAGIC, MAP_ID_CAPACITY, OFF_MAP_ID,
    OFF_MAP_ID_LEN, OFF_MOVE_COUNT, OFF_MOVE_DIR, OFF_MOVE_FROM, OFF_MOVE_TO, OFF_PARAM_0,
    OFF_PARAM_1, OFF_PARAM_2, OFF_PARAM_3, OFF_RESERVED_180, OFF_RESULT_LEN, OFF_RESULT_TEXT,
    PROTOCOL_VERSION, RESULT_CAPACITY, RESULT_MAX_JSON, SHM_SIZE, ShmBuf,
};
pub use m14::{
    M14Actions, M14ArmPayload, M14Constants, M14FieldSpec, M14MethodKey, M14SingletonKey,
    m14_field_specs, validate_m14, validate_m14_method_sig,
};
pub use m16::{
    M16Actions, M16ArmPayload, M16Constants, M16FieldSpec, M16MethodKey, M16SingletonKey,
    m16_field_specs, validate_m16,
};
pub use managed::{
    FieldKey, ManagedActions, ManagedArmPayload, ManagedConstants, ManagedFieldRead, ManagedKey,
    ManagedMethodMode, ManagedSingleton, SingletonKey, validate_managed,
};
pub use response::{
    ComponentVersion, FailureReason, Outcome, RefusedReason, Response, truncate_utf16,
};
pub use signature::{
    CONTAINER_INVENTORY, CONTAINER_STORAGE, EMPTY_INVENTORY_SIGNATURE, SlotDigest,
    inventory_signature,
};
