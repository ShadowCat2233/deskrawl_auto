//! M14 原生委托桥的纯安全状态层（决策 D-038、`docs/m14a-spec.md` 第 1.2/2 节）。
//!
//! 本模块不读取裸指针、不调用任何 IL2CPP 或 Win32 API：原生 `extern "C"` 跳板（`sys.rs`）
//! 只负责把指针参数按预核对偏移拷成 [`Action3CallbackData`] 纯数据后交给本模块落槽。
//! 模拟测试也可以直接调用 [`record_action3`] 驱动同一套槽状态机与 JSON 序列化。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::runtime::Il2cppRuntime;

/// 异步通道超时阈值（毫秒）：超时后槽位关闭迟到回调写入并返回 `returned_a = 4`。
pub const BRIDGE_TIMEOUT_MS: u64 = 120_000;
/// 谓词目标 UID 最大 UTF-16 码元数。
pub const MAX_PRED_UNITS: usize = 128;
/// `byz` 列表单次最多回传条数（保证结果 JSON 远低于 16 KiB 上限）。
pub const LIST_COPY_MAX: usize = 40;

/// 异步桥用途标识：合成 `ewo` 回调。
pub const KIND_CUBE: u32 = 1;
/// 异步桥用途标识：拍卖列表 `byz` 回调。
pub const KIND_AUCTION_LIST: u32 = 2;
/// 异步桥用途标识：拍卖上传 `bzd` 回调。
pub const KIND_AUCTION_UPLOAD: u32 = 3;

/// 桥总开关：跳板入口第一行检查；`Unload`/panic/清空时置 `false`，迟到回调立即安全返回。
pub static BRIDGE_ENABLED: AtomicBool = AtomicBool::new(false);

/// 桥当前是否启用。
pub fn bridge_enabled() -> bool {
    BRIDGE_ENABLED.load(Ordering::Acquire)
}

/// 设置桥总开关（发起新委托时开启；清理全部资源时关闭）。
pub fn set_bridge_enabled(on: bool) {
    BRIDGE_ENABLED.store(on, Ordering::Release);
}

/// 已解析出的回调读取字段偏移（全部由组件用 `il2cpp_field_get_offset` 从核对过的句柄算出，不写死数值）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Action3Layout {
    /// `CubeResult.upgraded` 偏移。
    pub cres_upgraded: u32,
    /// `CubeResult.goldCost` 偏移。
    pub cres_gold_cost: u32,
    /// `CubeResult.OutputItemUid` 偏移。
    pub cres_output_uid: u32,
    /// `CubeResult.outputItem` 偏移。
    pub cres_output_item: u32,
    /// `AuctionActionResponse.mailUnclaimed` 偏移。
    pub mail_unclaimed: u32,
    /// `AuctionErrorResponse.error` 偏移。
    pub err_error: u32,
    /// `AuctionErrorResponse.cancelIn` 偏移。
    pub err_cancel_in: u32,
    /// `AuctionListResponse.enabled` 偏移。
    pub list_enabled: u32,
    /// `AuctionListResponse.listings` 偏移。
    pub list_listings: u32,
    /// `LedgerEntry.instanceId` 偏移。
    pub al_instance_id: u32,
    /// `LedgerEntry.baseItemId` 偏移。
    pub al_base_item: u32,
    /// `LedgerEntry.rarity` 偏移。
    pub al_rarity: u32,
    /// `AuctionListing.cancelIn` 偏移。
    pub al_cancel_in: u32,
    /// `AuctionListing.pending` 偏移。
    pub al_pending: u32,
    /// `AuctionListing.received` 偏移。
    pub al_received: u32,
    /// 引用数组对象头内长度字段偏移（由 IL2CPP 导出查询，非写死）。
    pub array_len_off: u32,
    /// 引用数组元素区起始偏移（8 字节对齐后）。
    pub array_data_off: u32,
}

#[derive(Clone, Copy)]
struct ByteText<const N: usize> {
    buf: [u8; N],
    len: u16,
}

impl<const N: usize> ByteText<N> {
    const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    fn set(&mut self, text: &str) {
        self.buf = [0u8; N];
        let bytes = text.as_bytes();
        let mut n = bytes.len().min(N).min(u16::MAX as usize);
        while n > 0 && !text.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[..n].copy_from_slice(&bytes[..n]);
        self.len = n as u16;
    }

    fn as_str(&self) -> &str {
        let n = (self.len as usize).min(N);
        std::str::from_utf8(&self.buf[..n]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
struct ListingPod {
    instance_id: ByteText<64>,
    base_item_id: ByteText<64>,
    rarity: ByteText<24>,
    cancel_in: i32,
    pending: u8,
    received: u8,
}

impl ListingPod {
    const fn new() -> Self {
        Self {
            instance_id: ByteText::new(),
            base_item_id: ByteText::new(),
            rarity: ByteText::new(),
            cancel_in: 0,
            pending: 0,
            received: 0,
        }
    }
}

/// 回调期纯内存跳板需要落槽的列表项（有界字符串已拷成 Rust String）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeListingData {
    /// 实例编号。
    pub instance_id: String,
    /// 基础物品键。
    pub base_item_id: String,
    /// 稀有度文本。
    pub rarity: String,
    /// 取消倒计时秒数。
    pub cancel_in: i32,
    /// 是否待手机确认。
    pub pending: bool,
    /// 是否已领取。
    pub received: bool,
}

/// 一次 `Action<Boolean,T2,T3>` 回调提取出的纯数据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Action3CallbackData {
    /// 合成成功/强化标记。
    pub upgraded: bool,
    /// 金币消耗。
    pub gold_cost: i32,
    /// 产出物品 UID。
    pub output_uid: String,
    /// 产出基础物品键。
    pub output_item: String,
    /// 邮件未领取数。
    pub mail_unclaimed: i32,
    /// 拍卖取消倒计时。
    pub cancel_in: i32,
    /// 错误码/错误文本。
    pub error: String,
    /// 拍卖系统是否启用（`byz`）。
    pub enabled: bool,
    /// 服务器列表总条数（截断前）。
    pub total_count: i32,
    /// 列表项（最多前 `LIST_COPY_MAX` 项有效）。
    pub listings: Vec<BridgeListingData>,
}

/// 单通道固定容量槽（全部字段 Copy，无堆分配、无裸指针）。
pub struct BridgeSlot {
    enabled_for_write: bool,
    finished: bool,
    timed_out: bool,
    ok: bool,
    kind: u32,
    started_ms: u64,
    layout: Action3Layout,
    upgraded: u8,
    gold_cost: i32,
    mail_unclaimed: i32,
    cancel_in: i32,
    enabled_flag: u8,
    total_count: i32,
    listing_count: u32,
    output_uid: ByteText<128>,
    output_item: ByteText<128>,
    error_text: ByteText<160>,
    listings: [ListingPod; LIST_COPY_MAX],
    pred_u16: [u16; MAX_PRED_UNITS],
    pred_units: u32,
}

impl BridgeSlot {
    const fn new() -> Self {
        Self {
            enabled_for_write: false,
            finished: false,
            timed_out: false,
            ok: false,
            kind: 0,
            started_ms: 0,
            layout: Action3Layout {
                cres_upgraded: 0,
                cres_gold_cost: 0,
                cres_output_uid: 0,
                cres_output_item: 0,
                mail_unclaimed: 0,
                err_error: 0,
                err_cancel_in: 0,
                list_enabled: 0,
                list_listings: 0,
                al_instance_id: 0,
                al_base_item: 0,
                al_rarity: 0,
                al_cancel_in: 0,
                al_pending: 0,
                al_received: 0,
                array_len_off: 0,
                array_data_off: 0,
            },
            upgraded: 0,
            gold_cost: 0,
            mail_unclaimed: 0,
            cancel_in: 0,
            enabled_flag: 0,
            total_count: 0,
            listing_count: 0,
            output_uid: ByteText::new(),
            output_item: ByteText::new(),
            error_text: ByteText::new(),
            listings: [ListingPod::new(); LIST_COPY_MAX],
            pred_u16: [0u16; MAX_PRED_UNITS],
            pred_units: 0,
        }
    }

    /// 该通道是否已有任务占用（含在途、已终态未清理、已超时未清理）；`AsyncClear` 后恢复空闲。
    pub fn occupied(&self) -> bool {
        self.started_ms != 0
    }

    /// 当前回调是否允许写入槽（迟到回调在超时/清理/复位后被忽略）。
    pub fn accepts_callback(&self) -> bool {
        self.enabled_for_write && !self.timed_out && self.started_ms != 0
    }

    /// 本次发起时配置的字段偏移布局。
    pub fn layout(&self) -> Action3Layout {
        self.layout
    }

    /// 本次任务的用途标识（`KIND_*`）。
    pub fn kind(&self) -> u32 {
        self.kind
    }

    /// 清空复位（立即不再接受回调写入）。
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

static BRIDGE_SLOTS: [Mutex<BridgeSlot>; 5] = [
    const { Mutex::new(BridgeSlot::new()) },
    const { Mutex::new(BridgeSlot::new()) },
    const { Mutex::new(BridgeSlot::new()) },
    const { Mutex::new(BridgeSlot::new()) },
    const { Mutex::new(BridgeSlot::new()) },
];

static GC_TABLE: Mutex<[usize; 5]> = Mutex::new([0; 5]);

fn lock_slot(channel: u32) -> Option<MutexGuard<'static, BridgeSlot>> {
    let m = BRIDGE_SLOTS.get(channel as usize)?;
    Some(m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 只读访问指定槽（`channel` 0..=4），越界返回 `None`。
pub fn with_slot<R>(channel: u32, f: impl FnOnce(&BridgeSlot) -> R) -> Option<R> {
    let guard = lock_slot(channel)?;
    Some(f(&guard))
}

/// 可变访问指定槽（供测试直接检查占用/超时状态）。
pub fn with_slot_mut<R>(channel: u32, f: impl FnOnce(&mut BridgeSlot) -> R) -> Option<R> {
    let mut guard = lock_slot(channel)?;
    Some(f(&mut guard))
}

/// 通道是否空闲可发起新任务。
pub fn slot_idle(channel: u32) -> bool {
    with_slot(channel, |s| !s.occupied()).unwrap_or(false)
}

/// 准备通道用于一次异步任务；若已有未清理任务则返回 `false`（调用方映射为 `Reentrant`）。
pub fn prepare_async(channel: u32, kind: u32, now_ms: u64, layout: Action3Layout) -> bool {
    let Some(mut s) = lock_slot(channel) else {
        return false;
    };
    if s.occupied() {
        return false;
    }
    let mut fresh = BridgeSlot::new();
    fresh.started_ms = now_ms.max(1);
    fresh.kind = kind;
    fresh.layout = layout;
    fresh.enabled_for_write = true;
    *s = fresh;
    true
}

/// 记录一次异步回调结果（若槽已超时/已清理/已收到过一次终态回调则忽略，返回 `false`）。
pub fn record_action3(channel: u32, ok: bool, data: &Action3CallbackData) -> bool {
    if !bridge_enabled() {
        return false;
    }
    let Some(mut s) = lock_slot(channel) else {
        return false;
    };
    if !s.accepts_callback() || s.finished {
        return false;
    }
    s.ok = ok;
    s.upgraded = u8::from(data.upgraded);
    s.gold_cost = data.gold_cost;
    s.mail_unclaimed = data.mail_unclaimed;
    s.cancel_in = data.cancel_in;
    s.enabled_flag = u8::from(data.enabled);
    s.total_count = data.total_count;
    let count = data.listings.len().min(LIST_COPY_MAX);
    s.listing_count = count as u32;
    for i in 0..LIST_COPY_MAX {
        s.listings[i] = ListingPod::new();
    }
    for (i, item) in data.listings.iter().take(LIST_COPY_MAX).enumerate() {
        s.listings[i].instance_id.set(&item.instance_id);
        s.listings[i].base_item_id.set(&item.base_item_id);
        s.listings[i].rarity.set(&item.rarity);
        s.listings[i].cancel_in = item.cancel_in;
        s.listings[i].pending = u8::from(item.pending);
        s.listings[i].received = u8::from(item.received);
    }
    s.output_uid.set(&data.output_uid);
    s.output_item.set(&data.output_item);
    s.error_text.set(&data.error);
    s.finished = true;
    s.enabled_for_write = false;
    true
}

/// 在锁内复制槽布局并调用方读取原生回调参数，再落槽（生产跳板用；布局拷贝后释放锁再读内存亦可，
/// 这里一次闭包完成，闭包内部只做纯内存拷贝，不再调用本模块避免二次加锁）。
pub fn invoke_action3_reader(
    channel: u32,
    reader: impl FnOnce(Action3Layout) -> (bool, Action3CallbackData),
) -> bool {
    if !bridge_enabled() {
        return false;
    }
    // 先复制布局与状态，再释放锁做内存读取，最后重新加锁写入（写入时仍会复核 accepts_callback）。
    let (active, layout) = match with_slot(channel, |s| (s.accepts_callback(), s.layout)) {
        Some(v) => v,
        None => return false,
    };
    if !active {
        return false;
    }
    let (ok, data) = reader(layout);
    record_action3(channel, ok, &data)
}

/// 绑定 `Func<String,Boolean>` 谓词目标（仅通道 4 临时使用）。
pub fn bind_predicate(channel: u32, target_uid: &str) -> bool {
    let units: Vec<u16> = target_uid.encode_utf16().collect();
    if units.is_empty() || units.len() > MAX_PRED_UNITS {
        return false;
    }
    let Some(mut s) = lock_slot(channel) else {
        return false;
    };
    s.reset();
    s.pred_u16[..units.len()].copy_from_slice(&units);
    s.pred_units = units.len() as u32;
    s.enabled_for_write = true;
    s.started_ms = 1;
    set_bridge_enabled(true);
    true
}

/// 谓词匹配：先查总开关与槽可写标志，再逐码元比较；长度不一致或槽未启用返回 `false`。
pub fn predicate_match(channel: u32, candidate: &[u16]) -> bool {
    if !bridge_enabled() {
        return false;
    }
    with_slot(channel, |s| {
        if !s.enabled_for_write || s.pred_units == 0 {
            return false;
        }
        let n = s.pred_units as usize;
        candidate.len() == n && candidate == &s.pred_u16[..n]
    })
    .unwrap_or(false)
}

/// 只读快照（转成 owned Rust 字符串/Vec，供安全代码生成响应 JSON）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSnapshot {
    /// 用途类型（1 合成、2 列表、3 上传）。
    pub kind: u32,
    /// 是否已收到回调。
    pub finished: bool,
    /// 回调 `ok` 参数。
    pub ok: bool,
    /// 是否超时关闭。
    pub timed_out: bool,
    /// 强化标记。
    pub upgraded: bool,
    /// 金币消耗。
    pub gold_cost: i32,
    /// 邮件未领数。
    pub mail_unclaimed: i32,
    /// 取消倒计时。
    pub cancel_in: i32,
    /// 产出 UID。
    pub output_uid: String,
    /// 产出基础物品。
    pub output_item: String,
    /// 错误码。
    pub error: String,
    /// 拍卖系统启用标志。
    pub enabled: bool,
    /// 服务器总条数。
    pub total_count: i32,
    /// 回传列表项。
    pub listings: Vec<BridgeListingData>,
}

impl BridgeSnapshot {
    /// 序列化为 `AsyncPoll` 回传的紧凑 JSON（条数与字段长度均有界，最大约 13 KB）。
    pub fn to_poll_json(&self, poll_state: &str) -> String {
        let listings: Vec<serde_json::Value> = self
            .listings
            .iter()
            .map(|l| {
                serde_json::json!({
                    "instance_id": l.instance_id,
                    "base_item_id": l.base_item_id,
                    "rarity": l.rarity,
                    "cancel_in": l.cancel_in,
                    "pending": l.pending,
                    "received": l.received,
                })
            })
            .collect();
        let v = match self.kind {
            KIND_AUCTION_LIST => serde_json::json!({
                "state": poll_state,
                "ok": self.ok,
                "enabled": self.enabled,
                "total_count": self.total_count,
                "truncated": self.total_count > self.listings.len() as i32,
                "listings": listings,
                "error": self.error,
            }),
            KIND_AUCTION_UPLOAD => serde_json::json!({
                "state": poll_state,
                "ok": self.ok,
                "mail_unclaimed": self.mail_unclaimed,
                "cancel_in": self.cancel_in,
                "error": self.error,
            }),
            _ => serde_json::json!({
                "state": poll_state,
                "ok": self.ok,
                "upgraded": self.upgraded,
                "gold_cost": self.gold_cost,
                "output_uid": self.output_uid,
                "output_item": self.output_item,
                "error": self.error,
            }),
        };
        serde_json::to_string(&v).unwrap_or_else(|_| "{\"error\":\"encode\"}".to_owned())
    }
}

fn snapshot_of(s: &BridgeSlot) -> BridgeSnapshot {
    BridgeSnapshot {
        kind: s.kind,
        finished: s.finished,
        ok: s.ok,
        timed_out: s.timed_out,
        upgraded: s.upgraded != 0,
        gold_cost: s.gold_cost,
        mail_unclaimed: s.mail_unclaimed,
        cancel_in: s.cancel_in,
        output_uid: s.output_uid.as_str().to_owned(),
        output_item: s.output_item.as_str().to_owned(),
        error: s.error_text.as_str().to_owned(),
        enabled: s.enabled_flag != 0,
        total_count: s.total_count,
        listings: s.listings[..(s.listing_count as usize).min(LIST_COPY_MAX)]
            .iter()
            .map(|l| BridgeListingData {
                instance_id: l.instance_id.as_str().to_owned(),
                base_item_id: l.base_item_id.as_str().to_owned(),
                rarity: l.rarity.as_str().to_owned(),
                cancel_in: l.cancel_in,
                pending: l.pending != 0,
                received: l.received != 0,
            })
            .collect(),
    }
}

/// `AsyncPoll`：返回 `returned_a` 编码（0 在途、1 成功、2 失败、3 槽空闲、4 超时）与快照。
pub fn poll_slot(channel: u32, now_ms: u64) -> (i32, BridgeSnapshot) {
    let mut guard = match lock_slot(channel) {
        Some(g) => g,
        None => return (3, snapshot_of(&BridgeSlot::new())),
    };
    if !guard.occupied() {
        return (3, snapshot_of(&guard));
    }
    if !guard.timed_out
        && !guard.finished
        && now_ms.saturating_sub(guard.started_ms) >= BRIDGE_TIMEOUT_MS
    {
        guard.timed_out = true;
        guard.enabled_for_write = false;
    }
    let (code, state) = if guard.timed_out {
        (4, "timeout")
    } else if !guard.finished {
        (0, "running")
    } else if guard.ok {
        (1, "done")
    } else {
        (2, "done")
    };
    let snap = snapshot_of(&guard);
    let mut out = snap;
    if state == "running" {
        out.error = String::new();
    }
    (code, out)
}

/// 登记通道对应的委托强引用 GC 句柄（`0` 视为无效不登记）。
pub fn store_gc_handle(channel: u32, handle: usize) {
    if handle != 0
        && let Ok(mut t) = GC_TABLE.lock()
        && let Some(slot) = t.get_mut(channel as usize)
    {
        *slot = handle;
    }
}

/// 释放单通道资源：先置槽不可写并释放 GC 句柄，再清空静态槽；不关闭其它仍在途通道的总开关。
pub fn release_channel(rt: &mut dyn Il2cppRuntime, channel: u32) {
    if let Some(mut s) = lock_slot(channel) {
        s.enabled_for_write = false;
        s.reset();
    }
    let h = GC_TABLE.lock().map_or(0, |mut t| {
        t.get_mut(channel as usize)
            .map(|slot| {
                let old = *slot;
                *slot = 0;
                old
            })
            .unwrap_or(0)
    });
    if h != 0 {
        rt.free_gc_handle(h);
    }
}

/// 释放全部桥资源并关闭桥总开关（`Unload`、状态清空、panic 时调用）。
pub fn release_all(rt: &mut dyn Il2cppRuntime) {
    set_bridge_enabled(false);
    for ch in 0..5u32 {
        release_channel(rt, ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn clear_test_slots() {
        set_bridge_enabled(false);
        for ch in 0..5u32 {
            let _ = with_slot_mut(ch, |s| s.reset());
        }
        if let Ok(mut t) = GC_TABLE.lock() {
            *t = [0; 5];
        }
    }

    #[test]
    fn bridge_slot_lifecycle_timeout_and_late_callback_ignored() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_test_slots();
        set_bridge_enabled(true);
        let layout = Action3Layout {
            cres_upgraded: 1,
            ..Action3Layout::default()
        };
        assert!(prepare_async(1, KIND_CUBE, 1_000, layout));
        assert!(!prepare_async(1, KIND_CUBE, 1_010, layout), "重入必须拒绝");
        assert_eq!(poll_slot(1, 1_500).0, 0);
        assert!(record_action3(
            1,
            true,
            &Action3CallbackData {
                upgraded: true,
                gold_cost: 500,
                output_uid: "out_1".to_owned(),
                ..Action3CallbackData::default()
            }
        ));
        assert_eq!(poll_slot(1, 2_000).0, 1);
        assert!(
            !record_action3(1, false, &Action3CallbackData::default()),
            "迟到二次回调忽略"
        );

        let _ = with_slot_mut(1, |s| s.reset());
        assert!(slot_idle(1));
        assert!(prepare_async(1, KIND_CUBE, 1_000, layout));
        assert_eq!(poll_slot(1, 1_000 + BRIDGE_TIMEOUT_MS).0, 4);
        assert!(
            !record_action3(1, true, &Action3CallbackData::default()),
            "超时后迟到回调忽略"
        );
        assert_eq!(poll_slot(1, 1_000 + BRIDGE_TIMEOUT_MS + 10).0, 4);

        clear_test_slots();
        assert!(!bridge_enabled());
    }

    #[test]
    fn predicate_binding_and_channel_release() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_test_slots();
        assert!(bind_predicate(4, "uid_abc-1"));
        let units: Vec<u16> = "uid_abc-1".encode_utf16().collect();
        assert!(predicate_match(4, &units));
        let other: Vec<u16> = "uid_abc-2".encode_utf16().collect();
        assert!(!predicate_match(4, &other));
        let _ = with_slot_mut(4, |s| s.reset());
        assert!(!predicate_match(4, &units));
    }
}
