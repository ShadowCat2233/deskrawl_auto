//! 进程内执行器宿主端（`docs/executor-spec.md` 第 8 节）。
//!
//! 本模块为纯安全 Rust：Win32 钩子、共享内存、消息投递与模块枚举全部经 [`crate::sys`] 完成，
//! 并通过 [`Executor`] / [`ExecSession`] trait 隔离以便用假实现完整测试。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use deskrawl_exec_proto::{
    Block, Command, ComponentVersion, Outcome, PROTOCOL_VERSION, Request, Response, SHM_SIZE,
    ShmBuf, State, host_begin, host_begin_at, host_init,
};
use deskrawl_managed::{BulkAction, BulkMode, BulkOutcome};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::sys;

/// 随发布包置于程序旁的执行器 DLL 文件名。
pub const EXECUTOR_DLL: &str = "deskrawl_executor.dll";
/// 随发布包置于程序旁的执行器 DLL SHA-256 清单文件名。
pub const EXECUTOR_SHA256: &str = "deskrawl_executor.dll.sha256";
/// `ExecReceipt` 结构版本号。
pub const EXEC_RECEIPT_SCHEMA: u32 = 1;
/// 请求投递后等待组件领取的超时时间（超时则撤销）。
pub const CLAIM_TIMEOUT: Duration = Duration::from_secs(2);
/// 组件领取后等待完成的超时时间（超时记为 `unknown`）。
pub const DONE_TIMEOUT: Duration = Duration::from_secs(10);
/// 卸载请求等待时间。
pub const UNLOAD_TIMEOUT: Duration = Duration::from_secs(2);
/// 轮询共享内存状态的时间间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// 卸载后确认模块消失的最大轮询次数与间隔。
const MODULE_GONE_POLLS: usize = 10;
const MODULE_GONE_INTERVAL: Duration = Duration::from_millis(50);
/// 每个会话预留的请求序号步长（长驻宿主跨会话严格递增，避免组件把新请求误判为重放）。
const SEQ_STRIDE: u64 = 16;

/// 执行器宿主侧错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    /// 组件 DLL 或其校验清单缺失、无效或哈希不符。
    #[error("{0}")]
    Dll(String),
    /// 目标进程窗口或钩子不可用。
    #[error("{0}")]
    Hook(String),
    /// 共享内存或协议错误。
    #[error("{0}")]
    Protocol(String),
}

/// 一次命令投递与等待的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// 组件在截止时间内写回了合法响应。
    Responded(Response),
    /// 领取超时且宿主成功撤销（组件未执行）。
    NotClaimed,
    /// 组件已领取但在完成超时内未返回（结果未知，不得重试）。
    TimedOut,
}

/// 关闭执行会话的报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseReport {
    /// `Unload` 命令是否收到 `Ok` 响应。
    pub unload_ok: bool,
    /// 钩子移除后组件 DLL 是否已从目标进程模块列表中消失；无法查询时为 `None`。
    pub module_gone: Option<bool>,
    /// 关闭过程中的说明（仅在异常时有值）。
    pub detail: Option<String>,
}

/// 一次挂接会话（对应一次 `Arm` → 命令 → `Unload`）。
pub trait ExecSession: Send {
    /// 发送一条请求并按超时等待响应。
    fn send(
        &mut self,
        request: &Request,
        claim_timeout: Duration,
        done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError>;

    /// 会话是否仍健康（共享内存未卡在 Requested/Executing 且钩子仍在）。
    fn is_healthy(&self) -> bool {
        true
    }

    /// 发送 `Unload` 并移除钩子，确认组件模块是否卸载。
    fn close(self: Box<Self>) -> CloseReport;
}

/// 宿主侧执行器抽象（生产实现为 [`Win32Executor`]，测试可用假实现）。
pub trait Executor: Send + Sync {
    /// 鼠标左键当前是否按下（拖拽状态信号找到前的保护，D-023）。
    fn mouse_left_down(&self) -> bool;

    /// 当前单调毫秒时钟（与组件一致）。
    fn monotonic_ms(&self) -> u64;

    /// 目标进程是否有可见的无所有者顶层窗口。
    fn window_available(&self, pid: u32) -> Result<(), ExecError>;

    /// 校验程序旁的 `deskrawl_executor.dll` 与其清单 SHA-256；拒绝其他路径。
    fn verify_dll(&self, executable: &Path) -> Result<(PathBuf, String), ExecError>;

    /// 创建共享内存、加载 DLL、校验版本并安装 `WH_GETMESSAGE` 钩子。
    fn open_session(&self, pid: u32, dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError>;
}

/// 基于 Win32 与 `deskrawl_executor.dll` 的真实执行器。
#[derive(Debug, Default)]
pub struct Win32Executor {
    /// 进程级单调递增序号游标：每次新建会话分配不重叠的一段序号，防止长驻宿主同 PID 时
    /// 组件的 `last_seq` 导致后续请求被当作重放丢弃。
    next_seq: AtomicU64,
}

impl Win32Executor {
    /// 创建真实执行器。
    pub fn new() -> Self {
        Self {
            next_seq: AtomicU64::new(0),
        }
    }
}

impl Executor for Win32Executor {
    fn mouse_left_down(&self) -> bool {
        sys::mouse_left_down()
    }

    fn monotonic_ms(&self) -> u64 {
        sys::monotonic_ms()
    }

    fn window_available(&self, pid: u32) -> Result<(), ExecError> {
        sys::find_window(pid).map(|_| ()).map_err(ExecError::Hook)
    }

    fn verify_dll(&self, executable: &Path) -> Result<(PathBuf, String), ExecError> {
        let dir = executable
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| ExecError::Dll("无法确定程序所在目录".to_owned()))?;
        let dll = dir.join(EXECUTOR_DLL);
        let manifest = dir.join(EXECUTOR_SHA256);
        let digest = verify_dll_sha256(&dll, &manifest)?;
        Ok((dll, digest))
    }

    fn open_session(&self, pid: u32, dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError> {
        // 再次强制检查文件名，避免调用方传入非程序旁的组件路径。
        if dll_path.file_name().and_then(|n| n.to_str()) != Some(EXECUTOR_DLL) {
            return Err(ExecError::Dll(format!("只允许加载程序旁的 {EXECUTOR_DLL}")));
        }
        let target = sys::find_window(pid).map_err(ExecError::Hook)?;
        let host_pid = std::process::id();
        let shm = sys::HostShm::create_new(host_pid).map_err(ExecError::Protocol)?;
        let library = sys::ExecutorLibrary::load(dll_path).map_err(ExecError::Dll)?;
        let version = ComponentVersion::from_u32(library.version());
        if version.major == 0 && version.minor == 0 && version.patch == 0 {
            return Err(ExecError::Dll("执行器组件版本号无效".to_owned()));
        }
        let first_seq = self
            .next_seq
            .fetch_add(SEQ_STRIDE, Ordering::Relaxed)
            .checked_add(1)
            .ok_or_else(|| ExecError::Protocol("执行器请求序号已耗尽".to_owned()))?;
        let mut local: ShmBuf = [0u8; SHM_SIZE];
        // 保持 Idle 时序号为 (0, 0) 以满足协议校验，首次 send 时经 host_begin_at 跳至 first_seq。
        host_init(&mut local, host_pid);
        shm.publish(&local);
        // 共享内存就绪后再安装钩子，保证回调触发时不会看到未初始化内存。
        let hook = library.install_hook(target).map_err(ExecError::Hook)?;
        Ok(Box::new(Win32Session {
            pid,
            host_pid,
            shm,
            _library: library,
            hook: Some(hook),
            local,
            first_seq: Some(first_seq),
            poisoned: false,
        }))
    }
}

struct Win32Session {
    pid: u32,
    host_pid: u32,
    shm: sys::HostShm,
    hook: Option<sys::HookHandle>,
    /// 持有 DLL 引用直到钩子卸载完毕，防止卸载顺序错误。
    _library: sys::ExecutorLibrary,
    local: ShmBuf,
    /// 本会话首条请求使用的起始序号；首条发出后置 `None`，后续由 `host_begin` 递增。
    first_seq: Option<u64>,
    /// 传输/超时/协议异常后置 `true`，提示上层关闭并重建长驻会话。
    poisoned: bool,
}

impl Win32Session {
    fn wait_for(
        &mut self,
        seq: u64,
        claim_timeout: Duration,
        done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError> {
        let start = sys::monotonic_ms();
        let claim_deadline =
            start.saturating_add(u64::try_from(claim_timeout.as_millis()).unwrap_or(u64::MAX));
        let done_deadline =
            start.saturating_add(u64::try_from(done_timeout.as_millis()).unwrap_or(u64::MAX));
        let mut claimed = false;

        loop {
            let state = self.shm.state();
            if state == State::Done.code() {
                let snap = self.shm.snapshot();
                let block = Block::decode(&snap)
                    .map_err(|e| ExecError::Protocol(format!("响应块解码失败：{e}")))?;
                if block.done_seq != seq {
                    return Err(ExecError::Protocol(format!(
                        "响应序号不符（期望 {seq}，实际 {}）",
                        block.done_seq
                    )));
                }
                let response = Response::decode(&snap)
                    .map_err(|e| ExecError::Protocol(format!("响应解码失败：{e}")))?;
                self.local = snap;
                return Ok(SendOutcome::Responded(response));
            }
            let now = sys::monotonic_ms();
            if state == State::Requested.code() {
                if !claimed && now >= claim_deadline {
                    if self.shm.cancel() {
                        // 刷新本地副本以便后续诊断，不再投递新请求。
                        self.local = self.shm.snapshot();
                        return Ok(SendOutcome::NotClaimed);
                    }
                    // CAS 失败说明组件恰好领取，进入完成等待阶段。
                    claimed = true;
                }
            } else if state == State::Executing.code() {
                claimed = true;
                if now >= done_deadline {
                    return Ok(SendOutcome::TimedOut);
                }
            } else {
                return Err(ExecError::Protocol(format!(
                    "共享内存处于意外状态：{state}"
                )));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl ExecSession for Win32Session {
    fn send(
        &mut self,
        request: &Request,
        claim_timeout: Duration,
        done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError> {
        let Some(hook) = &self.hook else {
            return Err(ExecError::Hook("执行器钩子已关闭".to_owned()));
        };
        let seq = match self.first_seq {
            Some(first) => {
                let s = host_begin_at(&mut self.local, request, first).map_err(|e| {
                    self.poisoned = true;
                    ExecError::Protocol(format!("构造请求失败：{e}"))
                })?;
                self.first_seq = None;
                s
            }
            None => host_begin(&mut self.local, request).map_err(|e| {
                self.poisoned = true;
                ExecError::Protocol(format!("构造请求失败：{e}"))
            })?,
        };
        self.shm.publish(&self.local);
        if let Err(err) = hook.post(self.host_pid) {
            self.poisoned = true;
            return Err(ExecError::Hook(err));
        }
        let outcome = self.wait_for(seq, claim_timeout, done_timeout);
        if !matches!(outcome, Ok(SendOutcome::Responded(_))) {
            self.poisoned = true;
        }
        outcome
    }

    fn is_healthy(&self) -> bool {
        self.hook.is_some() && !self.poisoned
    }

    fn close(mut self: Box<Self>) -> CloseReport {
        let mut details = Vec::new();
        let unload_req = Request {
            command: Command::Unload,
            adapter_digest: [0; 32],
            expected_signature: 0,
            deadline_ms: sys::monotonic_ms().saturating_add(UNLOAD_TIMEOUT.as_millis() as u64),
        };
        let unload_ok = match self.send(&unload_req, UNLOAD_TIMEOUT, UNLOAD_TIMEOUT) {
            Ok(SendOutcome::Responded(r)) => r.outcome == Outcome::Ok,
            Ok(SendOutcome::NotClaimed) => {
                details.push("Unload 请求未被领取".to_owned());
                false
            }
            Ok(SendOutcome::TimedOut) => {
                details.push("Unload 请求超时".to_owned());
                false
            }
            Err(e) => {
                details.push(format!("Unload 失败：{e}"));
                false
            }
        };
        // 先移除钩子，再释放 DLL 与共享内存，确保回调不再被投递。
        drop(self.hook.take());
        let mut module_gone = None;
        for _ in 0..MODULE_GONE_POLLS {
            match sys::module_present(self.pid, EXECUTOR_DLL) {
                Ok(false) => {
                    module_gone = Some(true);
                    break;
                }
                Ok(true) => {
                    module_gone = Some(false);
                    thread::sleep(MODULE_GONE_INTERVAL);
                }
                Err(e) => {
                    details.push(e);
                    break;
                }
            }
        }
        CloseReport {
            unload_ok,
            module_gone,
            detail: (!details.is_empty()).then(|| details.join("；")),
        }
    }
}

/// 校验执行器 DLL 与其随包 SHA-256 清单是否一致。
///
/// 清单格式：`<64 位小写十六进制><两个空格>deskrawl_executor.dll`（允许尾部 LF 或 CRLF）。
pub fn verify_dll_sha256(dll_path: &Path, manifest_path: &Path) -> Result<String, ExecError> {
    if dll_path.file_name().and_then(|n| n.to_str()) != Some(EXECUTOR_DLL) {
        return Err(ExecError::Dll(format!(
            "拒绝从非标准文件名加载：{EXECUTOR_DLL}"
        )));
    }
    let manifest_text = std::fs::read_to_string(manifest_path)
        .map_err(|e| ExecError::Dll(format!("缺少执行器校验清单 {EXECUTOR_SHA256}：{e}")))?;
    let expected = parse_dll_manifest(&manifest_text)?;
    let actual = sha256_file(dll_path)
        .map_err(|e| ExecError::Dll(format!("无法读取执行器组件 {EXECUTOR_DLL}：{e}")))?;
    if actual != expected {
        return Err(ExecError::Dll(
            "执行器组件 SHA-256 与随包清单不一致".to_owned(),
        ));
    }
    Ok(actual)
}

fn parse_dll_manifest(text: &str) -> Result<String, ExecError> {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    let Some((hash, name)) = trimmed.split_once("  ") else {
        return Err(ExecError::Dll(format!("{EXECUTOR_SHA256} 格式无效")));
    };
    if name != EXECUTOR_DLL
        || hash.len() != 64
        || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ExecError::Dll(format!(
            "{EXECUTOR_SHA256} 内容无效（应为 64 位小写十六进制 SHA-256 与 {EXECUTOR_DLL}）"
        )));
    }
    Ok(hash.to_owned())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// 协议版本号打包格式（用于检查）。
pub const fn expected_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

/// 执行回执中的检查项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecCheck {
    /// 检查名。
    pub check: &'static str,
    /// 是否通过。
    pub ok: bool,
    /// 失败时的中文说明。
    pub detail: Option<String>,
}

/// 执行回执中的游戏信息（不含内存地址或偏移）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecGameInfo {
    /// 游戏进程编号。
    pub pid: Option<u32>,
    /// 游戏版本构建号。
    pub game_build: Option<String>,
    /// 适配包标识（本机模式为 `local`）。
    pub adapter_id: String,
    /// 角色模式原始值。
    pub character_mode: Option<i64>,
    /// 是否在线角色。
    pub online: Option<bool>,
}

/// 执行回执中的备份信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecBackupInfo {
    /// 备份 ID。
    pub id: String,
    /// 备份路径。
    pub path: String,
    /// 文件数。
    pub files: usize,
    /// 总字节数。
    pub bytes: u64,
}

/// 进程内执行器单次调用的回执（`docs/executor-spec.md` 第 8 节）。
///
/// 遵守约定：`schema: 1`、`kind: "executor"`、`source: "executor"`，与 M7 `applied_before()` 隔离；
/// 不含任何内存地址、偏移，uid 仅留摘要（本回执无需包含任何 uid）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecReceipt {
    /// 回执 schema，固定为 1。
    pub schema: u32,
    /// 回执 ID。
    pub id: String,
    /// 固定为 `"executor"`，用于前端与统计过滤。
    pub kind: &'static str,
    /// 固定为 `"executor"`，避免计入 M7 锁定回执统计。
    pub source: &'static str,
    /// 托管轮次 ID（若来自托管）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_id: Option<String>,
    /// 执行模式。
    pub mode: BulkMode,
    /// 批量动作。
    pub action: BulkAction,
    /// 分解品质（仅分解）。
    pub rarity: Option<String>,
    /// 游戏信息。
    pub game: ExecGameInfo,
    /// 是否允许在线角色。
    pub allow_online: bool,
    /// 会话是否确认未拖拽物品。
    pub drag_confirmed: bool,
    /// D-024：背包一致性由宿主前后只读核对。
    pub signature_checked_by: &'static str,
    /// 存档备份（每次 `apply`/`test` 前单独备份）。
    pub backup: Option<ExecBackupInfo>,
    /// 执行前宿主侧计算的背包摘要。
    pub before_signature: Option<String>,
    /// 执行后宿主侧计算的背包摘要。
    pub after_signature: Option<String>,
    /// 前置检查明细。
    pub preconditions: Vec<ExecCheck>,
    /// 执行结果。
    pub outcome: BulkOutcome,
    /// 组件返回的两个整数（分解件数或存入/未放入格数）。
    pub returned: Option<(i32, i32)>,
    /// 异常文本（若有）。
    pub exception: Option<String>,
    /// 中文说明或拒绝原因。
    pub detail: Option<String>,
    /// 组件版本号。
    pub component_version: Option<String>,
    /// 组件报告的线程核对是否通过。
    pub main_thread_ok: Option<bool>,
    /// 组件耗时（微秒）。
    pub elapsed_us: Option<u32>,
    /// 卸载命令是否成功。
    pub unload_ok: Option<bool>,
    /// 组件模块是否已从游戏进程消失。
    pub module_gone: Option<bool>,
    /// 结果未知时要求用户在游戏中检查。
    pub check_game: bool,
    /// 开始时间（RFC 3339）。
    pub started_at: String,
    /// 结束时间（RFC 3339）。
    pub finished_at: String,
}

impl ExecReceipt {
    /// 转为 JSON。
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// 深度托管原生动作单次回执（`docs/m13-spec.md` 7.3）。
///
/// `kind: "executor_native"` 与批量回执 `"executor"` 及 M7 写入回执区分；不含内存地址、偏移或 uid 明文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeReceipt {
    /// 固定为 1。
    pub schema: u32,
    /// 回执 ID（与 `new_receipt_id` 同格式）。
    pub id: String,
    /// 固定为 `"executor_native"`。
    pub kind: &'static str,
    /// 固定为 `"executor"`（不触发 M7 `applied_before` 统计）。
    pub source: &'static str,
    /// `NativeAction` 标签（snake_case 逻辑名，如 `enter_map`）。
    pub action: String,
    /// 中文摘要（不含内存地址或偏移）。
    pub summary: String,
    /// 托管轮次 ID（可空）。
    pub round_id: Option<String>,
    /// 执行模式。
    pub mode: BulkMode,
    /// 执行前完整存档备份（门禁拒绝时不备份）。
    pub backup: Option<ExecBackupInfo>,
    /// 执行前背包摘要。
    pub before_signature: Option<String>,
    /// 执行后背包摘要。
    pub after_signature: Option<String>,
    /// 组件返回的两个整数。
    pub returned: Option<(i32, i32)>,
    /// 执行结果。
    pub outcome: BulkOutcome,
    /// 托管异常文本。
    pub exception: Option<String>,
    /// 中文说明或拒绝原因。
    pub detail: Option<String>,
    /// `outcome == Unknown` 或 `PartialEquip` 时为 true。
    pub check_game: bool,
    /// 开始时间（RFC 3339）。
    pub started_at: String,
    /// 结束时间（RFC 3339）。
    pub finished_at: String,
    /// 是否允许对在线角色写入。
    pub allow_online: bool,
}

impl NativeReceipt {
    /// 转为 JSON。
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// 将 `NativeAction` 纯映射为协议 `Command`（不含 `ArmManaged`，后者由会话管理发送）。
pub fn native_action_command(action: &deskrawl_managed::NativeAction) -> Command {
    use deskrawl_managed::NativeAction as NA;
    match action {
        NA::PickupGround { max_pickups } => Command::PickupGround {
            max_pickups: *max_pickups,
        },
        NA::CarriageCollect { max_collect } => Command::CarriageCollect {
            max_collect: *max_collect,
        },
        NA::OpenNextChest { min_slot_plus_one } => Command::OpenNextChest {
            min_slot_plus_one: *min_slot_plus_one,
        },
        NA::ReturnTown { cancel } => Command::ReturnTown {
            mode: u32::from(*cancel),
        },
        NA::EnterMap {
            map_id,
            mythic_tier,
            require_town,
        } => Command::EnterMap {
            map_id: map_id.clone(),
            mythic_tier: *mythic_tier,
            require_town: *require_town,
        },
        NA::SetDifficulty { difficulty } => Command::SetDifficulty {
            difficulty: *difficulty,
        },
        NA::EquipItem {
            equip_slot_id,
            src_index,
        } => Command::EquipItem {
            equip_slot_id: *equip_slot_id,
            src_index: *src_index,
        },
        NA::MythicAdvance { next_tier } => Command::MythicAdvance {
            next_tier: *next_tier,
        },
        NA::RecoverDeath { retreat } => Command::RecoverDeath { retreat: *retreat },
        NA::ReconnectSlot { mode, slot_index } => Command::ReconnectSlot {
            mode: u32::try_from(*mode).unwrap_or(u32::MAX),
            slot_index: *slot_index,
        },
        NA::SetAutoRunMode { mode } => Command::SetAutoRun { mode: *mode },
    }
}

/// `RefusedReason` → 稳定结构化短标签（`NativeResult.refusal_kind`）。
pub fn refusal_kind_tag(r: deskrawl_exec_proto::RefusedReason) -> &'static str {
    use deskrawl_exec_proto::RefusedReason as R;
    match r {
        R::NotArmed => "not_armed",
        R::ThreadMismatch => "thread_mismatch",
        R::SaveBusy => "save_busy",
        R::ReceiverMissing => "receiver_missing",
        R::SignatureMismatch => "signature_mismatch",
        R::ArmCheckFailed => "arm_check_failed",
        R::Expired => "expired",
        R::Reentrant => "reentrant",
        R::UnknownCommand => "unknown_command",
        R::DifficultyLocked => "difficulty_locked",
        R::WrongGameStateOrArea => "wrong_game_state_or_area",
        R::SceneBusy => "scene_busy",
        R::UnclaimedLoot => "unclaimed_loot",
        R::EntryRequirementsFailed => "entry_requirements_failed",
        R::LockedOrProtected => "locked_or_protected",
        R::ItemNotFound => "item_not_found",
        R::CooldownOrNotReady => "cooldown_or_not_ready",
    }
}

/// `RefusedReason`（1–17）全量中文原因说明。
pub fn refused_reason_text(r: deskrawl_exec_proto::RefusedReason) -> &'static str {
    use deskrawl_exec_proto::RefusedReason as R;
    match r {
        R::NotArmed => "执行器尚未装载托管动作规则（NotArmed）",
        R::ThreadMismatch => "回调线程核对未通过",
        R::SaveBusy => "存档系统正在保存，请稍后重试",
        R::ReceiverMissing => "目标接收对象为空或已销毁",
        R::SignatureMismatch => "背包摘要与提交前不一致",
        R::ArmCheckFailed => "进程内方法或字段核对失败",
        R::Expired => "请求已超过截止时间",
        R::Reentrant => "上一次调用尚未完成（重入保护）",
        R::UnknownCommand => "命令不在托管白名单内或参数不在允许范围",
        R::DifficultyLocked => "目标难度超出当前可用上限或难度配置不存在",
        R::WrongGameStateOrArea => "当前游戏状态或区域不满足该动作要求",
        R::SceneBusy => "切图忙、云请求未决或已有传送读条中",
        R::UnclaimedLoot => "地面存在未拾取掉落物，请先拾取",
        R::EntryRequirementsFailed => "地图不可用、前置/材料/首领配额/层数解锁未通过",
        R::LockedOrProtected => "物品锁定、神圣保护或穿戴条件不满足",
        R::ItemNotFound => "目标物品、地图或角色槽位不存在",
        R::CooldownOrNotReady => "冷却中或当前时机未就绪（未产生效果）",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "deskrawl-exec-test-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn verify_dll_sha256_accepts_matching_and_rejects_tampered() {
        let dir = temp_dir("dll");
        let dll = dir.join(EXECUTOR_DLL);
        let manifest = dir.join(EXECUTOR_SHA256);
        let content = b"fake-executor-binary-bytes";
        fs::write(&dll, content).unwrap();
        let hash = sha256_file(&dll).unwrap();
        fs::write(&manifest, format!("{hash}  {EXECUTOR_DLL}\n")).unwrap();
        assert_eq!(verify_dll_sha256(&dll, &manifest).unwrap(), hash);

        // 篡改一个字节即被拒绝。
        fs::write(&dll, b"fake-executor-binary-bytez").unwrap();
        assert!(verify_dll_sha256(&dll, &manifest).is_err());

        // 拒绝非标准文件名。
        let other = dir.join("other.dll");
        fs::write(&other, content).unwrap();
        assert!(verify_dll_sha256(&other, &manifest).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_dll_manifest_rejects_bad_formats() {
        let good = "a".repeat(64);
        assert!(parse_dll_manifest(&format!("{good}  {EXECUTOR_DLL}\r\n")).is_ok());
        assert!(parse_dll_manifest(&format!("{good}  other.dll\n")).is_err());
        assert!(parse_dll_manifest(&format!("{}  {EXECUTOR_DLL}\n", "A".repeat(64))).is_err());
        assert!(parse_dll_manifest(&format!("{}  {EXECUTOR_DLL}\n", "a".repeat(63))).is_err());
        assert!(parse_dll_manifest("not a manifest").is_err());
    }

    #[test]
    fn multi_session_seq_stride_produces_valid_protocol_blocks() {
        use deskrawl_exec_proto::{component_claim, component_respond};

        let exec = Win32Executor::new();
        let host_pid = 4242;
        let req = Request {
            command: Command::Probe,
            adapter_digest: [0; 32],
            expected_signature: 0,
            deadline_ms: 100_000,
        };
        let ok_resp = Response {
            outcome: Outcome::Ok,
            returned_a: 0,
            returned_b: 0,
            main_thread_ok: true,
            armed: false,
            managed_armed: false,
            m14_armed: false,
            m16_armed: false,
            result: None,
            callback_thread_id: 1,
            window_thread_id: 1,
            elapsed_us: 1,
            component_version: ComponentVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            before_signature: 0,
            after_signature: 0,
            exception: None,
        };

        // 连续模拟 3 个会话（起始序号分别为 1、17、33），验证每个会话首条与后续请求都通过协议校验。
        for expected_first in [1u64, 1 + SEQ_STRIDE, 1 + 2 * SEQ_STRIDE] {
            let first = exec
                .next_seq
                .fetch_add(SEQ_STRIDE, Ordering::Relaxed)
                .checked_add(1)
                .unwrap();
            assert_eq!(first, expected_first);

            let mut buf: ShmBuf = [0u8; SHM_SIZE];
            host_init(&mut buf, host_pid);
            assert_eq!(Block::decode(&buf).unwrap().state, State::Idle);

            let seq1 = host_begin_at(&mut buf, &req, first).unwrap();
            assert_eq!(seq1, expected_first);
            let claimed = component_claim(&mut buf).unwrap();
            assert_eq!(claimed.seq, expected_first);
            component_respond(&mut buf, &ok_resp).unwrap();

            let seq2 = host_begin(&mut buf, &req).unwrap();
            assert_eq!(seq2, expected_first + 1);
            let claimed2 = component_claim(&mut buf).unwrap();
            assert_eq!(claimed2.seq, expected_first + 1);
            component_respond(&mut buf, &ok_resp).unwrap();
        }
    }
}
