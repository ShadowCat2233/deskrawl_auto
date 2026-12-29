//! 共享内存布局（`docs/executor-spec.md` 第 3.2 节、`docs/m13-spec.md` 第 1 节）。
//!
//! 布局由本模块的偏移常量唯一定义，所有整数小端。读写只经本模块的安全函数完成，
//! 不使用任何结构体与字节之间的 `unsafe` 转换。常量是权威来源：规范表格与本模块不一致时以本模块为准，
//! 并由编译期断言与单元测试保证各段首尾相接、不重叠、总长等于 [`SHM_SIZE`]。

/// 共享内存总长（字节）：协议 v4 起为 64 KiB（页对齐的 16 页）。
pub const SHM_SIZE: usize = 65536;

/// 魔数，位于偏移 0。
pub const MAGIC: [u8; 8] = *b"DKEXEC02";

/// 协议版本（4：M14 合成/成长/拍卖命令、JSON 参数载荷与独立结果区）。
pub const PROTOCOL_VERSION: u32 = 4;

/// 偏移 0，长 8：魔数 [`MAGIC`]。
pub const OFF_MAGIC: usize = 0;
/// 偏移 8，长 4：协议版本 [`PROTOCOL_VERSION`]。
pub const OFF_VERSION: usize = 8;
/// 偏移 12，长 4：宿主（`deskrawl_auto`）进程编号。
pub const OFF_HOST_PID: usize = 12;
/// 偏移 16，长 8：请求序号 `request_seq`，宿主写，只增不减。
pub const OFF_REQUEST_SEQ: usize = 16;
/// 偏移 24，长 8：已处理序号 `done_seq`，组件写。
pub const OFF_DONE_SEQ: usize = 24;
/// 偏移 32，长 4：状态，见 [`crate::State`]。4 字节对齐，便于后续轮次用 32 位原子比较交换修改。
pub const OFF_STATE: usize = 32;
/// 偏移 36，长 4：命令种类，见 [`crate::CommandKind`]；空闲时为 0。
pub const OFF_KIND: usize = 36;
/// 偏移 40，长 4：命令主参数 `arg`。
pub const OFF_ARG: usize = 40;
/// 偏移 44，长 4：保留，必须为 0。
pub const OFF_RESERVED_44: usize = 44;
/// 偏移 48，长 32：适配包标识摘要（SHA-256，见 [`crate::adapter_digest`]）。
pub const OFF_ADAPTER_DIGEST: usize = 48;
/// 偏移 80，长 8：请求中的背包摘要（`0` 表示组件不核对，非 `0` 由组件核对）。
pub const OFF_EXPECTED_SIGNATURE: usize = 80;
/// 偏移 88，长 8：截止时间（毫秒，单调时钟，宿主写，仅供组件拒绝过期请求）。
pub const OFF_DEADLINE_MS: usize = 88;

/// 偏移 96，长 4：通用参数 `p0`。
pub const OFF_PARAM_0: usize = 96;
/// 偏移 100，长 4：通用参数 `p1`。
pub const OFF_PARAM_1: usize = 100;
/// 偏移 104，长 4：通用参数 `p2`。
pub const OFF_PARAM_2: usize = 104;
/// 偏移 108，长 4：通用参数 `p3`。
pub const OFF_PARAM_3: usize = 108;

/// 搬运方向（`p0` 别名，仅 `MoveSlot` 使用且必须等于 `arg`）。
pub const OFF_MOVE_DIR: usize = OFF_PARAM_0;
/// 搬运源格子下标（`p1` 别名，仅 `MoveSlot`）。
pub const OFF_MOVE_FROM: usize = OFF_PARAM_1;
/// 搬运目标格子下标（`p2` 别名，仅 `MoveSlot`）。
pub const OFF_MOVE_TO: usize = OFF_PARAM_2;
/// 搬运数量（`p3` 别名，仅 `MoveSlot`，必须大于 0）。
pub const OFF_MOVE_COUNT: usize = OFF_PARAM_3;
/// 搬运参数区长度（`p0..p3` 四个 32 位整数）。
pub const LEN_MOVE_FIELDS: usize = 16;
/// 通用参数区长度（`p0..p3`）。
pub const LEN_PARAM_WORDS: usize = 16;

/// 偏移 112，长 4：`map_id` 有效字节长度（0 或 1..=64）。
pub const OFF_MAP_ID_LEN: usize = 112;
/// `map_id` 缓冲容量（字节）。
pub const MAP_ID_CAPACITY: usize = 64;
/// 偏移 116，长 64：固定 64 字节 ASCII `map_id` 缓冲，有效尾部必须为 0。
pub const OFF_MAP_ID: usize = 116;
/// 偏移 180，长 76：保留区，必须为 0。
pub const OFF_RESERVED_180: usize = 180;
/// 保留区 `OFF_RESERVED_180` 的长度。
pub const LEN_RESERVED_180: usize = 76;

/// 偏移 256：响应区起点。
pub const OFF_RESPONSE: usize = 256;
/// 偏移 256，长 4：响应结果码，见 [`crate::Outcome`]。
pub const OFF_OUTCOME: usize = 256;
/// 偏移 260，长 4：响应原因码（结果为拒绝或失败时有意义，否则 0）。
pub const OFF_REASON: usize = 260;
/// 偏移 264，长 4：`returned_a`。
pub const OFF_RETURNED_A: usize = 264;
/// 偏移 268，长 4：`returned_b`。
pub const OFF_RETURNED_B: usize = 268;
/// 偏移 272，长 4：响应标志，见 [`FLAG_MAIN_THREAD_OK`] 等。
pub const OFF_FLAGS: usize = 272;
/// 偏移 276，长 4：钩子回调所在线程编号。
pub const OFF_CALLBACK_TID: usize = 276;
/// 偏移 280，长 4：游戏窗口线程编号。
pub const OFF_WINDOW_TID: usize = 280;
/// 偏移 284，长 4：执行耗时（微秒）。
pub const OFF_ELAPSED_US: usize = 284;
/// 偏移 288，长 4：组件版本 `major<<16 | minor<<8 | patch`。
pub const OFF_COMPONENT_VERSION: usize = 288;
/// 偏移 292，长 4：异常文本长度（UTF-16 代码单元数，最大 [`EXCEPTION_MAX_UNITS`]）。
pub const OFF_EXCEPTION_LEN: usize = 292;
/// 偏移 296，长 8：执行前背包摘要。
pub const OFF_BEFORE_SIGNATURE: usize = 296;
/// 偏移 304，长 8：执行后背包摘要。
pub const OFF_AFTER_SIGNATURE: usize = 304;
/// 偏移 312，长 256：异常文本（UTF-16LE，定长，未用部分为 0）。
pub const OFF_EXCEPTION_TEXT: usize = 312;
/// 异常文本最多的 UTF-16 代码单元数。
pub const EXCEPTION_MAX_UNITS: usize = 128;
/// 偏移 568，长 456：保留，必须为 0。
pub const OFF_RESERVED_568: usize = 568;
/// 保留区 `OFF_RESERVED_568` 的长度。
pub const LEN_RESERVED_568: usize = 456;
/// 响应区终点（不含）。
pub const RESPONSE_END: usize = 1024;

/// 偏移 1024：载荷区起点；前 4 字节为 JSON 长度，其后为 UTF-8 JSON（`Arm`/`ArmManaged`/`ArmM14` 及 M14 参数命令使用）。
pub const OFF_PAYLOAD: usize = 1024;
/// 载荷区总长（含 4 字节长度前缀）；终点为结果区长度字段起点。
pub const PAYLOAD_CAPACITY: usize = OFF_RESULT_LEN - OFF_PAYLOAD;
/// 载荷 JSON 的最大字节数（载荷区减去长度前缀）。
pub const PAYLOAD_MAX_JSON: usize = PAYLOAD_CAPACITY - 4;

/// 偏移 49152，长 4：结果 JSON 有效字节长度（0 或 `1..=RESULT_MAX_JSON`）。
pub const OFF_RESULT_LEN: usize = 49152;
/// 结果区总容量（含 4 字节长度前缀）。
pub const RESULT_CAPACITY: usize = 16384;
/// 偏移 49156：UTF-8 结果 JSON 文本缓冲起点。
pub const OFF_RESULT_TEXT: usize = OFF_RESULT_LEN + 4;
/// 结果 JSON 的最大字节数。
pub const RESULT_MAX_JSON: usize = RESULT_CAPACITY - 4;

/// 响应标志位 0：回调线程与窗口线程一致且是 IL2CPP 主线程。
pub const FLAG_MAIN_THREAD_OK: u32 = 1 << 0;
/// 响应标志位 1：存在异常文本。
pub const FLAG_EXCEPTION_PRESENT: u32 = 1 << 1;
/// 响应标志位 2：原批量组件槽已启用（`Arm` 成功且未卸载）。
pub const FLAG_ARMED: u32 = 1 << 2;
/// 响应标志位 3：M13 托管原生动作槽已启用（`ArmManaged` 成功且未卸载）。
pub const FLAG_MANAGED_ARMED: u32 = 1 << 3;
/// 响应标志位 4：结果区带有有效 UTF-8 JSON 文本。
pub const FLAG_RESULT_PRESENT: u32 = 1 << 4;
/// 响应标志位 5：M14 白名单槽已启用（`ArmM14` 成功且未卸载）。
pub const FLAG_M14_ARMED: u32 = 1 << 5;
/// 响应标志位 6：M16 白名单槽已启用（`ArmM16` 成功且未卸载）。
pub const FLAG_M16_ARMED: u32 = 1 << 6;
/// 全部已定义的标志位；其余位必须为 0。
pub const FLAGS_KNOWN: u32 = FLAG_MAIN_THREAD_OK
    | FLAG_EXCEPTION_PRESENT
    | FLAG_ARMED
    | FLAG_MANAGED_ARMED
    | FLAG_RESULT_PRESENT
    | FLAG_M14_ARMED
    | FLAG_M16_ARMED;

// 编译期核对各段首尾相接：任何偏移被误改都会在编译时失败，而不是在共享内存里悄悄错位。
const _: () = {
    assert!(OFF_VERSION == OFF_MAGIC + 8);
    assert!(OFF_HOST_PID == OFF_VERSION + 4);
    assert!(OFF_REQUEST_SEQ == OFF_HOST_PID + 4);
    assert!(OFF_DONE_SEQ == OFF_REQUEST_SEQ + 8);
    assert!(OFF_STATE == OFF_DONE_SEQ + 8);
    assert!(OFF_KIND == OFF_STATE + 4);
    assert!(OFF_ARG == OFF_KIND + 4);
    assert!(OFF_RESERVED_44 == OFF_ARG + 4);
    assert!(OFF_ADAPTER_DIGEST == OFF_RESERVED_44 + 4);
    assert!(OFF_EXPECTED_SIGNATURE == OFF_ADAPTER_DIGEST + 32);
    assert!(OFF_DEADLINE_MS == OFF_EXPECTED_SIGNATURE + 8);
    assert!(OFF_PARAM_0 == OFF_DEADLINE_MS + 8);
    assert!(OFF_PARAM_1 == OFF_PARAM_0 + 4);
    assert!(OFF_PARAM_2 == OFF_PARAM_1 + 4);
    assert!(OFF_PARAM_3 == OFF_PARAM_2 + 4);
    assert!(OFF_PARAM_0 + LEN_PARAM_WORDS == OFF_MAP_ID_LEN);
    assert!(LEN_PARAM_WORDS == LEN_MOVE_FIELDS);
    assert!(OFF_MAP_ID == OFF_MAP_ID_LEN + 4);
    assert!(OFF_RESERVED_180 == OFF_MAP_ID + MAP_ID_CAPACITY);
    assert!(OFF_RESPONSE == OFF_RESERVED_180 + LEN_RESERVED_180);
    assert!(OFF_OUTCOME == OFF_RESPONSE);
    assert!(OFF_REASON == OFF_OUTCOME + 4);
    assert!(OFF_RETURNED_A == OFF_REASON + 4);
    assert!(OFF_RETURNED_B == OFF_RETURNED_A + 4);
    assert!(OFF_FLAGS == OFF_RETURNED_B + 4);
    assert!(OFF_CALLBACK_TID == OFF_FLAGS + 4);
    assert!(OFF_WINDOW_TID == OFF_CALLBACK_TID + 4);
    assert!(OFF_ELAPSED_US == OFF_WINDOW_TID + 4);
    assert!(OFF_COMPONENT_VERSION == OFF_ELAPSED_US + 4);
    assert!(OFF_EXCEPTION_LEN == OFF_COMPONENT_VERSION + 4);
    assert!(OFF_BEFORE_SIGNATURE == OFF_EXCEPTION_LEN + 4);
    assert!(OFF_AFTER_SIGNATURE == OFF_BEFORE_SIGNATURE + 8);
    assert!(OFF_EXCEPTION_TEXT == OFF_AFTER_SIGNATURE + 8);
    assert!(OFF_RESERVED_568 == OFF_EXCEPTION_TEXT + EXCEPTION_MAX_UNITS * 2);
    assert!(RESPONSE_END == OFF_RESERVED_568 + LEN_RESERVED_568);
    assert!(OFF_PAYLOAD == RESPONSE_END);
    assert!(OFF_RESULT_TEXT == OFF_RESULT_LEN + 4);
    assert!(OFF_RESULT_LEN == OFF_PAYLOAD + PAYLOAD_CAPACITY);
    assert!(OFF_RESULT_LEN + RESULT_CAPACITY == SHM_SIZE);
    assert!(RESULT_MAX_JSON + 4 == RESULT_CAPACITY);
};

/// 共享内存缓冲区。
pub type ShmBuf = [u8; SHM_SIZE];

// 以下读写函数只接受本模块的常量偏移，编译期断言保证范围在缓冲区内，因此切片不会越界。

pub(crate) fn read_u32(buf: &ShmBuf, off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&buf[off..off + 4]);
    u32::from_le_bytes(b)
}

pub(crate) fn read_i32(buf: &ShmBuf, off: usize) -> i32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&buf[off..off + 4]);
    i32::from_le_bytes(b)
}

pub(crate) fn read_u64(buf: &ShmBuf, off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
}

pub(crate) fn write_u32(buf: &mut ShmBuf, off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn write_i32(buf: &mut ShmBuf, off: usize, v: i32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn write_u64(buf: &mut ShmBuf, off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// 返回 `[start, start + len)` 中第一个非零字节的偏移。
pub(crate) fn first_nonzero(buf: &ShmBuf, start: usize, len: usize) -> Option<usize> {
    buf.get(start..start + len)?
        .iter()
        .position(|&b| b != 0)
        .map(|i| start + i)
}

pub(crate) fn zero(buf: &mut ShmBuf, start: usize, end: usize) {
    if let Some(s) = buf.get_mut(start..end) {
        s.fill(0);
    }
}
