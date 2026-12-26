//! 在线关卡波次掉落计划的只读采集（`docs/m12a-spec.md` 第 2 节）。
//!
//! 识别阶段按未混淆类型名/字段名、枚举常量与方法签名定位布局；运行时先执行七条门禁，
//! 任一不满足即返回不可用状态且不解析波次内容。全部计划内存读取都经字节记录装饰器包裹，
//! 解析后重读比对并做结构级前后复核，最多重试 3 轮。绝不调用游戏函数、不写内存。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use serde::Serialize;

use crate::auxiliary::aux;
use crate::error::GameError;
use crate::il2cpp::{RuntimeClass, RuntimeOffsets, read_class};
use crate::model::{FieldInfo, GameModel};
use crate::pe::{PeImage, RuntimeFunction};
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};

const WHAT: &str = "掉落计划预览";
const INT32: &str = "System.Int32";
const INT64: &str = "System.Int64";
const SINGLE: &str = "System.Single";
const BOOLEAN: &str = "System.Boolean";
const STRING: &str = "System.String";
// FieldInfo.type_name 使用 TypeNameFormat::Display：string 实参展开为 System.String。
const ITEM_DICT_TYPE: &str = "System.Collections.Generic.Dictionary<System.String, ItemData>";

const MAX_PLAN_WAVES: u64 = 1000;
const MAX_ARRAY_LEN: u64 = 100_000;
const MAX_STRING_CHARS: u64 = 512;
const MAX_MAPS: u64 = 4096;
const MAX_DICT_ENTRIES: u64 = 100_000;
const MAX_RECORD_SEGMENTS: usize = 200_000;
const MAX_RECORD_BYTES: usize = 32 * 1024 * 1024;
const RETRY_ATTEMPTS: usize = 3;
const RETRY_DELAY_MS: u64 = 20;

// ---- 对外只读结果类型 ----

/// 掉落预览读取状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WavePlanStatus {
    /// 门禁全部满足且计划读取一致，可展示。
    Ready,
    /// 门禁不满足（城镇、本地角色、计划未就绪等），不展示计划内容。
    Unavailable,
    /// 连续多轮读取期间数据变化，本次不展示。
    Changing,
}

/// 物品定义中预览与规则判定所需的基础字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WavePlanDefData {
    /// 物品类型 `ItemData.Type`。
    pub item_type: i32,
    /// 定义基础品质 `ItemData.Rarity`（计划品质不取它）。
    pub base_rarity: i32,
    /// 定义默认部位 `ItemData.EquipSlot`。
    pub equip_slot: i32,
    /// 可用职业掩码 `ItemData.UsableClasses`。
    pub class_mask: i32,
    /// 最大堆叠 `ItemData.MaxStackSize`。
    pub max_stack: i32,
    /// 是否有远古基底引用（`AncientOf` 非空）。
    pub has_ancient_of: bool,
}

/// 单条计划词条（原始字符串与明文数值）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WavePlanModifier {
    /// `PlanModifier.stat` 原始字符串。
    pub stat: String,
    /// `PlanModifier.type` 原始字符串。
    pub modifier_type: String,
    /// `PlanModifier.value` 明文浮点。
    pub value: f32,
}

/// 单个计划物品。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WavePlanItem {
    /// 服务器掉落标识（非实例 uid）。
    pub drop_id: String,
    /// 物品定义资源名。
    pub base_item_id: String,
    /// 计划部位字符串。
    pub slot: String,
    /// 计划品质字符串。
    pub rarity: String,
    /// 物品等级。
    pub item_level: i32,
    /// 远古标志。
    pub ancient: bool,
    /// 黑雾标志。
    pub black_mist: bool,
    /// 孔位数。
    pub sockets: i32,
    /// 固定数量/堆叠数。
    pub qty: i32,
    /// 词条列表。
    pub modifiers: Vec<WavePlanModifier>,
    /// 物品定义基础字段；`None` 表示字典未命中或原生对象无效（实际结算将被跳过）。
    pub def: Option<WavePlanDefData>,
}

/// 一个计划波次。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WavePlanWave {
    /// 波次编号 `RunWave.wave`。
    pub wave: i32,
    /// 波次类型字符串 `RunWave.type`。
    pub wave_type: String,
    /// 波次标称等级。
    pub level: i32,
    /// 怪物总数（正 count 之和）。
    pub enemy_count: i64,
    /// 首领怪物组数。
    pub boss_groups: u32,
    /// 本波计划经验合计（Σ count * xp）。
    pub planned_xp: i64,
    /// 计划金币。
    pub gold: i32,
    /// 药水充能掉落次数。
    pub potion_charges: i32,
    /// `WaveLoot` 是否存在。
    pub loot_present: bool,
    /// 计划物品列表（保留原数组顺序）。
    pub items: Vec<WavePlanItem>,
}

/// 一次掉落预览读取结果（纯内存，不落盘）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WavePlanPreview {
    /// 状态。
    pub status: WavePlanStatus,
    /// 用户可读状态说明（中文，不含地址）。
    pub reason: Option<String>,
    /// 机器可读原因码（供前端样式与在线首采诊断）。
    pub reason_code: Option<String>,
    /// 当前区域枚举常量名。
    pub area: Option<String>,
    /// 游戏状态枚举常量名。
    pub game_state: Option<String>,
    /// 角色模式枚举常量名。
    pub character_mode: Option<String>,
    /// 计划地图标识（仅 ready 时填充）。
    pub map_id: Option<String>,
    /// 计划难度字符串（仅 ready 时填充）。
    pub difficulty: Option<String>,
    /// 神话层数（仅 ready 时填充）。
    pub mythic_tier: Option<i32>,
    /// 当前地图是否为神话地图。
    pub is_mythic_map: bool,
    /// 全图计划经验合计。
    pub total_planned_xp: i64,
    /// 波次列表（非 ready 恒为空）。
    pub waves: Vec<WavePlanWave>,
    /// 非致命数据提示。
    pub issues: Vec<String>,
}

impl WavePlanPreview {
    fn unavailable(
        code: &'static str,
        reason: &str,
        area: Option<String>,
        game_state: Option<String>,
        character_mode: Option<String>,
    ) -> Self {
        Self {
            status: WavePlanStatus::Unavailable,
            reason: Some(reason.to_owned()),
            reason_code: Some(code.to_owned()),
            area,
            game_state,
            character_mode,
            map_id: None,
            difficulty: None,
            mythic_tier: None,
            is_mythic_map: false,
            total_planned_xp: 0,
            waves: Vec::new(),
            issues: Vec::new(),
        }
    }

    fn changing() -> Self {
        Self {
            status: WavePlanStatus::Changing,
            reason: Some("关卡数据正在变化，下次刷新重试".to_owned()),
            reason_code: Some("changing".to_owned()),
            area: None,
            game_state: None,
            character_mode: None,
            map_id: None,
            difficulty: None,
            mythic_tier: None,
            is_mythic_map: false,
            total_planned_xp: 0,
            waves: Vec::new(),
            issues: Vec::new(),
        }
    }
}

// ---- 布局规格（可 Clone/PartialEq，不含缓存） ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FieldLoc {
    pub offset: u64,
    pub size: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassExpect {
    pub name: String,
    pub namespace: String,
    pub token: u32,
}

impl ClassExpect {
    fn matches(&self, class: &RuntimeClass) -> bool {
        self.name == class.name && self.namespace == class.namespace && self.token == class.token
    }
}

/// 一个类的运行时类校验规则：核对锚定类身份，并核对字段沿父链的运行时偏移与 metadata 一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassCheck {
    pub expect: ClassExpect,
    pub allow_subclass: bool,
    pub fields: Vec<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SingletonSpec {
    pub slots: Vec<u64>,
    pub class: ClassExpect,
    pub static_field_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GmLayout {
    pub state: FieldLoc,
    pub state_constants: Vec<(String, i64)>,
    pub active_map: u64,
    pub plan: u64,
    pub wave_manager: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AreaLayout {
    pub area: FieldLoc,
    pub constants: Vec<(String, i64)>,
    pub maps_array: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveLayout {
    pub mode: FieldLoc,
    pub mode_constants: Vec<(String, i64)>,
    pub items_dict: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WmLayout {
    pub plan: u64,
    pub valid: u64,
    pub maps: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunPlanLayout {
    pub map_id: u64,
    pub difficulty: u64,
    pub mythic_tier: u64,
    pub waves: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaveLayout {
    pub wave: u64,
    pub wave_type: u64,
    pub level: u64,
    pub enemies: u64,
    pub loot: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LootLayout {
    pub gold: u64,
    pub potion_charges: u64,
    pub items: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemLayout {
    pub drop_id: u64,
    pub base_item_id: u64,
    pub slot: u64,
    pub rarity: u64,
    pub item_level: u64,
    pub ancient: u64,
    pub black_mist: u64,
    pub modifiers: u64,
    pub sockets: u64,
    pub qty: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModLayout {
    pub stat: u64,
    pub kind: u64,
    pub value: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnemyLayout {
    pub count: u64,
    pub xp: u64,
    pub is_boss: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefLayout {
    pub item_type: FieldLoc,
    pub base_rarity: FieldLoc,
    pub equip_slot: FieldLoc,
    pub class_mask: FieldLoc,
    pub max_stack: FieldLoc,
    pub ancient_of: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapLayout {
    pub map_type: FieldLoc,
    pub prerequisite: u64,
    pub mythic_value: i64,
}

/// 运行时读取所需的全部布局与类校验规则（只含布局信息，不含任何计划内容缓存）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WavePlanLayout {
    pub gm_index: u32,
    pub area_index: u32,
    pub save_index: u32,
    pub gm: SingletonSpec,
    pub area: SingletonSpec,
    pub save: SingletonSpec,
    pub gm_fields: GmLayout,
    pub area_fields: AreaLayout,
    pub save_fields: SaveLayout,
    pub wm_fields: WmLayout,
    pub run_plan: RunPlanLayout,
    pub wave: WaveLayout,
    pub loot: LootLayout,
    pub item: ItemLayout,
    pub modifier: ModLayout,
    pub enemy: EnemyLayout,
    pub def: DefLayout,
    pub map: MapLayout,
    pub cached_ptr_offset: u64,
    pub check_gm: ClassCheck,
    pub check_area: ClassCheck,
    pub check_save: ClassCheck,
    pub check_wm: ClassCheck,
    pub check_plan: ClassCheck,
    pub check_wave: ClassCheck,
    pub check_loot: ClassCheck,
    pub check_item: ClassCheck,
    pub check_modifier: ClassCheck,
    pub check_enemy: ClassCheck,
    pub check_def: ClassCheck,
    pub check_map: ClassCheck,
}

#[derive(Debug, Clone, Copy)]
struct DictOffsets {
    entries: u64,
    count: u64,
    stride: u64,
    next: usize,
    key: usize,
    value: usize,
}

/// 跨轮缓存的布局级核对结果（绝不缓存计划内容或物品名称映射）。
#[derive(Debug, Default)]
pub(crate) struct ReadCaches {
    verified_classes: Mutex<HashMap<u64, ()>>,
    dict_layouts: Mutex<HashMap<u64, DictOffsets>>,
    name_offset: Mutex<Option<u64>>,
}

impl ReadCaches {
    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 运行期波次计划读取器（绑定于 `GameConnection`）。
#[derive(Debug)]
pub(crate) struct WavePlanRuntime {
    layout: Result<WavePlanLayout, String>,
    caches: ReadCaches,
}

impl WavePlanRuntime {
    /// 运行时读取一次掉落预览（`mem` 为只读权限打开的游戏进程）。
    pub(crate) fn read(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        offsets: &RuntimeOffsets,
    ) -> WavePlanPreview {
        match &self.layout {
            Ok(layout) => read_plan(mem, offsets, layout, &self.caches),
            Err(detail) => {
                let mut out = WavePlanPreview::unavailable(
                    "unsupported_layout",
                    "当前游戏版本的掉落计划结构未识别，暂不支持预览",
                    None,
                    None,
                    None,
                );
                // 仅附带 metadata 识别诊断文本（类型/字段名或枚举说明），不含进程地址。
                out.issues.push(detail.clone());
                out
            }
        }
    }
}

// ---- metadata 识别 ----

/// metadata 阶段识别结果。
#[derive(Debug)]
pub(crate) struct WavePlanTypes {
    layout: Result<WavePlanLayout, String>,
}

impl WavePlanTypes {
    /// 在 metadata 中识别掉落预览布局。
    pub(crate) fn identify(model: &GameModel) -> Self {
        Self {
            layout: identify_layout(model).map_err(|e| reason(&e)),
        }
    }

    /// 需要查询类型信息引用槽的类型定义索引（仅三个单例类）。
    pub(crate) fn indices(&self) -> Vec<u32> {
        match &self.layout {
            Ok(l) => vec![l.gm_index, l.area_index, l.save_index],
            Err(_) => Vec::new(),
        }
    }

    /// 绑定引用槽地址构建运行时读取器。
    pub(crate) fn into_runtime(self, slots: impl Fn(u32) -> Option<Vec<u64>>) -> WavePlanRuntime {
        match self.layout {
            Ok(mut l) => {
                l.gm.slots = slots(l.gm_index).unwrap_or_default();
                l.area.slots = slots(l.area_index).unwrap_or_default();
                l.save.slots = slots(l.save_index).unwrap_or_default();
                WavePlanRuntime {
                    layout: Ok(l),
                    caches: ReadCaches::default(),
                }
            }
            Err(e) => WavePlanRuntime {
                layout: Err(e),
                caches: ReadCaches::default(),
            },
        }
    }
}

fn reason(err: &GameError) -> String {
    match err {
        GameError::AuxiliaryType { reason, .. } => reason.clone(),
        other => other.to_string(),
    }
}

fn invalid(reason_text: impl Into<String>) -> GameError {
    aux(WHAT, reason_text.into())
}

fn unique_named(model: &GameModel, name: &str) -> Result<u32, GameError> {
    match model.metadata().find_types("", name)?.as_slice() {
        [one] => Ok(*one),
        other => Err(invalid(format!(
            "metadata 中名为 {name} 的类型有 {} 个",
            other.len()
        ))),
    }
}

fn expect_of(model: &GameModel, index: u32) -> Result<ClassExpect, GameError> {
    let info = model.type_info(index)?;
    Ok(ClassExpect {
        name: info.name,
        namespace: info.namespace,
        token: info.token,
    })
}

fn singleton_spec(model: &GameModel, index: u32) -> Result<SingletonSpec, GameError> {
    let class = expect_of(model, index)?;
    let full = model.type_info(index)?.full_name;
    let fields = model.fields(index)?;
    let singles: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| f.is_static && !f.is_const && f.type_name == full)
        .collect();
    let [singleton] = singles.as_slice() else {
        return Err(invalid(format!(
            "{full} 的单例静态字段有 {} 个",
            singles.len()
        )));
    };
    Ok(SingletonSpec {
        slots: Vec::new(),
        class,
        static_field_offset: offset_u64(singleton)?,
    })
}

fn inst_unique<'a>(
    what: &str,
    fields: &'a [FieldInfo],
    pred: impl Fn(&FieldInfo) -> bool,
) -> Result<&'a FieldInfo, GameError> {
    let found: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && pred(f))
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        other => Err(invalid(format!(
            "{what} 符合条件的实例字段有 {} 个（应恰好 1 个）",
            other.len()
        ))),
    }
}

fn named_unique<'a>(
    what: &str,
    fields: &'a [FieldInfo],
    name: &str,
    type_name: &str,
) -> Result<&'a FieldInfo, GameError> {
    inst_unique(what, fields, |f| f.name == name && f.type_name == type_name)
}

fn offset_u64(f: &FieldInfo) -> Result<u64, GameError> {
    f.offset
        .and_then(|o| u64::try_from(o).ok())
        .ok_or_else(|| invalid(format!("字段 {} 没有有效实例偏移", f.name)))
}

fn field_loc(model: &GameModel, f: &FieldInfo, expect_size: u8) -> Result<FieldLoc, GameError> {
    let size = model
        .scalar_kind(f.type_index)?
        .and_then(crate::write::scalar_size)
        .ok_or_else(|| invalid(format!("字段 {} 不是标量类型", f.name)))?;
    if size != expect_size {
        return Err(invalid(format!(
            "字段 {} 宽度 {size} 与预期 {expect_size} 不符",
            f.name
        )));
    }
    Ok(FieldLoc {
        offset: offset_u64(f)?,
        size,
    })
}

fn enum_field_loc(model: &GameModel, f: &FieldInfo) -> Result<(FieldLoc, u32), GameError> {
    let ty = model.il2cpp_type(f.type_index)?;
    let def = model
        .type_definition_of(&ty)?
        .ok_or_else(|| invalid(format!("枚举字段 {} 没有类型定义", f.name)))?;
    if !model.type_info(def)?.is_enum {
        return Err(invalid(format!("字段 {} 不是枚举类型", f.name)));
    }
    let size = model
        .scalar_kind(f.type_index)?
        .and_then(crate::write::scalar_size)
        .ok_or_else(|| invalid(format!("枚举字段 {} 基础类型未知", f.name)))?;
    Ok((
        FieldLoc {
            offset: offset_u64(f)?,
            size,
        },
        def,
    ))
}

fn enum_field_by_constants(
    model: &GameModel,
    what: &str,
    fields: &[FieldInfo],
    type_name: &str,
    required: &[&str],
) -> Result<(FieldLoc, Vec<(String, i64)>), GameError> {
    let mut found = Vec::new();
    for f in fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && f.type_name == type_name)
    {
        let Ok((loc, def)) = enum_field_loc(model, f) else {
            continue;
        };
        let names = model.enum_constants(def)?;
        if required.iter().all(|c| names.iter().any(|n| n.name == *c)) {
            found.push((loc, names.into_iter().map(|n| (n.name, n.value)).collect()));
        }
    }
    match found.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(invalid(format!(
            "{what} 的 {type_name} 字段数量为 {}",
            found.len()
        ))),
    }
}

fn const_value(constants: &[(String, i64)], name: &str) -> Result<i64, GameError> {
    constants
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
        .ok_or_else(|| invalid(format!("枚举缺少常量 {name}")))
}

fn enum_name_of(constants: &[(String, i64)], value: i64) -> String {
    constants
        .iter()
        .find(|(_, v)| *v == value)
        .map_or_else(|| value.to_string(), |(n, _)| n.clone())
}

fn check_of(
    expect: ClassExpect,
    fields: &[&FieldInfo],
    allow_subclass: bool,
) -> Result<ClassCheck, GameError> {
    let mut list = Vec::new();
    for f in fields {
        list.push((f.name.clone(), offset_u64(f)?));
    }
    Ok(ClassCheck {
        expect,
        allow_subclass,
        fields: list,
    })
}

/// 从方法入口 VA 直接反汇编，收集对非栈基址的 1 字节与 8 字节 `Mov` 内存写入位移。
///
/// IL2CPP 无栈帧的短 setter（如计划装载方法）可能没有 `.pdata` 函数展开项，不能依赖
/// `function_containing`；这里以“下一个 RUNTIME_FUNCTION 起点 / 连续两个 `int3` 填充 /
/// `0x800` 字节窗口上限”界定方法代码范围。
fn scan_loader_stores(
    pe: &PeImage,
    functions: &[RuntimeFunction],
    va: u64,
) -> Result<(BTreeSet<i64>, BTreeSet<i64>), GameError> {
    const WINDOW: u32 = 0x800;
    const MAX_INSTRUCTIONS: usize = 2000;
    let rva = pe.va_to_rva(va)?;
    let mut end_rva = rva.saturating_add(WINDOW);
    for f in functions {
        if f.begin > rva && f.begin < end_rva {
            end_rva = f.begin;
        }
    }
    let code = pe.read_rva(rva, u64::from(end_rva - rva), "代码")?;
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut byte_stores = BTreeSet::new();
    let mut qword_stores = BTreeSet::new();
    let mut int3_run = 0;
    for _ in 0..MAX_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        if instruction.mnemonic() == Mnemonic::Int3 {
            int3_run += 1;
            if int3_run >= 2 {
                break;
            }
            continue;
        }
        int3_run = 0;
        if instruction.mnemonic() != Mnemonic::Mov
            || instruction.op0_kind() != OpKind::Memory
            || instruction.is_ip_rel_memory_operand()
            || matches!(
                instruction.memory_base(),
                Register::RSP | Register::RBP | Register::None
            )
        {
            continue;
        }
        let disp = instruction.memory_displacement64() as i64;
        match instruction.memory_size() {
            MemorySize::UInt8 => {
                byte_stores.insert(disp);
            }
            MemorySize::UInt64 => {
                qword_stores.insert(disp);
            }
            _ => {}
        }
    }
    Ok((byte_stores, qword_stores))
}

fn identify_layout(model: &GameModel) -> Result<WavePlanLayout, GameError> {
    let gm_index = unique_named(model, "GameManager")?;
    let gm = singleton_spec(model, gm_index)?;
    let gm_all = model.fields(gm_index)?;
    let (state_loc, state_constants) = enum_field_by_constants(
        model,
        "GameManager",
        &gm_all,
        "GameState",
        &["MainMenu", "Playing"],
    )?;
    let state_f = inst_unique("GameManager", &gm_all, |f| f.type_name == "GameState")?;
    let active_map_f = named_unique("GameManager", &gm_all, "ActiveMap", "MapData")?;
    let gm_plan_f = inst_unique("GameManager", &gm_all, |f| f.type_name == "RunPlan")?;
    let gm_wm_f = inst_unique("GameManager", &gm_all, |f| f.type_name == "WaveManager")?;
    let gm_fields = GmLayout {
        state: state_loc,
        state_constants,
        active_map: offset_u64(active_map_f)?,
        plan: offset_u64(gm_plan_f)?,
        wave_manager: offset_u64(gm_wm_f)?,
    };
    let check_gm = check_of(
        gm.class.clone(),
        &[state_f, active_map_f, gm_plan_f, gm_wm_f],
        false,
    )?;

    let area_index = unique_named(model, "GameAreaManager")?;
    let area = singleton_spec(model, area_index)?;
    let area_all = model.fields(area_index)?;
    let (area_loc, area_constants) = enum_field_by_constants(
        model,
        "GameAreaManager",
        &area_all,
        "GameArea",
        &["Combat", "Town", "Fishing"],
    )?;
    let area_f = inst_unique("GameAreaManager", &area_all, |f| f.type_name == "GameArea")?;
    let maps_array_f = inst_unique("GameAreaManager", &area_all, |f| f.type_name == "MapData[]")?;
    let area_fields = AreaLayout {
        area: area_loc,
        constants: area_constants,
        maps_array: offset_u64(maps_array_f)?,
    };
    let check_area = check_of(area.class.clone(), &[area_f, maps_array_f], false)?;

    let save_index = unique_named(model, "SaveSystem")?;
    let save = singleton_spec(model, save_index)?;
    let save_all = model.fields(save_index)?;
    let (mode_loc, mode_constants) = enum_field_by_constants(
        model,
        "SaveSystem",
        &save_all,
        "CharacterMode",
        &["Local", "Online"],
    )?;
    let mode_f = inst_unique("SaveSystem", &save_all, |f| f.type_name == "CharacterMode")?;
    let items_dict_f = inst_unique("SaveSystem", &save_all, |f| f.type_name == ITEM_DICT_TYPE)?;
    let save_fields = SaveLayout {
        mode: mode_loc,
        mode_constants,
        items_dict: offset_u64(items_dict_f)?,
    };
    let check_save = check_of(save.class.clone(), &[mode_f, items_dict_f], false)?;

    // WaveManager（不走单例槽，经 GameManager 的 WaveManager 引用取得）
    let wm_index = unique_named(model, "WaveManager")?;
    let wm_all = model.fields(wm_index)?;
    let wm_plan_f = inst_unique("WaveManager", &wm_all, |f| f.type_name == "RunPlan")?;
    let wm_plan_off = offset_u64(wm_plan_f)?;
    let wm_map_fields: Vec<&FieldInfo> = wm_all
        .iter()
        .filter(|f| !f.is_static && !f.is_const && f.type_name == "MapData")
        .collect();
    if wm_map_fields.is_empty() {
        return Err(invalid("WaveManager 没有 MapData 类型实例字段"));
    }
    let wm_maps = wm_map_fields
        .iter()
        .map(|f| offset_u64(f))
        .collect::<Result<Vec<_>, _>>()?;

    let wm_methods = model.methods(wm_index)?;
    let loaders: Vec<_> = wm_methods
        .iter()
        .filter(|m| {
            !m.is_static
                && m.return_type == "System.Void"
                && m.parameters.len() == 1
                && m.parameters[0].type_name == "RunPlan"
        })
        .collect();
    let [loader] = loaders.as_slice() else {
        return Err(invalid(format!(
            "WaveManager 的 (RunPlan) -> Void 装载方法有 {} 个",
            loaders.len()
        )));
    };
    let image = model
        .type_info(wm_index)?
        .image
        .ok_or_else(|| invalid("WaveManager 不属于任何镜像"))?;
    let addresses = crate::code::method_addresses(model, &image)?;
    let md = model.metadata();
    let mut va = None;
    for global in md.method_range(wm_index)? {
        if md.method(global)?.token == loader.token {
            va = addresses.get(&global).copied();
            break;
        }
    }
    let va = va.ok_or_else(|| invalid("找不到计划装载方法的机器码地址"))?;
    let functions = model.pe().runtime_functions()?;
    let (byte_stores, ptr_writes) = scan_loader_stores(model.pe(), &functions, va)?;
    if !ptr_writes.contains(&(wm_plan_off as i64)) {
        return Err(invalid("计划装载方法未写入预期的 RunPlan 字段偏移"));
    }
    let bool_candidates: Vec<&FieldInfo> = wm_all
        .iter()
        .filter(|f| {
            !f.is_static
                && !f.is_const
                && f.type_name == BOOLEAN
                && f.offset
                    .map(i64::from)
                    .is_some_and(|o| o > wm_plan_off as i64 && byte_stores.contains(&o))
        })
        .collect();
    let [wm_valid_f] = bool_candidates.as_slice() else {
        return Err(invalid(format!(
            "计划装载方法写入的候选布尔字段有 {} 个（应恰好 1 个）",
            bool_candidates.len()
        )));
    };
    let wm_fields = WmLayout {
        plan: wm_plan_off,
        valid: offset_u64(wm_valid_f)?,
        maps: wm_maps,
    };
    let mut wm_check_fields: Vec<&FieldInfo> = vec![wm_plan_f, wm_valid_f];
    wm_check_fields.extend(wm_map_fields.iter().copied());
    let check_wm = check_of(expect_of(model, wm_index)?, &wm_check_fields, false)?;

    let rp_index = unique_named(model, "RunPlan")?;
    let rp_fields = model.fields(rp_index)?;
    let rp_map_id = named_unique("RunPlan", &rp_fields, "mapId", STRING)?;
    let rp_difficulty = named_unique("RunPlan", &rp_fields, "difficulty", STRING)?;
    let rp_tier = named_unique("RunPlan", &rp_fields, "mythicTier", INT32)?;
    let rp_waves = named_unique("RunPlan", &rp_fields, "waves", "RunWave[]")?;
    let run_plan = RunPlanLayout {
        map_id: offset_u64(rp_map_id)?,
        difficulty: offset_u64(rp_difficulty)?,
        mythic_tier: field_loc(model, rp_tier, 4)?.offset,
        waves: offset_u64(rp_waves)?,
    };
    let check_plan = check_of(
        expect_of(model, rp_index)?,
        &[rp_map_id, rp_difficulty, rp_tier, rp_waves],
        false,
    )?;

    let wave_index = unique_named(model, "RunWave")?;
    let w_fields = model.fields(wave_index)?;
    let w_wave = named_unique("RunWave", &w_fields, "wave", INT32)?;
    let w_type = named_unique("RunWave", &w_fields, "type", STRING)?;
    let w_level = named_unique("RunWave", &w_fields, "level", INT32)?;
    let w_enemies = named_unique("RunWave", &w_fields, "enemies", "PlanEnemy[]")?;
    let w_loot = named_unique("RunWave", &w_fields, "loot", "WaveLoot")?;
    let wave = WaveLayout {
        wave: field_loc(model, w_wave, 4)?.offset,
        wave_type: offset_u64(w_type)?,
        level: field_loc(model, w_level, 4)?.offset,
        enemies: offset_u64(w_enemies)?,
        loot: offset_u64(w_loot)?,
    };
    let check_wave = check_of(
        expect_of(model, wave_index)?,
        &[w_wave, w_type, w_level, w_enemies, w_loot],
        false,
    )?;

    let loot_index = unique_named(model, "WaveLoot")?;
    let l_fields = model.fields(loot_index)?;
    let l_gold = named_unique("WaveLoot", &l_fields, "gold", INT32)?;
    let l_potion = named_unique("WaveLoot", &l_fields, "potionCharges", INT32)?;
    let l_items = named_unique("WaveLoot", &l_fields, "items", "PlanItem[]")?;
    let loot = LootLayout {
        gold: field_loc(model, l_gold, 4)?.offset,
        potion_charges: field_loc(model, l_potion, 4)?.offset,
        items: offset_u64(l_items)?,
    };
    let check_loot = check_of(
        expect_of(model, loot_index)?,
        &[l_gold, l_potion, l_items],
        false,
    )?;

    let item_index = unique_named(model, "PlanItem")?;
    let i_fields = model.fields(item_index)?;
    let p_drop_id = named_unique("PlanItem", &i_fields, "dropId", STRING)?;
    let p_base = named_unique("PlanItem", &i_fields, "baseItemId", STRING)?;
    let p_slot = named_unique("PlanItem", &i_fields, "slot", STRING)?;
    let p_rarity = named_unique("PlanItem", &i_fields, "rarity", STRING)?;
    let p_ilvl = named_unique("PlanItem", &i_fields, "itemLevel", INT32)?;
    let p_ancient = named_unique("PlanItem", &i_fields, "ancient", BOOLEAN)?;
    let p_mist = named_unique("PlanItem", &i_fields, "blackMist", BOOLEAN)?;
    let p_mods = named_unique("PlanItem", &i_fields, "modifiers", "PlanModifier[]")?;
    let p_sockets = named_unique("PlanItem", &i_fields, "sockets", INT32)?;
    let p_qty = named_unique("PlanItem", &i_fields, "qty", INT32)?;
    let item = ItemLayout {
        drop_id: offset_u64(p_drop_id)?,
        base_item_id: offset_u64(p_base)?,
        slot: offset_u64(p_slot)?,
        rarity: offset_u64(p_rarity)?,
        item_level: field_loc(model, p_ilvl, 4)?.offset,
        ancient: field_loc(model, p_ancient, 1)?.offset,
        black_mist: field_loc(model, p_mist, 1)?.offset,
        modifiers: offset_u64(p_mods)?,
        sockets: field_loc(model, p_sockets, 4)?.offset,
        qty: field_loc(model, p_qty, 4)?.offset,
    };
    let check_item = check_of(
        expect_of(model, item_index)?,
        &[
            p_drop_id, p_base, p_slot, p_rarity, p_ilvl, p_ancient, p_mist, p_mods, p_sockets,
            p_qty,
        ],
        false,
    )?;

    let mod_index = unique_named(model, "PlanModifier")?;
    let m_fields = model.fields(mod_index)?;
    let m_stat = named_unique("PlanModifier", &m_fields, "stat", STRING)?;
    let m_type = named_unique("PlanModifier", &m_fields, "type", STRING)?;
    let m_value = named_unique("PlanModifier", &m_fields, "value", SINGLE)?;
    let modifier = ModLayout {
        stat: offset_u64(m_stat)?,
        kind: offset_u64(m_type)?,
        value: field_loc(model, m_value, 4)?.offset,
    };
    let check_modifier = check_of(
        expect_of(model, mod_index)?,
        &[m_stat, m_type, m_value],
        false,
    )?;

    let enemy_index = unique_named(model, "PlanEnemy")?;
    let e_fields = model.fields(enemy_index)?;
    let e_count = named_unique("PlanEnemy", &e_fields, "count", INT32)?;
    let e_xp = named_unique("PlanEnemy", &e_fields, "xp", INT64)?;
    let e_boss = named_unique("PlanEnemy", &e_fields, "isBoss", BOOLEAN)?;
    let enemy = EnemyLayout {
        count: field_loc(model, e_count, 4)?.offset,
        xp: field_loc(model, e_xp, 8)?.offset,
        is_boss: field_loc(model, e_boss, 1)?.offset,
    };
    let check_enemy = check_of(
        expect_of(model, enemy_index)?,
        &[e_count, e_xp, e_boss],
        false,
    )?;

    let def_index = unique_named(model, "ItemData")?;
    let d_fields = model.fields(def_index)?;
    let d_type = named_unique("ItemData", &d_fields, "Type", "ItemType")?;
    let d_rarity = named_unique("ItemData", &d_fields, "Rarity", "ItemRarity")?;
    let d_slot = named_unique("ItemData", &d_fields, "EquipSlot", "EquipSlotType")?;
    let d_classes = named_unique("ItemData", &d_fields, "UsableClasses", "HeroClass")?;
    let d_stack = named_unique("ItemData", &d_fields, "MaxStackSize", INT32)?;
    let d_ancient = named_unique("ItemData", &d_fields, "AncientOf", "ItemData")?;
    let def = DefLayout {
        item_type: field_loc(model, d_type, 4)?,
        base_rarity: field_loc(model, d_rarity, 4)?,
        equip_slot: field_loc(model, d_slot, 4)?,
        class_mask: field_loc(model, d_classes, 4)?,
        max_stack: field_loc(model, d_stack, 4)?,
        ancient_of: offset_u64(d_ancient)?,
    };
    let check_def = check_of(
        expect_of(model, def_index)?,
        &[d_type, d_rarity, d_slot, d_classes, d_stack, d_ancient],
        true,
    )?;

    let map_index = unique_named(model, "MapData")?;
    let map_fields = model.fields(map_index)?;
    let m_type_f = named_unique("MapData", &map_fields, "MapType", "CombatMapType")?;
    let m_prereq = named_unique("MapData", &map_fields, "Prerequisite", "MapData")?;
    let (map_type_loc, map_type_enum) = enum_field_loc(model, m_type_f)?;
    let mythic_value = model
        .enum_constants(map_type_enum)?
        .into_iter()
        .find(|c| c.name == "Mythic")
        .map(|c| c.value)
        .ok_or_else(|| invalid("CombatMapType 缺少 Mythic 常量"))?;
    let map = MapLayout {
        map_type: map_type_loc,
        prerequisite: offset_u64(m_prereq)?,
        mythic_value,
    };
    let check_map = check_of(expect_of(model, map_index)?, &[m_type_f, m_prereq], false)?;

    let unity_objs = model.metadata().find_types("UnityEngine", "Object")?;
    let [uobj_index] = unity_objs.as_slice() else {
        return Err(invalid("UnityEngine.Object 类型不唯一"));
    };
    let u_fields = model.fields(*uobj_index)?;
    let cached_ptr_f = inst_unique("UnityEngine.Object", &u_fields, |f| f.name == "m_CachedPtr")?;
    let cached_ptr_offset = offset_u64(cached_ptr_f)?;

    Ok(WavePlanLayout {
        gm_index,
        area_index,
        save_index,
        gm,
        area,
        save,
        gm_fields,
        area_fields,
        save_fields,
        wm_fields,
        run_plan,
        wave,
        loot,
        item,
        modifier,
        enemy,
        def,
        map,
        cached_ptr_offset,
        check_gm,
        check_area,
        check_save,
        check_wm,
        check_plan,
        check_wave,
        check_loot,
        check_item,
        check_modifier,
        check_enemy,
        check_def,
        check_map,
    })
}

// ---- 字节记录装饰器（防撕裂） ----

struct Recorder<'a, M: MemoryReader + ?Sized> {
    inner: &'a M,
    log: RefCell<Vec<(u64, Vec<u8>)>>,
    bytes: Cell<usize>,
}

impl<'a, M: MemoryReader + ?Sized> Recorder<'a, M> {
    fn new(inner: &'a M) -> Self {
        Self {
            inner,
            log: RefCell::new(Vec::new()),
            bytes: Cell::new(0),
        }
    }

    fn unchanged(&self) -> bool {
        let log = self.log.borrow();
        if log.len() > MAX_RECORD_SEGMENTS {
            return false;
        }
        let mut buf = Vec::new();
        for (address, bytes) in log.iter() {
            buf.clear();
            buf.resize(bytes.len(), 0);
            if self.inner.read_raw(*address, &mut buf).is_err() || buf != *bytes {
                return false;
            }
        }
        true
    }
}

impl<M: MemoryReader + ?Sized> MemoryReader for Recorder<'_, M> {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        let total = self.bytes.get().saturating_add(buf.len());
        if total > MAX_RECORD_BYTES || self.log.borrow().len() >= MAX_RECORD_SEGMENTS {
            return Err(invalid("单次掉落预览读取量超限"));
        }
        self.inner.read_raw(address, buf)?;
        self.log.borrow_mut().push((address, buf.to_vec()));
        self.bytes.set(total);
        Ok(())
    }
}

// ---- 运行时读取辅助 ----

enum Fail {
    Gate {
        code: &'static str,
        message: String,
        area: Option<String>,
        game_state: Option<String>,
        mode: Option<String>,
    },
    Tear,
}

impl From<GameError> for Fail {
    fn from(_err: GameError) -> Self {
        Fail::Tear
    }
}

type R<T> = Result<T, Fail>;

fn read_i32(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<i32, GameError> {
    let b = read_bytes(mem, address, 4)?;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i64(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<i64, GameError> {
    let b = read_bytes(mem, address, 8)?;
    Ok(i64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn read_bool_strict(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<bool, GameError> {
    match read_bytes(mem, address, 1)?.as_slice() {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(invalid("布尔字段原始字节不是 0 或 1（疑似撕裂）")),
    }
}

fn read_scalar_i32(
    mem: &(impl MemoryReader + ?Sized),
    address: u64,
    size: u8,
) -> Result<i32, GameError> {
    let raw = crate::write::read_int(mem, address, size)?;
    i32::try_from(raw).map_err(|_| invalid("枚举或整数字段数值超出 Int32 范围"))
}

fn read_string(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    object: u64,
    max_chars: u64,
) -> Result<String, GameError> {
    if object == 0 {
        return Ok(String::new());
    }
    let len = read_u32(mem, object + offsets.string_length)?;
    if u64::from(len) > max_chars {
        return Err(invalid(format!("托管字符串长度 {len} 超过上限")));
    }
    let raw = read_bytes(mem, object + offsets.string_chars, u64::from(len) * 2)?;
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16(&wide).map_err(|_| invalid("托管字符串不是有效 UTF-16"))
}

fn read_ref_array(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    array: u64,
    max_len: u64,
) -> Result<Vec<u64>, GameError> {
    if array == 0 {
        return Ok(Vec::new());
    }
    let len = read_u64(mem, array + offsets.array_length)?;
    if len > max_len {
        return Err(invalid(format!("引用数组长度 {len} 超过上限 {max_len}")));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let raw = read_bytes(mem, array + offsets.array_data, len * 8)?;
    Ok(raw
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect())
}

fn class_chain(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    start: u64,
) -> Result<Vec<RuntimeClass>, GameError> {
    let mut layers = Vec::new();
    let mut cur = start;
    for _ in 0..32 {
        if cur == 0 {
            break;
        }
        let class = read_class(mem, offsets, cur)?;
        cur = class.parent;
        layers.push(class);
    }
    Ok(layers)
}

fn check_object(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    object: u64,
    check: &ClassCheck,
    caches: &ReadCaches,
) -> Result<(), Fail> {
    if object == 0 {
        return Err(Fail::Tear);
    }
    let class_addr = read_u64(mem, object + offsets.object_class)?;
    if class_addr == 0 {
        return Err(Fail::Tear);
    }
    if ReadCaches::lock(&caches.verified_classes).contains_key(&class_addr) {
        return Ok(());
    }
    verify_class_layers(mem, offsets, class_addr, check)?;
    ReadCaches::lock(&caches.verified_classes).insert(class_addr, ());
    Ok(())
}

fn verify_class_layers(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    class_addr: u64,
    check: &ClassCheck,
) -> Result<(), GameError> {
    let layers = class_chain(mem, offsets, class_addr)?;
    let first = layers.first().ok_or_else(|| invalid("运行时类为空"))?;
    let anchor_index = if check.allow_subclass {
        layers
            .iter()
            .position(|l| check.expect.matches(l))
            .ok_or_else(|| {
                invalid(format!(
                    "运行时类 {}.{} 不在期望类 {} 的继承链上",
                    first.namespace, first.name, check.expect.name
                ))
            })?
    } else if check.expect.matches(first) {
        0
    } else {
        return Err(invalid(format!(
            "运行时类 {}.{} 与期望类 {}.{} 不一致",
            first.namespace, first.name, check.expect.namespace, check.expect.name
        )));
    };
    let _ = anchor_index;
    for (fname, moff) in &check.fields {
        let expected_i32 = i32::try_from(*moff).map_err(|_| invalid("字段偏移超出范围"))?;
        let found = layers.iter().any(|l| {
            l.field(fname)
                .is_some_and(|rf| i64::from(rf.offset) == i64::from(expected_i32))
        });
        if !found {
            return Err(invalid(format!("运行时父链未找到偏移匹配的字段 {fname}")));
        }
    }
    Ok(())
}

fn singleton_object(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    spec: &SingletonSpec,
    check: &ClassCheck,
) -> Result<u64, GameError> {
    let mut found = Vec::new();
    for &slot in &spec.slots {
        let value = read_u64(mem, slot)?;
        if value != 0 && value & 1 == 0 && !found.contains(&value) {
            found.push(value);
        }
    }
    let [class_addr] = found.as_slice() else {
        return Err(invalid(format!(
            "{} 的类型信息引用槽未唯一解析",
            spec.class.name
        )));
    };
    let class = read_class(mem, offsets, *class_addr)?;
    if !spec.class.matches(&class) {
        return Err(invalid(format!(
            "{} 单例引用槽指向的类身份不符",
            spec.class.name
        )));
    }
    verify_class_layers(mem, offsets, *class_addr, check)?;
    let statics = read_u64(mem, *class_addr + offsets.class_static_fields)?;
    if statics == 0 {
        return Err(invalid(format!("{} 静态字段区尚未初始化", spec.class.name)));
    }
    let object = read_u64(mem, statics + spec.static_field_offset)?;
    if object == 0 {
        return Ok(0);
    }
    if read_u64(mem, object + offsets.object_class)? != *class_addr {
        return Err(invalid(format!("{} 单例对象类指针不符", spec.class.name)));
    }
    Ok(object)
}

fn native_pointer(
    mem: &(impl MemoryReader + ?Sized),
    layout: &WavePlanLayout,
    object: u64,
) -> Result<u64, GameError> {
    read_u64(mem, object + layout.cached_ptr_offset)
}

fn read_sso_string(
    mem: &(impl MemoryReader + ?Sized),
    native_object: u64,
    name_offset: u64,
) -> Result<Option<String>, GameError> {
    if native_object == 0 {
        return Ok(None);
    }
    let raw = read_bytes(mem, native_object + name_offset, 32)?;
    let Some(size) = 31usize.checked_sub(usize::from(raw[31])) else {
        return Ok(None);
    };
    if size == 0 || size >= 31 || raw[size] != 0 {
        return Ok(None);
    }
    if !raw[..size]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' ' | b'.'))
    {
        return Ok(None);
    }
    Ok(String::from_utf8(raw[..size].to_vec()).ok())
}

/// 扫描候选内联缓冲偏移，按“前置名称命中 + 合法地图名数 + 去重名称数”自洽定位 `m_Name` 缓冲起始。
fn detect_name_offset(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    area_obj: u64,
    caches: &ReadCaches,
) -> Result<Option<u64>, GameError> {
    let maps_arr = read_u64(mem, area_obj + layout.area_fields.maps_array)?;
    let map_ptrs: Vec<u64> = read_ref_array(mem, offsets, maps_arr, MAX_MAPS)?
        .into_iter()
        .filter(|p| *p != 0)
        .collect();
    if map_ptrs.is_empty() {
        return Ok(None);
    }
    let mut prereqs = Vec::new();
    let mut seen = HashSet::new();
    for m in &map_ptrs {
        if check_object(mem, offsets, *m, &layout.check_map, caches).is_err() {
            continue;
        }
        let p = read_u64(mem, *m + layout.map.prerequisite)?;
        if p != 0 && seen.insert(p) {
            prereqs.push(p);
        }
    }
    let mut best: Option<((usize, usize, usize), u64)> = None;
    let mut tied = false;
    for off in (0x20u64..=0x80).step_by(8) {
        let mut names = HashSet::new();
        let mut valid = 0usize;
        for m in &map_ptrs {
            let native = native_pointer(mem, layout, *m)?;
            if native != 0
                && let Some(n) = read_sso_string(mem, native, off)?
            {
                names.insert(n);
                valid += 1;
            }
        }
        if valid == 0 {
            continue;
        }
        let mut prereq_hit = 0usize;
        let mut prereq_parsed = 0usize;
        for p in &prereqs {
            let native = native_pointer(mem, layout, *p)?;
            if native == 0 {
                continue;
            }
            if let Some(n) = read_sso_string(mem, native, off)? {
                prereq_parsed += 1;
                if names.contains(&n) {
                    prereq_hit += 1;
                }
            }
        }
        // 所有能解析出合法名字的前置地图名都必须落在地图名集合内，否则该偏移视为误读。
        if prereq_hit != prereq_parsed {
            continue;
        }
        let score = (prereq_hit, valid, names.len());
        match &best {
            None => {
                best = Some((score, off));
                tied = false;
            }
            Some((cur, _)) if score > *cur => {
                best = Some((score, off));
                tied = false;
            }
            Some((cur, _)) if score == *cur => tied = true,
            _ => {}
        }
    }
    if tied {
        return Ok(None);
    }
    Ok(best.map(|(_, off)| off))
}

fn active_map_native_name(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    area_obj: u64,
    native_active_map: u64,
    caches: &ReadCaches,
) -> Result<Option<String>, GameError> {
    // 先取出值并释放锁守卫，避免 if let 临时守卫覆盖整个块导致重入自死锁。
    let cached_off = *ReadCaches::lock(&caches.name_offset);
    if let Some(off) = cached_off {
        if let Some(name) = read_sso_string(mem, native_active_map, off)? {
            return Ok(Some(name));
        }
        *ReadCaches::lock(&caches.name_offset) = None;
    }
    let Some(off) = detect_name_offset(mem, offsets, layout, area_obj, caches)? else {
        return Ok(None);
    };
    *ReadCaches::lock(&caches.name_offset) = Some(off);
    read_sso_string(mem, native_active_map, off)
}

fn dictionary_offsets(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    dict: u64,
    caches: &ReadCaches,
) -> Result<(u64, DictOffsets), GameError> {
    let dict_class_addr = read_u64(mem, dict + offsets.object_class)?;
    if dict_class_addr == 0 {
        return Err(invalid("物品字典对象类指针为空"));
    }
    let cached_layout = ReadCaches::lock(&caches.dict_layouts)
        .get(&dict_class_addr)
        .copied();
    if let Some(layout) = cached_layout {
        return Ok((dict_class_addr, layout));
    }
    let dict_class = read_class(mem, offsets, dict_class_addr)?;
    let entries_field = dict_class
        .field("_entries")
        .or_else(|| dict_class.field("entries"))
        .ok_or_else(|| invalid("物品字典没有 _entries 字段"))?;
    let count_field = dict_class
        .field("_count")
        .or_else(|| dict_class.field("count"))
        .ok_or_else(|| invalid("物品字典没有 _count 字段"))?;
    let entries_off =
        u64::try_from(entries_field.offset).map_err(|_| invalid("字典 _entries 偏移无效"))?;
    let count_off =
        u64::try_from(count_field.offset).map_err(|_| invalid("字典 _count 偏移无效"))?;
    let probe_count = read_u32(mem, dict + count_off)?;
    if probe_count > 0 {
        // 通过非空字典推导条目内部布局。
        let entries_probe = read_u64(mem, dict + entries_off)?;
        if entries_probe == 0 {
            return Err(invalid("物品字典有条目但底层数组为空"));
        }
    }
    let entries_ptr = read_u64(mem, dict + entries_off)?;
    if entries_ptr == 0 {
        // 空字典尚无底层数组时无法取得数组元素类，稍后有条目时再推导。
        return Ok((
            dict_class_addr,
            DictOffsets {
                entries: entries_off,
                count: count_off,
                stride: 0,
                next: 0,
                key: 0,
                value: 0,
            },
        ));
    }
    let entries_array_class_addr = read_u64(mem, entries_ptr + offsets.object_class)?;
    let layout = derive_dict_entry_layout(
        mem,
        offsets,
        entries_array_class_addr,
        entries_off,
        count_off,
    )?;
    ReadCaches::lock(&caches.dict_layouts).insert(dict_class_addr, layout);
    Ok((dict_class_addr, layout))
}

fn derive_dict_entry_layout(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    entries_array_class_addr: u64,
    entries_off: u64,
    count_off: u64,
) -> Result<DictOffsets, GameError> {
    let array_class = read_class(mem, offsets, entries_array_class_addr)?;
    let entry_class = read_class(mem, offsets, array_class.element_class)?;
    let header = i64::from(entry_class.instance_size) - i64::from(array_class.element_size);
    if header < 0 || array_class.element_size == 0 {
        return Err(invalid("字典条目装箱头差无效"));
    }
    let at = |names: &[&str]| -> Result<usize, GameError> {
        for name in names {
            if let Some(f) = entry_class.field(name) {
                let rel = i64::from(f.offset) - header;
                if let Ok(v) = usize::try_from(rel) {
                    return Ok(v);
                }
            }
        }
        Err(invalid("字典条目缺少预期字段"))
    };
    Ok(DictOffsets {
        entries: entries_off,
        count: count_off,
        stride: u64::from(array_class.element_size),
        next: at(&["next", "Next"])?,
        key: at(&["key", "Key"])?,
        value: at(&["value", "Value"])?,
    })
}

fn read_item_dictionary(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    save_obj: u64,
    layout: &WavePlanLayout,
    caches: &ReadCaches,
) -> Result<HashMap<String, u64>, GameError> {
    let dict = read_u64(mem, save_obj + layout.save_fields.items_dict)?;
    if dict == 0 {
        return Ok(HashMap::new());
    }
    let (_, mut dl) = dictionary_offsets(mem, offsets, dict, caches)?;
    let count = u64::from(read_u32(mem, dict + dl.count)?);
    if count == 0 {
        return Ok(HashMap::new());
    }
    if count > MAX_DICT_ENTRIES {
        return Err(invalid("物品字典条目数超过上限"));
    }
    if dl.stride == 0 {
        let entries_ptr = read_u64(mem, dict + dl.entries)?;
        let entries_class_addr = read_u64(mem, entries_ptr + offsets.object_class)?;
        dl = derive_dict_entry_layout(mem, offsets, entries_class_addr, dl.entries, dl.count)?;
        ReadCaches::lock(&caches.dict_layouts)
            .insert(read_u64(mem, dict + offsets.object_class)?, dl);
    }
    let entries = read_u64(mem, dict + dl.entries)?;
    if entries == 0 {
        return Err(invalid("物品字典有条目但底层数组为空"));
    }
    let len = read_u64(mem, entries + offsets.array_length)?;
    if count > len || len > MAX_DICT_ENTRIES * 16 {
        return Err(invalid("物品字典底层数组长度不合理"));
    }
    let total_bytes = count
        .checked_mul(dl.stride)
        .ok_or_else(|| invalid("字典读取字节数溢出"))?;
    if total_bytes > 32 * 1024 * 1024 {
        return Err(invalid("物品字典字节量超限"));
    }
    let data = read_bytes(mem, entries + offsets.array_data, total_bytes)?;
    let stride = usize::try_from(dl.stride).map_err(|_| invalid("字典条目步长无效"))?;
    let mut map = HashMap::new();
    for chunk in data.chunks_exact(stride) {
        let read_i32_at = |o: usize| -> i32 {
            i32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]])
        };
        let read_u64_at = |o: usize| -> u64 {
            u64::from_le_bytes([
                chunk[o],
                chunk[o + 1],
                chunk[o + 2],
                chunk[o + 3],
                chunk[o + 4],
                chunk[o + 5],
                chunk[o + 6],
                chunk[o + 7],
            ])
        };
        if dl.next + 4 > chunk.len() || dl.key + 8 > chunk.len() || dl.value + 8 > chunk.len() {
            return Err(invalid("字典条目字段超出条目步长"));
        }
        if read_i32_at(dl.next) < -1 {
            continue;
        }
        let key_ptr = read_u64_at(dl.key);
        let value_ptr = read_u64_at(dl.value);
        if key_ptr == 0 || value_ptr == 0 {
            continue;
        }
        let key = read_string(mem, offsets, key_ptr, MAX_STRING_CHARS)?;
        map.insert(key, value_ptr);
    }
    Ok(map)
}

fn item_def_of(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    dict_map: &HashMap<String, u64>,
    base_item_id: &str,
    caches: &ReadCaches,
) -> Result<Option<WavePlanDefData>, Fail> {
    if base_item_id.is_empty() {
        return Ok(None);
    }
    let Some(&item_obj) = dict_map.get(base_item_id) else {
        return Ok(None);
    };
    if item_obj == 0 {
        return Ok(None);
    }
    check_object(mem, offsets, item_obj, &layout.check_def, caches)?;
    if native_pointer(mem, layout, item_obj)? == 0 {
        return Ok(None);
    }
    let d = &layout.def;
    Ok(Some(WavePlanDefData {
        item_type: read_scalar_i32(mem, item_obj + d.item_type.offset, d.item_type.size)?,
        base_rarity: read_scalar_i32(mem, item_obj + d.base_rarity.offset, d.base_rarity.size)?,
        equip_slot: read_scalar_i32(mem, item_obj + d.equip_slot.offset, d.equip_slot.size)?,
        class_mask: read_scalar_i32(mem, item_obj + d.class_mask.offset, d.class_mask.size)?,
        max_stack: read_i32(mem, item_obj + d.max_stack.offset)?,
        has_ancient_of: read_u64(mem, item_obj + d.ancient_of)? != 0,
    }))
}

struct GateRefs {
    area: i64,
    game_state: i64,
    mode: i64,
    gm_plan: u64,
    wm_plan: u64,
    wm_valid_byte: u8,
    active_map: u64,
    waves_arr: u64,
    waves_len: u64,
}

struct ParsedBody {
    preview: WavePlanPreview,
    refs: GateRefs,
}

fn try_read_once(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    caches: &ReadCaches,
) -> R<ParsedBody> {
    let gm_obj = singleton_object(mem, offsets, &layout.gm, &layout.check_gm)?;
    let area_obj = singleton_object(mem, offsets, &layout.area, &layout.check_area)?;
    let save_obj = singleton_object(mem, offsets, &layout.save, &layout.check_save)?;
    if gm_obj == 0 || area_obj == 0 || save_obj == 0 {
        return Err(Fail::Gate {
            code: "not_playing",
            message: "游戏尚未进入角色，进入在线战斗关卡后显示掉落预览".to_owned(),
            area: None,
            game_state: None,
            mode: None,
        });
    }
    let gs_val = crate::write::read_int(
        mem,
        gm_obj + layout.gm_fields.state.offset,
        layout.gm_fields.state.size,
    )?;
    let area_enum = crate::write::read_int(
        mem,
        area_obj + layout.area_fields.area.offset,
        layout.area_fields.area.size,
    )?;
    let mode_val = crate::write::read_int(
        mem,
        save_obj + layout.save_fields.mode.offset,
        layout.save_fields.mode.size,
    )?;
    let area_name = Some(enum_name_of(&layout.area_fields.constants, area_enum));
    let gs_name = Some(enum_name_of(&layout.gm_fields.state_constants, gs_val));
    let mode_name = Some(enum_name_of(&layout.save_fields.mode_constants, mode_val));

    let gate_err = |code: &'static str, message: &str| Fail::Gate {
        code,
        message: message.to_owned(),
        area: area_name.clone(),
        game_state: gs_name.clone(),
        mode: mode_name.clone(),
    };

    if area_enum != const_value(&layout.area_fields.constants, "Combat")? {
        return Err(gate_err(
            "not_in_combat",
            "当前不在战斗关卡区域，进入在线战斗关卡后显示掉落预览",
        ));
    }
    if gs_val != const_value(&layout.gm_fields.state_constants, "Playing")? {
        return Err(gate_err("not_playing", "游戏尚未处于进行中状态"));
    }
    if mode_val != const_value(&layout.save_fields.mode_constants, "Online")? {
        return Err(gate_err(
            "not_online",
            "当前为本地角色，服务器掉落计划仅在线角色下发",
        ));
    }

    let gm_plan = read_u64(mem, gm_obj + layout.gm_fields.plan)?;
    let wm_obj = read_u64(mem, gm_obj + layout.gm_fields.wave_manager)?;
    if gm_plan == 0 || wm_obj == 0 {
        return Err(gate_err(
            "plan_not_ready",
            "服务器掉落计划尚未就绪或正在切换关卡",
        ));
    }
    check_object(mem, offsets, wm_obj, &layout.check_wm, caches)?;
    let wm_plan = read_u64(mem, wm_obj + layout.wm_fields.plan)?;
    let wm_valid_raw = read_bytes(mem, wm_obj + layout.wm_fields.valid, 1)?;
    let wm_valid_byte = wm_valid_raw.first().copied().unwrap_or(2);
    if wm_valid_byte > 1 {
        return Err(Fail::Tear);
    }
    if wm_plan != gm_plan || wm_valid_byte != 1 {
        return Err(gate_err(
            "plan_not_ready",
            "服务器掉落计划尚未就绪或正在切换关卡",
        ));
    }

    let active_map = read_u64(mem, gm_obj + layout.gm_fields.active_map)?;
    if active_map == 0 {
        return Err(gate_err("map_not_ready", "当前关卡尚未就绪"));
    }
    let active_native = native_pointer(mem, layout, active_map)?;
    if active_native == 0 {
        return Err(gate_err("map_not_ready", "当前关卡对象尚未就绪"));
    }
    let mut wm_map_match = false;
    for &off in &layout.wm_fields.maps {
        if read_u64(mem, wm_obj + off)? == active_map {
            wm_map_match = true;
            break;
        }
    }
    if !wm_map_match {
        return Err(gate_err(
            "map_not_ready",
            "当前关卡与波次管理器地图引用不一致",
        ));
    }

    check_object(mem, offsets, gm_plan, &layout.check_plan, caches)?;
    let waves_arr = read_u64(mem, gm_plan + layout.run_plan.waves)?;
    if waves_arr == 0 {
        return Err(gate_err("plan_not_ready", "计划波次列表尚未就绪"));
    }
    let waves_len = read_u64(mem, waves_arr + offsets.array_length)?;
    if waves_len == 0 {
        return Err(gate_err("plan_not_ready", "计划波次列表为空"));
    }
    if waves_len > MAX_PLAN_WAVES {
        return Err(Fail::Tear);
    }

    let map_id = read_string(
        mem,
        offsets,
        read_u64(mem, gm_plan + layout.run_plan.map_id)?,
        MAX_STRING_CHARS,
    )?;
    if map_id.is_empty() {
        return Err(gate_err("plan_not_ready", "计划地图标识尚未就绪"));
    }
    let native_name =
        active_map_native_name(mem, offsets, layout, area_obj, active_native, caches)?;
    match native_name {
        Some(name) if name == map_id => {}
        Some(_) => return Err(gate_err("map_id_mismatch", "计划与当前关卡标识不一致")),
        None => return Err(gate_err("map_not_ready", "当前地图原生名称尚未就绪")),
    }

    // 门禁全部通过，开始解析计划内容。
    check_object(mem, offsets, active_map, &layout.check_map, caches)?;
    let is_mythic_map = crate::write::read_int(
        mem,
        active_map + layout.map.map_type.offset,
        layout.map.map_type.size,
    )? == layout.map.mythic_value;
    let difficulty = read_string(
        mem,
        offsets,
        read_u64(mem, gm_plan + layout.run_plan.difficulty)?,
        MAX_STRING_CHARS,
    )?;
    let mythic_tier = read_i32(mem, gm_plan + layout.run_plan.mythic_tier)?;

    let wave_ptrs = read_ref_array(mem, offsets, waves_arr, MAX_PLAN_WAVES)?;
    let dict_map = read_item_dictionary(mem, offsets, save_obj, layout, caches)?;

    let mut waves = Vec::with_capacity(wave_ptrs.len());
    let mut total_xp: i64 = 0;
    let mut issues = Vec::new();
    for wp in wave_ptrs {
        if wp == 0 {
            issues.push("存在空波次引用，已按空波次占位".to_owned());
            waves.push(WavePlanWave {
                wave: 0,
                wave_type: String::new(),
                level: 0,
                enemy_count: 0,
                boss_groups: 0,
                planned_xp: 0,
                gold: 0,
                potion_charges: 0,
                loot_present: false,
                items: Vec::new(),
            });
            continue;
        }
        check_object(mem, offsets, wp, &layout.check_wave, caches)?;
        let wave_number = read_i32(mem, wp + layout.wave.wave)?;
        let wave_type = read_string(
            mem,
            offsets,
            read_u64(mem, wp + layout.wave.wave_type)?,
            MAX_STRING_CHARS,
        )?;
        let level = read_i32(mem, wp + layout.wave.level)?;
        let enemy_arr = read_u64(mem, wp + layout.wave.enemies)?;
        let enemy_ptrs = read_ref_array(mem, offsets, enemy_arr, MAX_ARRAY_LEN)?;
        let mut enemy_count: i64 = 0;
        let mut boss_groups: u32 = 0;
        let mut wave_xp: i128 = 0;
        for ep in enemy_ptrs {
            if ep == 0 {
                issues.push("存在空怪物组引用，已跳过".to_owned());
                continue;
            }
            check_object(mem, offsets, ep, &layout.check_enemy, caches)?;
            let count = read_i32(mem, ep + layout.enemy.count)?;
            let xp = read_i64(mem, ep + layout.enemy.xp)?;
            let is_boss = read_bool_strict(mem, ep + layout.enemy.is_boss)?;
            if count > 0 {
                enemy_count = enemy_count.saturating_add(i64::from(count));
                if is_boss {
                    boss_groups = boss_groups.saturating_add(1);
                }
                wave_xp = wave_xp.saturating_add(i128::from(count) * i128::from(xp.max(0)));
            }
        }
        let planned_xp = i64::try_from(wave_xp).unwrap_or(i64::MAX);
        total_xp = total_xp.saturating_add(planned_xp);

        let loot_ptr = read_u64(mem, wp + layout.wave.loot)?;
        let mut wave_items = Vec::new();
        let (gold, potion_charges, loot_present) = if loot_ptr == 0 {
            (0, 0, false)
        } else {
            check_object(mem, offsets, loot_ptr, &layout.check_loot, caches)?;
            let gold = read_i32(mem, loot_ptr + layout.loot.gold)?;
            let potion_charges = read_i32(mem, loot_ptr + layout.loot.potion_charges)?;
            let items_arr = read_u64(mem, loot_ptr + layout.loot.items)?;
            let item_ptrs = read_ref_array(mem, offsets, items_arr, MAX_ARRAY_LEN)?;
            for ip in item_ptrs {
                if ip == 0 {
                    issues.push("存在空计划物品引用，已跳过".to_owned());
                    continue;
                }
                wave_items.push(read_plan_item(
                    mem,
                    offsets,
                    layout,
                    &dict_map,
                    ip,
                    caches,
                    &mut issues,
                )?);
            }
            (gold, potion_charges, true)
        };
        waves.push(WavePlanWave {
            wave: wave_number,
            wave_type,
            level,
            enemy_count,
            boss_groups,
            planned_xp,
            gold,
            potion_charges,
            loot_present,
            items: wave_items,
        });
    }

    let refs = GateRefs {
        area: area_enum,
        game_state: gs_val,
        mode: mode_val,
        gm_plan,
        wm_plan,
        wm_valid_byte,
        active_map,
        waves_arr,
        waves_len,
    };
    Ok(ParsedBody {
        preview: WavePlanPreview {
            status: WavePlanStatus::Ready,
            reason: None,
            reason_code: None,
            area: Some(enum_name_of(&layout.area_fields.constants, refs.area)),
            game_state: Some(enum_name_of(
                &layout.gm_fields.state_constants,
                refs.game_state,
            )),
            character_mode: Some(enum_name_of(&layout.save_fields.mode_constants, refs.mode)),
            map_id: Some(map_id),
            difficulty: Some(difficulty),
            mythic_tier: Some(mythic_tier),
            is_mythic_map,
            total_planned_xp: total_xp,
            waves,
            issues,
        },
        refs,
    })
}

fn read_plan_item(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    dict_map: &HashMap<String, u64>,
    ip: u64,
    caches: &ReadCaches,
    issues: &mut Vec<String>,
) -> Result<WavePlanItem, Fail> {
    check_object(mem, offsets, ip, &layout.check_item, caches)?;
    let it = &layout.item;
    let drop_id = read_string(
        mem,
        offsets,
        read_u64(mem, ip + it.drop_id)?,
        MAX_STRING_CHARS,
    )?;
    let base_item_id = read_string(
        mem,
        offsets,
        read_u64(mem, ip + it.base_item_id)?,
        MAX_STRING_CHARS,
    )?;
    let slot = read_string(mem, offsets, read_u64(mem, ip + it.slot)?, MAX_STRING_CHARS)?;
    let rarity = read_string(
        mem,
        offsets,
        read_u64(mem, ip + it.rarity)?,
        MAX_STRING_CHARS,
    )?;
    let item_level = read_i32(mem, ip + it.item_level)?;
    let ancient = read_bool_strict(mem, ip + it.ancient)?;
    let black_mist = read_bool_strict(mem, ip + it.black_mist)?;
    let sockets = read_i32(mem, ip + it.sockets)?;
    let qty = read_i32(mem, ip + it.qty)?;

    let mods_arr = read_u64(mem, ip + it.modifiers)?;
    let mod_ptrs = read_ref_array(mem, offsets, mods_arr, MAX_ARRAY_LEN)?;
    let mut modifiers = Vec::with_capacity(mod_ptrs.len());
    for mp in mod_ptrs {
        if mp == 0 {
            if issues.len() < 64 {
                issues.push("存在空词条引用，已跳过".to_owned());
            }
            continue;
        }
        check_object(mem, offsets, mp, &layout.check_modifier, caches)?;
        let stat = read_string(
            mem,
            offsets,
            read_u64(mem, mp + layout.modifier.stat)?,
            MAX_STRING_CHARS,
        )?;
        let modifier_type = read_string(
            mem,
            offsets,
            read_u64(mem, mp + layout.modifier.kind)?,
            MAX_STRING_CHARS,
        )?;
        let vb = read_bytes(mem, mp + layout.modifier.value, 4)?;
        let value = f32::from_le_bytes([vb[0], vb[1], vb[2], vb[3]]);
        modifiers.push(WavePlanModifier {
            stat,
            modifier_type,
            value,
        });
    }
    let def = item_def_of(mem, offsets, layout, dict_map, &base_item_id, caches)?;
    Ok(WavePlanItem {
        drop_id,
        base_item_id,
        slot,
        rarity,
        item_level,
        ancient,
        black_mist,
        sockets,
        qty,
        modifiers,
        def,
    })
}

fn read_gate_refs(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
) -> Option<GateRefs> {
    let gm_obj = singleton_object(mem, offsets, &layout.gm, &layout.check_gm).ok()?;
    let area_obj = singleton_object(mem, offsets, &layout.area, &layout.check_area).ok()?;
    let save_obj = singleton_object(mem, offsets, &layout.save, &layout.check_save).ok()?;
    let wm_obj = read_u64(mem, gm_obj + layout.gm_fields.wave_manager).ok()?;
    let gm_plan = read_u64(mem, gm_obj + layout.gm_fields.plan).ok()?;
    let waves_arr = read_u64(mem, gm_plan + layout.run_plan.waves).ok()?;
    Some(GateRefs {
        area: crate::write::read_int(
            mem,
            area_obj + layout.area_fields.area.offset,
            layout.area_fields.area.size,
        )
        .ok()?,
        game_state: crate::write::read_int(
            mem,
            gm_obj + layout.gm_fields.state.offset,
            layout.gm_fields.state.size,
        )
        .ok()?,
        mode: crate::write::read_int(
            mem,
            save_obj + layout.save_fields.mode.offset,
            layout.save_fields.mode.size,
        )
        .ok()?,
        gm_plan,
        wm_plan: read_u64(mem, wm_obj + layout.wm_fields.plan).ok()?,
        wm_valid_byte: *read_bytes(mem, wm_obj + layout.wm_fields.valid, 1)
            .ok()?
            .first()?,
        active_map: read_u64(mem, gm_obj + layout.gm_fields.active_map).ok()?,
        waves_arr,
        waves_len: read_u64(mem, waves_arr + offsets.array_length).ok()?,
    })
}

fn structural_recheck(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    refs: &GateRefs,
) -> bool {
    let Some(now) = read_gate_refs(mem, offsets, layout) else {
        return false;
    };
    now.area == refs.area
        && now.game_state == refs.game_state
        && now.mode == refs.mode
        && now.gm_plan == refs.gm_plan
        && now.wm_plan == refs.wm_plan
        && now.wm_valid_byte == refs.wm_valid_byte
        && now.active_map == refs.active_map
        && now.waves_arr == refs.waves_arr
        && now.waves_len == refs.waves_len
}

fn read_plan(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &WavePlanLayout,
    caches: &ReadCaches,
) -> WavePlanPreview {
    for attempt in 0..RETRY_ATTEMPTS {
        let recorder = Recorder::new(mem);
        match try_read_once(&recorder, offsets, layout, caches) {
            Ok(body) => {
                if recorder.unchanged() && structural_recheck(mem, offsets, layout, &body.refs) {
                    return body.preview;
                }
            }
            Err(fail @ Fail::Gate { .. }) => {
                if let Fail::Gate {
                    code,
                    message,
                    area,
                    game_state,
                    mode,
                } = fail
                {
                    return WavePlanPreview::unavailable(code, &message, area, game_state, mode);
                }
            }
            Err(Fail::Tear) => {}
        }
        if attempt + 1 < RETRY_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(RETRY_DELAY_MS));
        }
    }
    WavePlanPreview::changing()
}

#[cfg(test)]
mod tests;
