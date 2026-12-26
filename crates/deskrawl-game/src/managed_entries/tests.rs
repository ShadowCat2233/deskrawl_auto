//! `managed_entries` 规则测试与真实模型门控测试（`docs/m13-spec.md` 第 9.3 节）。
//! 测试中的地址、token、偏移与代码字节均为虚构；不含真实混淆标识、token 或偏移常量。

use super::*;
use deskrawl_exec_proto::layout::PAYLOAD_MAX_JSON;
use deskrawl_exec_proto::{ActionsFile, ManagedArmPayload};
use iced_x86::Register::{EBX, R10, R10D, RAX, RBX, RCX, RDI, RDX};
use std::path::PathBuf;

fn real_game_dir() -> Option<PathBuf> {
    std::env::var_os("DESKRAWL_GAME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

#[test]
fn real_model_discovers_all_managed_entries_uniquely_and_fits_payload() {
    let Some(dir) = real_game_dir() else {
        eprintln!(
            "跳过 real_model_discovers_all_managed_entries_uniquely_and_fits_payload：未设置 DESKRAWL_GAME_DIR"
        );
        return;
    };
    let install = crate::install::GameInstall::from_dir(&dir).expect("游戏目录有效");
    let model = GameModel::load(&install).expect("模型加载成功");
    let m = match discover_managed_actions(&model) {
        Ok(m) => m,
        Err(e) => panic!("真实模型托管白名单识别失败：{e} ({e:?})"),
    };
    assert_eq!(m.methods.len(), ManagedKey::ALL.len());
    assert_eq!(m.singletons.len(), SingletonKey::ALL.len());
    assert_eq!(m.fields.len(), FieldKey::ALL.len());
    assert_eq!(m.constants.values().len(), 13);
    m.validate().expect("ManagedActions 离线校验通过");

    // 31 个方法的 token 两两不同（ManagedKey 中除按各自类内 token 唯一外，跨方法 token 也不应复用同一条目）。
    let mut tokens: Vec<u32> = m.methods.iter().map(|e| e.method.token).collect();
    tokens.sort_unstable();
    let before_dedup = tokens.len();
    tokens.dedup();
    assert_eq!(
        tokens.len(),
        before_dedup,
        "不同 ManagedKey 不应指向同一个方法"
    );

    let sel = m.field(FieldKey::SelectedDifficulty).expect("selected");
    let max = m.field(FieldKey::MaxDifficulty).expect("max");
    assert!(sel.is_static && max.is_static);
    assert_eq!(sel.class, max.class);
    assert_ne!(sel.field_offset, max.field_offset);
    assert_ne!(sel.value_type, "");
    for f in &m.fields {
        assert!(!f.value_type.is_empty());
        if !f.is_static {
            assert!(f.field_offset != 0);
        }
    }

    let payload = ManagedArmPayload {
        adapter_id: "m13-offline-test".to_owned(),
        assembly_size: model.pe().bytes().len() as u64,
        assembly_mtime_unix: 1,
        managed: m.clone(),
    };
    payload.validate().expect("ArmManaged 负载离线校验");
    let bytes = payload.encode().expect("编码成功");
    eprintln!(
        "ManagedArmPayload 编码大小 = {} 字节，上限余量阈值 = {}",
        bytes.len(),
        PAYLOAD_MAX_JSON - 4096
    );
    assert!(
        bytes.len() < PAYLOAD_MAX_JSON - 4096,
        "ArmManaged 负载编码后需预留至少 4 KiB 余量"
    );
    let decoded = ManagedArmPayload::decode(&bytes).expect("解码成功");
    assert_eq!(decoded.managed, m);

    // 组装进完整 ActionsFile 校验 + JSON 往返（ExecutorEntries 已自动携带 managed）。
    let base =
        crate::executor_entries::discover_executor_entries(&model).expect("批量入口识别成功");
    assert!(
        base.managed.is_some(),
        "discover_executor_entries 自动生成 managed 段"
    );
    let af = base.to_actions_file().expect("基础 actions.json 有效");
    af.validate().expect("带 managed 的 ActionsFile 校验通过");
    assert_eq!(af.managed, Some(m));
    let json = serde_json::to_vec(&af).expect("序列化成功");
    let back = ActionsFile::parse(&json).expect("反序列化并校验通过");
    assert_eq!(back.managed, af.managed);

    // 本机只读生成的 actions.json 落到 target/（不入库）并重新解析验证。
    let target_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/m13-spike");
    std::fs::create_dir_all(&target_dir).expect("创建输出目录");
    let out_path = target_dir.join("local_actions.json");
    std::fs::write(&out_path, &json).expect("写入 local_actions.json");
    let disk_bytes = std::fs::read(&out_path).expect("读取落盘 actions.json");
    let disk_af = ActionsFile::parse(&disk_bytes).expect("落盘 actions.json 解析与校验通过");
    let disk_m = disk_af.managed.expect("落盘含 managed");
    assert_eq!(disk_m.methods.len(), ManagedKey::ALL.len());
    assert_eq!(disk_m.singletons.len(), SingletonKey::ALL.len());
    assert_eq!(disk_m.fields.len(), 29);

    // managed 为 None 时 ActionsFile 依然合法（旧格式兼容）。
    let mut no_m = af.clone();
    no_m.managed = None;
    no_m.validate()
        .expect("不带 managed 的 actions.json 仍合法");
}

// ---- 合成视图规则测试 ----

const FAKE_BASE: u64 = 0x0000_7F00_0000_0000;

fn bare(m: Mnemonic) -> InsnSummary {
    InsnSummary {
        mnemonic: m,
        op0_kind: OpKind::Register,
        op1_kind: OpKind::Register,
        mem_base: Register::None,
        mem_has_index: false,
        mem_disp: 0,
        mem_bytes: 0,
        op0_reg: Register::None,
        op1_reg: Register::None,
        op1_imm: None,
        target: 0,
        mref_target: None,
    }
}

fn mov_this(dst: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        op0_kind: OpKind::Register,
        op0_reg: dst,
        op1_reg: Register::RCX,
        ..bare(Mnemonic::Mov)
    }
}

fn cmp_byte0(base: Register, off: impl Into<i64>) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Cmp,
        op0_kind: OpKind::Memory,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 1,
        op1_imm: Some(0),
        ..bare(Mnemonic::Cmp)
    }
}

fn byte_store(base: Register, off: impl Into<i64>, val: i64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        op0_kind: OpKind::Memory,
        op1_kind: OpKind::Immediate32,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 1,
        op1_imm: Some(val),
        ..bare(Mnemonic::Mov)
    }
}

fn xor_zero(reg: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Xor,
        op0_kind: OpKind::Register,
        op1_kind: OpKind::Register,
        op0_reg: reg,
        op1_reg: reg,
        ..bare(Mnemonic::Xor)
    }
}

fn ptr_store(base: Register, off: impl Into<i64>, src: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        op0_kind: OpKind::Memory,
        op1_kind: OpKind::Register,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 8,
        op1_reg: src,
        ..bare(Mnemonic::Mov)
    }
}

fn dword_store32(base: Register, off: impl Into<i64>, src: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        op0_kind: OpKind::Memory,
        op1_kind: OpKind::Register,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 4,
        op1_reg: src,
        ..bare(Mnemonic::Mov)
    }
}

fn load_ptr(base: Register, off: impl Into<i64>, dst: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        op0_kind: OpKind::Register,
        op1_kind: OpKind::Memory,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 8,
        op0_reg: dst,
        ..bare(Mnemonic::Mov)
    }
}

fn movzx_at(base: Register, off: impl Into<i64>) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Movzx,
        op0_kind: OpKind::Register,
        op1_kind: OpKind::Memory,
        mem_base: base,
        mem_disp: off.into(),
        mem_bytes: 1,
        op0_reg: Register::EAX,
        ..bare(Mnemonic::Movzx)
    }
}

fn cmp_dword_at(off: i64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Cmp,
        op0_kind: OpKind::Register,
        op1_kind: OpKind::Memory,
        mem_base: Register::RAX,
        mem_disp: off,
        mem_bytes: 4,
        op0_reg: Register::EBX,
        ..bare(Mnemonic::Cmp)
    }
}

fn cmp_dword0_at(off: i64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Cmp,
        op0_kind: OpKind::Memory,
        mem_base: Register::RAX,
        mem_disp: off,
        mem_bytes: 4,
        op1_imm: Some(0),
        ..bare(Mnemonic::Cmp)
    }
}

fn call_va(va: u64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Call,
        op0_kind: OpKind::NearBranch64,
        target: va,
        ..bare(Mnemonic::Call)
    }
}

fn jmp_va(va: u64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Jmp,
        op0_kind: OpKind::NearBranch64,
        target: va,
        ..bare(Mnemonic::Jmp)
    }
}

fn jmp_reg64(r: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Jmp,
        op0_kind: OpKind::Register,
        op0_reg: r,
        ..bare(Mnemonic::Jmp)
    }
}

fn call_indirect_reg(r: Register) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Call,
        op0_kind: OpKind::Register,
        op0_reg: r,
        ..bare(Mnemonic::Call)
    }
}

fn mref_insn(target_va: u64) -> InsnSummary {
    InsnSummary {
        mnemonic: Mnemonic::Mov,
        mref_target: Some(target_va),
        ..bare(Mnemonic::Mov)
    }
}

struct FakeView {
    methods: Vec<MethodDesc>,
    types: Vec<ClassDesc>,
    fields: HashMap<u32, Vec<FieldDesc>>,
    consts: HashMap<u32, Vec<EnumConstant>>,
    analyses: HashMap<u64, Rc<MethodAnalysis>>,
    next_va: u64,
    next_type: u32,
    next_token: u32,
    relocated: bool,
}

impl FakeView {
    fn new() -> Self {
        Self {
            methods: Vec::new(),
            types: Vec::new(),
            fields: HashMap::new(),
            consts: HashMap::new(),
            analyses: HashMap::new(),
            next_va: FAKE_BASE + 0x10_0000,
            next_type: 100,
            next_token: 0x0600_0001,
            relocated: false,
        }
    }

    fn reg_class(&mut self, name: &str) -> u32 {
        self.reg_class_full(name, "", name, SCANNED_IMAGE)
    }

    fn reg_class_full(&mut self, name: &str, ns: &str, full_name: &str, image: &str) -> u32 {
        let idx = self.next_type;
        self.next_type += 1;
        self.types.push(ClassDesc {
            type_index: idx,
            class: ClassRef {
                image: image.to_owned(),
                namespace: ns.to_owned(),
                name: name.to_owned(),
            },
            full_name: full_name.to_owned(),
            is_enum: false,
            is_value_type: false,
            is_interface: false,
            is_generic: false,
            nested: false,
        });
        idx
    }

    fn reg_enum(&mut self, full_name: &str, consts: &[(&str, i64)]) -> u32 {
        let idx = self.reg_class(full_name);
        if let Some(c) = self.types.iter_mut().find(|c| c.type_index == idx) {
            c.is_enum = true;
            c.is_value_type = true;
        }
        self.consts.insert(
            idx,
            consts
                .iter()
                .map(|(n, v)| EnumConstant {
                    name: (*n).to_owned(),
                    value: *v,
                })
                .collect(),
        );
        idx
    }

    fn class_index_of(&self, simple_name: &str) -> u32 {
        self.types
            .iter()
            .find(|c| c.class.name == simple_name)
            .map(|c| c.type_index)
            .expect("类已注册")
    }

    fn alloc_va(&mut self) -> u64 {
        let v = self.next_va;
        self.next_va += 0x100;
        v
    }

    fn add_method(
        &mut self,
        cls_name: &str,
        method_name: &str,
        params: &[&str],
        ret: &str,
        is_static: bool,
        ins: Vec<InsnSummary>,
    ) -> u64 {
        let cls_idx = self.class_index_of(cls_name);
        let cd = self
            .types
            .iter()
            .find(|c| c.type_index == cls_idx)
            .expect("类存在");
        let class = cd.class.clone();
        let type_full_name = cd.full_name.clone();
        let va = self.alloc_va();
        let token = self.next_token;
        self.next_token += 1;
        let ps: Vec<String> = params.iter().map(|s| (*s).to_owned()).collect();
        let param_is_ref = params
            .iter()
            .map(|p| {
                !matches!(
                    *p,
                    "System.Int32"
                        | "System.Boolean"
                        | "EquipSlotId"
                        | "CharacterMode"
                        | "WorldDifficulty"
                )
            })
            .collect();
        self.methods.push(MethodDesc {
            va,
            name: method_name.to_owned(),
            token,
            type_index: cls_idx,
            type_name: type_full_name,
            class,
            is_static,
            params: ps.clone(),
            returns: ret.to_owned(),
            runtime_params: ps,
            runtime_returns: ret.to_owned(),
            param_is_ref,
        });
        self.analyses
            .insert(va, Rc::new(make_fake_analysis(va, ins)));
        va
    }

    fn add_raw_analysis(&mut self, va: u64, ins: Vec<InsnSummary>) {
        self.analyses
            .insert(va, Rc::new(make_fake_analysis(va, ins)));
    }

    fn mutate_analysis(&mut self, va: u64, f: impl FnOnce(&mut MethodAnalysis)) {
        let entry = self.analyses.get(&va).cloned().expect("分析存在");
        let mut cloned = (*entry).clone();
        f(&mut cloned);
        self.analyses.insert(va, Rc::new(cloned));
    }

    fn add_field(
        &mut self,
        cls_name: &str,
        fname: &str,
        ftype: &str,
        is_static: bool,
        is_const: bool,
        offset: u32,
    ) {
        self.add_field_full(
            cls_name,
            fname,
            ftype,
            ftype,
            is_static,
            is_const,
            Some(offset),
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn add_field_full(
        &mut self,
        cls_name: &str,
        fname: &str,
        type_name: &str,
        value_type: &str,
        is_static: bool,
        is_const: bool,
        offset: Option<u32>,
        enum_type_index: Option<u32>,
    ) {
        let cls_idx = self.class_index_of(cls_name);
        self.fields.entry(cls_idx).or_default().push(FieldDesc {
            name: fname.to_owned(),
            type_name: type_name.to_owned(),
            value_type: value_type.to_owned(),
            type_index: 1,
            enum_type_index,
            is_static,
            is_const,
            offset,
        });
    }

    fn find_va(&self, cls_name: &str, params: &[&str], ret: &str, is_static: bool) -> u64 {
        self.methods
            .iter()
            .find(|m| {
                m.class.name == cls_name
                    && m.is_static == is_static
                    && m.params == params.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()
                    && m.returns == ret
            })
            .map(|m| m.va)
            .expect("方法 VA 存在")
    }

    fn singletons_setup(&mut self) {
        for name in [
            "GameManager",
            "TownPortalSystem",
            "SaveSystem",
            "ConsumableItemSystem",
            "Inventory",
            "EquipmentManager",
            "MythicCompletionUI",
            "GameAreaManager",
            "SettingsManager",
        ] {
            let idx = self.reg_class(name);
            self.fields.entry(idx).or_default().push(FieldDesc {
                name: format!("singleton_{name}"),
                type_name: name.to_owned(),
                value_type: name.to_owned(),
                type_index: idx,
                enum_type_index: None,
                is_static: true,
                is_const: false,
                offset: Some(0),
            });
        }
    }
}

fn make_fake_analysis(va: u64, ins: Vec<InsnSummary>) -> MethodAnalysis {
    let mut calls = BTreeSet::new();
    let mut tail_jmps = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut method_refs = BTreeSet::new();
    let mut indirect_call = false;
    let mut indirect_jmp = false;
    for i in &ins {
        if matches!(i.mnemonic, Mnemonic::Call | Mnemonic::Jmp)
            && i.op0_kind == OpKind::NearBranch64
        {
            targets.insert(i.target);
            if i.mnemonic == Mnemonic::Call {
                calls.insert(i.target);
            } else {
                tail_jmps.insert(i.target);
            }
        } else if i.mnemonic == Mnemonic::Call {
            indirect_call = true;
        } else if i.mnemonic == Mnemonic::Jmp {
            indirect_jmp = true;
        }
        if let Some(t) = i.mref_target {
            method_refs.insert(t);
        }
    }
    MethodAnalysis {
        va,
        instructions: ins,
        calls,
        tail_jmps,
        targets,
        indirect_call,
        indirect_jmp,
        types: BTreeSet::new(),
        method_refs,
        literals: BTreeSet::new(),
    }
}

impl ManagedView for FakeView {
    fn methods(&self) -> &[MethodDesc] {
        &self.methods
    }

    fn analysis(&self, va: u64) -> Option<Rc<MethodAnalysis>> {
        self.analyses.get(&va).cloned()
    }

    fn types(&self) -> &[ClassDesc] {
        &self.types
    }

    fn fields(&self, type_index: u32) -> Vec<FieldDesc> {
        self.fields.get(&type_index).cloned().unwrap_or_default()
    }

    fn enum_constants(&self, type_index: u32) -> Vec<EnumConstant> {
        self.consts.get(&type_index).cloned().unwrap_or_default()
    }

    fn entry_window(&self, va: u64) -> Result<EntryWindow, ManagedEntriesError> {
        Ok(EntryWindow {
            rva: u32::try_from(va - FAKE_BASE).unwrap_or(1) + 0x1000,
            window: vec![0x90u8; CODE_DIGEST_LEN],
            relocated: self.relocated,
        })
    }
}

fn fake_reads() -> Reads {
    Reads {
        save_busy: deskrawl_exec_proto::SaveBusyRead {
            class: ClassRef {
                image: SCANNED_IMAGE.to_owned(),
                namespace: String::new(),
                name: "SaveSystem".to_owned(),
            },
            static_field: "singleton_SaveSystem".to_owned(),
            field_offset: 16,
        },
    }
}

// 以下偏移全部为测试专用虚构偏移，不对应任何真实游戏布局。
const PC_OFF: u32 = 80;
const TOWN_OFF: u32 = 160;
const MAP_OFF: u32 = 168;
const FISH_OFF: u32 = 176;
const LD_PICK_OFF: u32 = 184;
const DICT_OFF: u32 = 40;
const WM_REF_OFF: u32 = 120;
const WM_TIER_OFF: u32 = 320;
const GUARD_OFF: u32 = 144;
const GM_SCENE_OFF: u32 = 280;
const GM_ENTER_BUSY_OFF: u32 = 68;
const CLOUD_CNT_OFF: u32 = 288;
const CS_F1: u32 = 200;
const CS_F2: u32 = 208;
const CS_F3: u32 = 216;
const RB_OFF: u32 = 40;
const TB_OFF: u32 = 48;
const CARGO_LIST_OFF: u32 = 200;

fn base_fake() -> FakeView {
    let mut f = FakeView::new();
    f.singletons_setup();

    for cls in [
        "LootDrop",
        "HorseCarriage",
        "MapData",
        "WaveManager",
        "InventorySlot",
        "ItemData",
        "GeneratedItemData",
        "PlayerCombatController",
        "CloudClient",
        "DeathUI",
        "MainMenuUI",
        "SlaveManager",
        "ItemRegistry",
        "DiffHolder",
    ] {
        f.reg_class(cls);
    }
    f.reg_class_full(
        "Object",
        "UnityEngine",
        "UnityEngine.Object",
        "UnityEngine.CoreModule.dll",
    );

    f.reg_enum("GameState", &[("MainMenu", 0), ("Playing", 1)]);
    f.reg_enum("GameArea", &[("Combat", 0), ("Town", 1), ("Fishing", 2)]);
    f.reg_enum("ItemType", &[("Consumable", 2), ("Equipment", 3)]);
    f.reg_enum("ItemEffect", &[("None", 0), ("OpenChest", 2)]);
    f.reg_enum("ItemRarity", &[("Common", 0), ("Divine", 4)]);
    f.reg_enum("EquipSlotType", &[("None", 0), ("Weapon", 1)]);
    f.reg_enum("CharacterMode", &[("Local", 0), ("Online", 1)]);
    f.reg_enum("CombatMapType", &[("Normal", 0), ("Mythic", 1)]);
    let ps_enum = f.reg_enum(
        "PlayerState",
        &[("Running", 0), ("Attacking", 1), ("Dead", 3)],
    );
    f.reg_enum("WorldDifficulty", &[("Normal", 0), ("Nightmare", 1)]);

    // 基础被调目标方法。
    let destroy_va = f.add_method(
        "Object",
        "Destroy",
        &["UnityEngine.Object"],
        TYPE_VOID,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    let add_listener_va = f.add_method(
        "Object",
        "AddListener",
        &["Listener"],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let slave_feg_va = f.add_method(
        "SlaveManager",
        "feg",
        &["SlaveEquipSlot"],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let map_cnl_va = f.add_method(
        "MapData",
        "map_avail",
        &[],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let inv_count_va = f.add_method(
        "Inventory",
        "inv_count",
        &["ItemData"],
        TYPE_INT32,
        false,
        vec![bare(Mnemonic::Ret)],
    );

    // InventoryAdd 与 PickupDrop。
    let inv_add_va = f.add_method(
        "Inventory",
        "inv_add",
        &["ItemData", TYPE_INT32, TYPE_STRING],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let pk_va = f.add_method(
        "LootDrop",
        "pk_drop",
        &[],
        TYPE_VOID,
        false,
        vec![
            mov_this(RDI),
            cmp_byte0(RDI, i64::from(LD_PICK_OFF)),
            byte_store(RDI, LD_PICK_OFF, 1),
            call_va(inv_add_va),
            call_va(destroy_va),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field(
        "LootDrop",
        "picked_flag",
        TYPE_BOOLEAN,
        false,
        false,
        LD_PICK_OFF,
    );

    // CarriagePrune 与 Cargo 列表 getter。
    let ftn_va = f.add_method(
        "HorseCarriage",
        "prune_car",
        &[],
        TYPE_VOID,
        false,
        vec![
            mref_insn(FAKE_BASE + 0x55_000),
            jmp_va(FAKE_BASE + 0xEE_000),
            bare(Mnemonic::Ret),
        ],
    );
    f.mutate_analysis(ftn_va, |a| {
        a.types.insert(PREDICATE_LOOT.to_owned());
    });
    f.add_method(
        "HorseCarriage",
        "get_cargo",
        &[],
        IRO_LIST_LOOT,
        false,
        vec![
            load_ptr(RCX, i64::from(CARGO_LIST_OFF), RAX),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field_full(
        "HorseCarriage",
        "cargo_list",
        LIST_LOOT,
        LIST_LOOT,
        false,
        false,
        Some(CARGO_LIST_OFF),
        None,
    );
    f.add_field("HorseCarriage", "Capacity", TYPE_INT32, false, false, 48);

    // OpenChest。
    f.add_method(
        "ConsumableItemSystem",
        "open_ch",
        &[TYPE_INT32, TYPE_BOOLEAN, "ChestRef"],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );

    // Portal 链。
    let portal_start_va = f.add_method(
        "TownPortalSystem",
        "portal_start",
        &["TownData", "MapData", "FishingMapData"],
        TYPE_BOOLEAN,
        false,
        vec![byte_store(RCX, PC_OFF, 1), bare(Mnemonic::Ret)],
    );
    let town_wrap_va = f.add_method(
        "TownPortalSystem",
        "town_wrap",
        &["TownData"],
        TYPE_BOOLEAN,
        false,
        vec![jmp_va(portal_start_va), bare(Mnemonic::Ret)],
    );
    f.add_method(
        "TownPortalSystem",
        "return_t",
        &[],
        TYPE_BOOLEAN,
        false,
        vec![jmp_va(town_wrap_va), bare(Mnemonic::Ret)],
    );
    f.add_method(
        "TownPortalSystem",
        "get_pc",
        &[],
        TYPE_BOOLEAN,
        false,
        vec![movzx_at(RCX, PC_OFF), bare(Mnemonic::Ret)],
    );
    f.add_method(
        "TownPortalSystem",
        "cancel_p",
        &[],
        TYPE_VOID,
        false,
        vec![
            cmp_byte0(RCX, PC_OFF),
            xor_zero(R10D),
            byte_store(RCX, PC_OFF, 0),
            ptr_store(RCX, TOWN_OFF, R10),
            ptr_store(RCX, MAP_OFF, R10),
            ptr_store(RCX, FISH_OFF, R10),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_method(
        "TownPortalSystem",
        "travel",
        &["MapData"],
        TYPE_BOOLEAN,
        false,
        vec![call_va(portal_start_va), bare(Mnemonic::Ret)],
    );
    f.add_method(
        "TownPortalSystem",
        "entry_ok",
        &["MapData"],
        TYPE_BOOLEAN,
        true,
        vec![
            call_va(map_cnl_va),
            call_va(inv_count_va),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field(
        "TownPortalSystem",
        "pc_field",
        TYPE_BOOLEAN,
        false,
        false,
        PC_OFF,
    );
    f.add_field(
        "TownPortalSystem",
        "town_ref",
        "TownData",
        false,
        false,
        TOWN_OFF,
    );
    f.add_field(
        "TownPortalSystem",
        "map_ref",
        "MapData",
        false,
        false,
        MAP_OFF,
    );
    f.add_field(
        "TownPortalSystem",
        "fish_ref",
        "FishingMapData",
        false,
        false,
        FISH_OFF,
    );

    // MythicTierUnlocked / EnterMythicMap / 底层入图。
    let mtu_va = f.add_method(
        "SaveSystem",
        "mythic_unlock",
        &["MapData", TYPE_INT32],
        TYPE_BOOLEAN,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    let low_duq_va = f.add_method(
        "GameManager",
        "low_load_map",
        &["MapData"],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "GameManager",
        "enter_myth",
        &["MapData", TYPE_INT32],
        TYPE_VOID,
        false,
        vec![
            call_va(mtu_va),
            load_ptr(RDI, i64::from(WM_REF_OFF), RAX),
            dword_store32(RAX, i64::from(WM_TIER_OFF), EBX),
            call_va(low_duq_va),
            bare(Mnemonic::Ret),
        ],
    );

    // 难度静态持有类与 set_difficulty。
    f.add_field("DiffHolder", "wd_cur", "WorldDifficulty", true, false, 0);
    f.add_field("DiffHolder", "wd_max", "WorldDifficulty", true, false, 4);
    f.add_field("DiffHolder", "wd_null", NULLABLE_WD, true, false, 8);
    let writer_va = f.alloc_va();
    f.add_raw_analysis(
        writer_va,
        vec![dword_store32(RDX, 0, EBX), bare(Mnemonic::Ret)],
    );
    f.mutate_analysis(writer_va, |a| {
        a.types.insert("DiffHolder".to_owned());
    });
    f.add_method(
        "DiffHolder",
        "set_diff",
        &[WORLD_DIFFICULTY],
        TYPE_VOID,
        true,
        vec![
            cmp_dword_at(4),
            cmp_dword_at(0),
            call_va(writer_va),
            jmp_reg64(RAX),
            bare(Mnemonic::Ret),
        ],
    );
    // 纯 setter 反例（不写比较读上限/当前、不广播委托，应被排除）。
    f.add_method(
        "DiffHolder",
        "set_diff_raw",
        &[WORLD_DIFFICULTY],
        TYPE_VOID,
        true,
        vec![dword_store32(RDX, 0, EBX), bare(Mnemonic::Ret)],
    );

    // ItemByUid。
    f.add_method(
        "ItemRegistry",
        "by_uid",
        &[TYPE_STRING],
        "GeneratedItemData",
        true,
        vec![bare(Mnemonic::Ret)],
    );

    // EquipmentManager。
    f.add_method(
        "EquipmentManager",
        "eq_write",
        &["ItemData", "EquipSlotId", TYPE_STRING],
        "ItemData",
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_uid",
        &["EquipSlotId"],
        TYPE_STRING,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_s2t",
        &["EquipSlotId"],
        "EquipSlotType",
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_fit",
        &["ItemData", "EquipSlotId"],
        TYPE_BOOLEAN,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_lvl",
        &["ItemData", TYPE_STRING],
        TYPE_BOOLEAN,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_cls",
        &["ItemData"],
        TYPE_BOOLEAN,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_ring",
        &["ItemData", TYPE_STRING, "EquipSlotId"],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_field(
        "EquipmentManager",
        "eq_dict",
        "System.Collections.Generic.Dictionary<EquipSlotId, ItemData>",
        false,
        false,
        DICT_OFF,
    );
    f.add_method(
        "EquipmentManager",
        "eq_item_pure",
        &["EquipSlotId"],
        "ItemData",
        false,
        vec![
            mov_this(RDI),
            load_ptr(RDI, i64::from(DICT_OFF), RAX),
            bare(Mnemonic::Ret),
        ],
    );
    // 有副作用（含委托间接调用）的同签名方法反例。
    f.add_method(
        "EquipmentManager",
        "eq_item_side",
        &["EquipSlotId"],
        "ItemData",
        false,
        vec![
            mov_this(RDI),
            load_ptr(RDI, i64::from(DICT_OFF), RAX),
            call_indirect_reg(RAX),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_method(
        "EquipmentManager",
        "eq_unlock_pure",
        &["EquipSlotId"],
        TYPE_BOOLEAN,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "EquipmentManager",
        "eq_unlock_slave",
        &["EquipSlotId"],
        TYPE_BOOLEAN,
        true,
        vec![call_va(slave_feg_va), bare(Mnemonic::Ret)],
    );
    let ib_va = f.find_va("ItemRegistry", &[TYPE_STRING], "GeneratedItemData", true);
    f.add_method(
        "EquipmentManager",
        "eq_bm",
        &[TYPE_STRING],
        TYPE_BOOLEAN,
        true,
        vec![call_va(ib_va), bare(Mnemonic::Ret)],
    );

    // InventoryClear。
    f.add_method(
        "Inventory",
        "clear_slot",
        &[TYPE_INT32],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );

    // DeathUI 复活/回城链。
    f.add_field("DeathUI", "ReviveButton", "Button", false, false, RB_OFF);
    f.add_field(
        "DeathUI",
        "BackToTownButton",
        "Button",
        false,
        false,
        TB_OFF,
    );
    let gm_revive_va = f.add_method(
        "GameManager",
        "gm_revive_m",
        &[],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let gm_town_va = f.add_method(
        "GameManager",
        "gm_town_m",
        &[],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let cb_rev_va = f.add_method(
        "DeathUI",
        "cb_r",
        &[],
        TYPE_VOID,
        false,
        vec![jmp_va(gm_revive_va), bare(Mnemonic::Ret)],
    );
    let cb_town_va = f.add_method(
        "DeathUI",
        "cb_t",
        &[],
        TYPE_VOID,
        false,
        vec![jmp_va(gm_town_va), bare(Mnemonic::Ret)],
    );
    f.add_method(
        "DeathUI",
        "Awake",
        &[],
        TYPE_VOID,
        false,
        vec![
            mov_this(RBX),
            load_ptr(RBX, i64::from(RB_OFF), RDI),
            mref_insn(cb_rev_va),
            call_va(add_listener_va),
            load_ptr(RBX, i64::from(TB_OFF), RDI),
            mref_insn(cb_town_va),
            call_va(add_listener_va),
            bare(Mnemonic::Ret),
        ],
    );

    // MythicResultAction。
    let wm_fjk_va = f.add_method(
        "WaveManager",
        "wm_check",
        &[TYPE_BOOLEAN],
        TYPE_BOOLEAN,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "MythicCompletionUI",
        "myth_act",
        &[TYPE_BOOLEAN],
        TYPE_VOID,
        false,
        vec![
            cmp_byte0(RCX, GUARD_OFF),
            call_va(wm_fjk_va),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field(
        "MythicCompletionUI",
        "guard_b",
        TYPE_BOOLEAN,
        false,
        false,
        GUARD_OFF,
    );

    // ReconnectLoadSlot 与 gm_enter_game_busy。
    f.add_method(
        "GameManager",
        "reconnect",
        &[TYPE_BOOLEAN, "CharacterMode", TYPE_INT32],
        TYPE_VOID,
        false,
        vec![
            cmp_byte0(RBX, i64::from(GM_ENTER_BUSY_OFF)),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field(
        "GameManager",
        "enter_busy_b",
        TYPE_BOOLEAN,
        false,
        false,
        GM_ENTER_BUSY_OFF,
    );

    // gm_scene_busy / toast / cloud_requests_pending / cloud_session_ready。
    let toast_va = f.add_method(
        "GameManager",
        "toast_busy",
        &[],
        TYPE_VOID,
        true,
        vec![bare(Mnemonic::Ret)],
    );
    f.mutate_analysis(toast_va, |a| {
        a.literals.insert(7);
    });
    f.add_method(
        "GameManager",
        "scene_check",
        &[],
        TYPE_BOOLEAN,
        true,
        vec![
            cmp_byte0(RAX, i64::from(GM_SCENE_OFF)),
            call_va(toast_va),
            bare(Mnemonic::Ret),
        ],
    );
    f.add_field(
        "GameManager",
        "scene_busy_b",
        TYPE_BOOLEAN,
        false,
        false,
        GM_SCENE_OFF,
    );

    let duk_va = f.add_method(
        "GameManager",
        "cloud_pend",
        &[],
        TYPE_BOOLEAN,
        true,
        vec![
            cmp_dword0_at(i64::from(CLOUD_CNT_OFF)),
            bare(Mnemonic::Setg),
            bare(Mnemonic::Ret),
        ],
    );
    f.mutate_analysis(duk_va, |a| {
        a.types.insert("CloudClient".to_owned());
    });
    f.add_field(
        "CloudClient",
        "pend_count",
        TYPE_INT32,
        false,
        false,
        CLOUD_CNT_OFF,
    );
    for off in [CS_F1, CS_F2, CS_F3] {
        f.add_field(
            "CloudClient",
            &format!("cs_bool_{off}"),
            TYPE_BOOLEAN,
            false,
            false,
            off,
        );
    }
    let hud_va = f.add_method(
        "MainMenuUI",
        "cs_ready",
        &[],
        TYPE_BOOLEAN,
        true,
        vec![
            cmp_byte0(RAX, i64::from(CS_F1)),
            cmp_byte0(RAX, i64::from(CS_F2)),
            movzx_at(RAX, i64::from(CS_F3)),
            bare(Mnemonic::Ret),
        ],
    );
    f.mutate_analysis(hud_va, |a| {
        a.types.insert("CloudClient".to_owned());
    });
    // 只读 1 个布尔的反例（应被 3 布尔规则排除）。
    let htp_va = f.add_method(
        "MainMenuUI",
        "cs_one",
        &[],
        TYPE_BOOLEAN,
        true,
        vec![cmp_byte0(RAX, i64::from(CS_F1)), bare(Mnemonic::Ret)],
    );
    f.mutate_analysis(htp_va, |a| {
        a.types.insert("CloudClient".to_owned());
    });

    // SaveSystem 其他方法与字段。
    f.add_method(
        "SaveSystem",
        "load_map",
        &[TYPE_STRING],
        "MapData",
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "SaveSystem",
        "slot_rec",
        &["CharacterMode", TYPE_INT32],
        "SaveSlotRecord",
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_field("SaveSystem", "cm_field", "CharacterMode", false, false, 32);

    // 其余 29 字段的类字段。
    f.add_field("GameManager", "gm_state_f", "GameState", false, false, 16);
    f.add_field("GameManager", "ActiveMap", "MapData", false, false, 24);
    f.add_field_full(
        "GameManager",
        "ground_drops",
        LIST_LOOT,
        LIST_LOOT,
        false,
        false,
        Some(32),
        None,
    );
    f.add_field(
        "GameManager",
        "HorseCarriage",
        "HorseCarriage",
        false,
        false,
        40,
    );
    f.add_field(
        "GameManager",
        "wm_ref",
        "WaveManager",
        false,
        false,
        WM_REF_OFF,
    );
    f.add_field(
        "GameManager",
        "pc_ref",
        "PlayerCombatController",
        false,
        false,
        48,
    );

    f.add_field("GameAreaManager", "area_f", "GameArea", false, false, 24);
    f.add_field_full(
        "PlayerCombatController",
        "pc_state_f",
        "PlayerState",
        "PlayerState",
        false,
        false,
        Some(48),
        Some(ps_enum),
    );

    f.add_field("Inventory", "slots_arr", ARRAY_SLOTS, false, false, 56);
    f.add_field("InventorySlot", "Item", "ItemData", false, false, 16);
    f.add_field("InventorySlot", "Count", TYPE_INT32, false, false, 24);
    f.add_field("InventorySlot", "ItemUid", TYPE_STRING, false, false, 32);
    f.add_field("InventorySlot", "Locked", TYPE_BOOLEAN, false, false, 40);

    f.add_field("ItemData", "Type", "ItemType", false, false, 32);
    f.add_field("ItemData", "Rarity", "ItemRarity", false, false, 36);
    f.add_field("ItemData", "Effect", "ItemEffect", false, false, 56);
    f.add_field("MapData", "MapType", "CombatMapType", false, false, 32);
    f.add_field(
        "GeneratedItemData",
        "Locked",
        TYPE_BOOLEAN,
        false,
        false,
        72,
    );

    f.add_field(
        "WaveManager",
        "tier_int",
        TYPE_INT32,
        false,
        false,
        WM_TIER_OFF,
    );

    // 原生自动推进设置单例与两个白名单方法。
    f.reg_enum("AutoRunMode", &[("Off", 0), ("Rerun", 1), ("NextStage", 2)]);
    f.add_method(
        "SettingsManager",
        "get_auto_run",
        &[],
        "AutoRunMode",
        false,
        vec![bare(Mnemonic::Ret)],
    );
    f.add_method(
        "SettingsManager",
        "set_auto_run",
        &["AutoRunMode"],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );

    // 记录 pk_va 避免未使用警告（测试内也可直接用 find_va 获取）。
    let _ = pk_va;
    f
}

impl FakeView {
    fn remove_method(&mut self, va: u64) {
        self.methods.retain(|m| m.va != va);
        self.analyses.remove(&va);
    }

    fn duplicate_method(&mut self, va: u64) -> u64 {
        let mut m = self
            .methods
            .iter()
            .find(|m| m.va == va)
            .cloned()
            .expect("方法存在");
        let va2 = self.alloc_va();
        m.va = va2;
        m.token = self.next_token;
        self.next_token += 1;
        self.methods.push(m);
        let mut a = (*self.analyses.get(&va).cloned().expect("分析存在")).clone();
        a.va = va2;
        self.analyses.insert(va2, Rc::new(a));
        va2
    }

    fn filter_methods(&mut self, cls: &str, pred: impl Fn(&MethodDesc) -> bool) {
        let doomed: Vec<u64> = self
            .methods
            .iter()
            .filter(|m| m.class.name == cls && pred(m))
            .map(|m| m.va)
            .collect();
        self.methods.retain(|m| !doomed.contains(&m.va));
    }
}

fn expect_not_found(r: Result<ManagedActions, ManagedEntriesError>, label: &str) {
    match r {
        Err(ManagedEntriesError::NotFound { .. }) => {}
        Err(e) => panic!("{label}：期望 NotFound，实际 {e:?}"),
        Ok(_) => panic!("{label}：期望 NotFound，实际识别成功"),
    }
}

fn expect_not_unique(r: Result<ManagedActions, ManagedEntriesError>, label: &str) {
    match r {
        Err(ManagedEntriesError::NotUnique { .. }) => {}
        Err(e) => panic!("{label}：期望 NotUnique，实际 {e:?}"),
        Ok(_) => panic!("{label}：期望 NotUnique，实际识别成功"),
    }
}

#[test]
fn synthetic_base_world_discovers_and_validates_all_managed_keys() {
    let f = base_fake();
    let m = discover_managed_with(&f, fake_reads()).expect("虚构世界全部规则应唯一识别成功");
    m.validate().expect("合成 ManagedActions 离线校验通过");
    assert_eq!(m.methods.len(), ManagedKey::ALL.len());
    assert_eq!(m.singletons.len(), SingletonKey::ALL.len());
    assert_eq!(m.fields.len(), 29);
    assert_eq!(m.constants.game_state_main_menu, 0);
    assert_eq!(m.constants.item_effect_open_chest, 2);
    assert_eq!(m.constants.player_state_dead, 3);
    assert_eq!(m.constants.combat_map_type_mythic, 1);
    // 难度静态字段偏移允许首槽为 0。
    assert_eq!(
        m.field(FieldKey::SelectedDifficulty)
            .expect("sel")
            .field_offset,
        0
    );

    // 共享宿主辅助偏移函数也在虚构视图上给出正确结构结果。
    assert_eq!(cloud_pending_count_offset(&f).ok(), Some(CLOUD_CNT_OFF));
    assert_eq!(
        cloud_session_flag_offsets(&f).ok(),
        Some(vec![CS_F1, CS_F2, CS_F3])
    );
    assert_eq!(carriage_cargo_offset(&f).ok(), Some(CARGO_LIST_OFF));
    assert_eq!(gm_scene_busy_offset(&f).ok(), Some(GM_SCENE_OFF));
    assert_eq!(portal_casting_offset(&f).ok(), Some(PC_OFF));
    assert_eq!(wm_mythic_target_tier_offset(&f).ok(), Some(WM_TIER_OFF));
    let (_, so, mo) = difficulty_static_layout(&f).expect("难度布局");
    assert_eq!((so, mo), (0, 4));
}

#[test]
fn auto_run_methods_and_enum_constant_perturbations() {
    // 缺 get_auto_run：NotFound 且不泄露 0x 地址。
    let mut f = base_fake();
    let va = f.find_va("SettingsManager", &[], "AutoRunMode", false);
    f.remove_method(va);
    let err = discover_managed_with(&f, fake_reads()).expect_err("缺 get_auto_run 应失败");
    assert!(
        matches!(err, ManagedEntriesError::NotFound { .. }),
        "{err:?}"
    );

    // 同签名 set_auto_run 两个候选：NotUnique。
    let mut f2 = base_fake();
    f2.add_method(
        "SettingsManager",
        "dup_set_auto_run",
        &["AutoRunMode"],
        TYPE_VOID,
        false,
        vec![bare(Mnemonic::Ret)],
    );
    let err2 = discover_managed_with(&f2, fake_reads()).expect_err("重复 set_auto_run 应失败");
    assert!(
        matches!(err2, ManagedEntriesError::NotUnique { .. }),
        "{err2:?}"
    );

    // AutoRunMode 常量值被改动（NextStage 不是 2）：Constant。
    let mut f3 = base_fake();
    let ar_ti = f3.class_index_of("AutoRunMode");
    if let Some(cs) = f3.consts.get_mut(&ar_ti) {
        for c in cs.iter_mut() {
            if c.name == "NextStage" {
                c.value = 3;
            }
        }
    }
    let err3 = discover_managed_with(&f3, fake_reads()).expect_err("枚举常量异常应失败");
    assert!(
        matches!(err3, ManagedEntriesError::Constant { .. }),
        "{err3:?}"
    );
}

#[test]
fn inventory_add_zero_or_two_candidates_errors() {
    let mut f = base_fake();
    let va = f.find_va(
        "Inventory",
        &["ItemData", TYPE_INT32, TYPE_STRING],
        TYPE_BOOLEAN,
        false,
    );
    f.remove_method(va);
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "inventory_add 缺失",
    );

    let mut f2 = base_fake();
    f2.duplicate_method(va);
    expect_not_unique(
        discover_managed_with(&f2, fake_reads()),
        "inventory_add 重复",
    );
}

#[test]
fn open_chest_requires_third_param_reference() {
    let mut f = base_fake();
    for m in &mut f.methods {
        if m.class.name == "ConsumableItemSystem" {
            m.param_is_ref[2] = false;
        }
    }
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "open_chest 第三参非引用",
    );
}

#[test]
fn pickup_drop_duplicate_and_carriage_prune_tail_jmp_required() {
    let mut f = base_fake();
    let pk = f.find_va("LootDrop", &[], TYPE_VOID, false);
    f.duplicate_method(pk);
    expect_not_unique(
        discover_managed_with(&f, fake_reads()),
        "pickup_drop 双候选",
    );

    let mut f2 = base_fake();
    let cp = f2.find_va("HorseCarriage", &[], TYPE_VOID, false);
    f2.mutate_analysis(cp, |a| {
        a.tail_jmps.clear();
        a.targets.clear();
        a.instructions.retain(|i| i.mnemonic != Mnemonic::Jmp);
    });
    expect_not_found(
        discover_managed_with(&f2, fake_reads()),
        "carriage_prune 无尾跳",
    );
}

#[test]
fn cancel_portal_excludes_multibranch_land_method_and_rejects_duplicate_pure() {
    let mut f = base_fake();
    // 构造类似多分支落地方法的反例：同样写 0 清三引用，但调用了 GameManager Void 方法。
    let gm_map_void = f.find_va("GameManager", &["MapData"], TYPE_VOID, false);
    f.add_method(
        "TownPortalSystem",
        "land_like",
        &[],
        TYPE_VOID,
        false,
        vec![
            cmp_byte0(RCX, i64::from(PC_OFF)),
            xor_zero(R10D),
            byte_store(RCX, PC_OFF, 0),
            ptr_store(RCX, TOWN_OFF, R10),
            ptr_store(RCX, MAP_OFF, R10),
            ptr_store(RCX, FISH_OFF, R10),
            call_va(gm_map_void),
            bare(Mnemonic::Ret),
        ],
    );
    // 正例仍唯一识别成功（反例被排除）。
    discover_managed_with(&f, fake_reads()).expect("多分支落地反例被排除");

    // 去掉该排除条件干扰下的另一个纯清理副本则应报 NotUnique。
    let pure_va = f
        .methods
        .iter()
        .find(|m| m.name == "cancel_p")
        .map(|m| m.va)
        .expect("cancel_p 存在");
    f.duplicate_method(pure_va);
    expect_not_unique(discover_managed_with(&f, fake_reads()), "纯取消方法重复");
}

#[test]
fn map_entry_ok_rejects_string_literal_or_duplicate() {
    let mut f = base_fake();
    let meo = f.find_va("TownPortalSystem", &["MapData"], TYPE_BOOLEAN, true);
    f.mutate_analysis(meo, |a| {
        a.literals.insert(42);
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "map_entry_ok 引用字面量",
    );

    let mut f2 = base_fake();
    f2.duplicate_method(meo);
    expect_not_unique(
        discover_managed_with(&f2, fake_reads()),
        "map_entry_ok 重复",
    );
}

#[test]
fn portal_return_town_duplicate_wrapper_and_portal_casting_unwritten_offset() {
    let mut f = base_fake();
    let rt = f
        .methods
        .iter()
        .find(|m| m.name == "return_t")
        .map(|m| m.va)
        .expect("return_t");
    f.duplicate_method(rt);
    expect_not_unique(discover_managed_with(&f, fake_reads()), "return_town 重复");

    // portal_start 不写 1 到 PC_OFF（改写其他偏移）则 portal_casting 定位失败。
    let mut f2 = base_fake();
    let ps = find_portal_start(&f2).expect("portal_start").va;
    f2.mutate_analysis(ps, |a| {
        for i in &mut a.instructions {
            if i.mnemonic == Mnemonic::Mov && i.op0_kind == OpKind::Memory {
                i.mem_disp = 999;
            }
        }
    });
    assert!(
        portal_casting_offset(&f2).is_err(),
        "未被 portal_start 写 1 的偏移不被采纳"
    );
}

#[test]
fn item_by_uid_global_duplicate_rejected() {
    let mut f = base_fake();
    // 在另一个类上再加一个 Assembly-CSharp.dll 静态 (String)->GeneratedItemData 方法。
    f.reg_class("OtherRegistry");
    f.add_method(
        "OtherRegistry",
        "by_uid2",
        &[TYPE_STRING],
        "GeneratedItemData",
        true,
        vec![bare(Mnemonic::Ret)],
    );
    expect_not_unique(
        discover_managed_with(&f, fake_reads()),
        "item_by_uid 全局重复",
    );
}

#[test]
fn equip_slot_item_side_effect_and_unlock_slave_filters() {
    // 纯 getter 也变成间接调用时，应无候选（不选有副作用的 eq_item_side）。
    let mut f = base_fake();
    let pure_va = f.find_va("EquipmentManager", &["EquipSlotId"], "ItemData", false);
    // 精确定位纯方法（名字 eq_item_pure）
    let pure_va2 = f
        .methods
        .iter()
        .find(|m| m.name == "eq_item_pure")
        .map(|m| m.va)
        .unwrap_or(pure_va);
    f.mutate_analysis(pure_va2, |a| {
        a.indirect_call = true;
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "equip_slot_item 两个都有副作用时不选",
    );

    // 移除有副作用反例不影响纯 getter 的唯一识别。
    let mut f2 = base_fake();
    f2.filter_methods("EquipmentManager", |m| m.name == "eq_item_side");
    discover_managed_with(&f2, fake_reads()).expect("只剩纯 equip_slot_item 时应识别成功");
}

#[test]
fn equip_slot_unlocked_zero_and_duplicate_pure() {
    let mut f = base_fake();
    f.filter_methods("EquipmentManager", |m| {
        m.is_static && m.params == vec!["EquipSlotId".to_owned()] && m.returns == TYPE_BOOLEAN
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "equip_slot_unlocked 全移除",
    );

    let mut f2 = base_fake();
    let pure = f2
        .methods
        .iter()
        .find(|m| m.name == "eq_unlock_pure")
        .map(|m| m.va)
        .expect("纯解锁");
    f2.duplicate_method(pure);
    expect_not_unique(
        discover_managed_with(&f2, fake_reads()),
        "equip_slot_unlocked 纯候选重复",
    );
}

#[test]
fn equip_black_mist_hidden_requires_item_by_uid_call() {
    let mut f = base_fake();
    let bm = f
        .methods
        .iter()
        .find(|m| m.name == "eq_bm")
        .map(|m| m.va)
        .expect("eq_bm");
    f.mutate_analysis(bm, |a| {
        a.targets.clear();
        a.calls.clear();
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "black_mist 未调 item_by_uid",
    );
}

#[test]
fn death_buttons_chain_failures() {
    let mut f = base_fake();
    // 破坏 revive 回调的尾跳（改尾跳为空），revive_restart 应 NotFound。
    let cb_r = f
        .methods
        .iter()
        .find(|m| m.name == "cb_r")
        .map(|m| m.va)
        .expect("cb_r");
    f.mutate_analysis(cb_r, |a| {
        a.tail_jmps.clear();
    });
    expect_not_found(discover_managed_with(&f, fake_reads()), "revive 回调无尾跳");

    // ReviveButton 字段重复（两个同名字段）→ 按钮字段不唯一报错。
    let mut f2 = base_fake();
    let dui = f2.class_index_of("DeathUI");
    f2.fields
        .get_mut(&dui)
        .expect("DeathUI 字段")
        .push(FieldDesc {
            name: "ReviveButton".to_owned(),
            type_name: "Button".to_owned(),
            value_type: "Button".to_owned(),
            type_index: 1,
            enum_type_index: None,
            is_static: false,
            is_const: false,
            offset: Some(88),
        });
    assert!(
        discover_managed_with(&f2, fake_reads()).is_err(),
        "按钮字段不唯一时报错"
    );
}

#[test]
fn mythic_result_action_requires_wave_manager_call() {
    let mut f = base_fake();
    let mra = f
        .methods
        .iter()
        .find(|m| m.name == "myth_act")
        .map(|m| m.va)
        .expect("myth_act");
    f.mutate_analysis(mra, |a| {
        a.targets.clear();
        a.calls.clear();
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "mythic_result_action 不调 WaveManager",
    );
}

#[test]
fn cloud_methods_filter_toast_and_three_bools() {
    let mut f = base_fake();
    let toast_va = f
        .methods
        .iter()
        .find(|m| m.name == "toast_busy")
        .map(|m| m.va)
        .expect("toast");
    let duk_real = f
        .methods
        .iter()
        .find(|m| m.name == "cloud_pend")
        .map(|m| m.va)
        .expect("cloud_pend");
    f.mutate_analysis(duk_real, |a| {
        a.targets.insert(toast_va);
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "cloud_requests_pending 调了弹窗方法",
    );
    assert!(
        cloud_pending_count_offset(&f).is_err(),
        "cloud_requests_pending 失效时宿主计数偏移也不应返回"
    );

    // cloud_session_ready 少读一个布尔（只剩 2 个布尔）→ 0 候选。
    let mut f2 = base_fake();
    let hud = f2
        .methods
        .iter()
        .find(|m| m.name == "cs_ready")
        .map(|m| m.va)
        .expect("cs_ready");
    f2.mutate_analysis(hud, |a| {
        a.instructions.retain(|i| !(i.mnemonic == Mnemonic::Movzx));
    });
    expect_not_found(
        discover_managed_with(&f2, fake_reads()),
        "cloud_session_ready 只有 2 个布尔字段",
    );
}

#[test]
fn set_difficulty_writer_cross_check_required() {
    let mut f = base_fake();
    // 删掉内部写入体对 DiffHolder 类型的引用，使 calls_writer 不成立。
    let dkt = f
        .methods
        .iter()
        .find(|m| m.name == "set_diff")
        .map(|m| m.va)
        .expect("dkt");
    let writer_va = f
        .analyses
        .get(&dkt)
        .and_then(|a| a.calls.iter().next().copied())
        .unwrap_or(0);
    f.mutate_analysis(writer_va, |a| {
        a.types.clear();
    });
    expect_not_found(
        discover_managed_with(&f, fake_reads()),
        "set_difficulty 内部写入体类不符",
    );

    let mut f2 = base_fake();
    f2.duplicate_method(dkt);
    expect_not_unique(
        discover_managed_with(&f2, fake_reads()),
        "set_difficulty 双候选",
    );
}

#[test]
fn singleton_duplicate_self_static_field_rejected() {
    let mut f = base_fake();
    let inv = f.class_index_of("Inventory");
    let mut extra = f.fields.get(&inv).expect("Inventory 字段")[0].clone();
    extra.type_name = "Inventory".to_owned();
    extra.value_type = "Inventory".to_owned();
    extra.name = "extra_singleton".to_owned();
    extra.is_static = true;
    extra.offset = Some(8);
    f.fields.get_mut(&inv).expect("Inventory 字段").push(extra);
    assert!(
        matches!(
            discover_managed_with(&f, fake_reads()),
            Err(ManagedEntriesError::NotUnique { .. })
        ),
        "单例字段不唯一返回 NotUnique"
    );
}

#[test]
fn instance_field_offset_zero_and_missing_constant_rejected() {
    let mut f = base_fake();
    // 把某个非静态字段偏移改为 0（field_offset_checked 拒绝实例偏移 0）。
    let hc = f.class_index_of("HorseCarriage");
    for fld in f.fields.get_mut(&hc).expect("HC 字段") {
        if fld.name == "Capacity" {
            fld.offset = Some(0);
        }
    }
    assert!(
        discover_managed_with(&f, fake_reads()).is_err(),
        "实例字段偏移 0 被拒绝"
    );

    let mut f2 = base_fake();
    // 删掉 ItemEffect.OpenChest 常量 → build_constants 报错。
    for list in f2.consts.values_mut() {
        list.retain(|c| !(c.name == "OpenChest"));
    }
    expect_not_found_const(discover_managed_with(&f2, fake_reads()));
}

fn expect_not_found_const(r: Result<ManagedActions, ManagedEntriesError>) {
    match r {
        Err(ManagedEntriesError::Constant { .. }) => {}
        other => panic!("期望 Constant 错误，实际 {other:?}"),
    }
}

#[test]
fn entry_window_relocated_rejected() {
    let mut f = base_fake();
    f.relocated = true;
    assert!(
        matches!(
            discover_managed_with(&f, fake_reads()),
            Err(ManagedEntriesError::Relocated { .. })
        ),
        "入口代码含重定位时拒绝"
    );
}

#[test]
fn error_messages_contain_no_addresses_or_hex_tokens() {
    let mut f = base_fake();
    let va = f.find_va(
        "Inventory",
        &["ItemData", TYPE_INT32, TYPE_STRING],
        TYPE_BOOLEAN,
        false,
    );
    f.remove_method(va);
    let err = discover_managed_with(&f, fake_reads()).expect_err("应失败");
    for text in [format!("{err}"), format!("{err:?}")] {
        assert!(
            !text.contains("0x"),
            "错误信息不应含十六进制地址/token：{text}"
        );
        assert!(
            !text.contains(&va.to_string()),
            "错误信息不应含地址数值：{text}"
        );
    }
}

#[test]
fn source_lint_no_hardcoded_large_literals_or_obfuscated_short_names() {
    let src = include_str!("../managed_entries.rs");
    // 去掉注释行后扫描数字字面量：十六进制不得超过 4 位（< 65536，容不下 RVA/VA/token/字段偏移），
    // 十进制不超过 10000（除规范允许的常量范围上限 1_000_000 外）。
    for raw_line in src.lines() {
        let line = raw_line.split_once("//").map_or(raw_line, |(a, _)| a);
        let mut rest = line;
        while let Some(pos) = rest.find("0x") {
            let after = &rest[pos + 2..];
            let hex: String = after
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                .collect();
            let digits = hex.replace('_', "");
            assert!(
                digits.len() <= 4,
                "源码中出现超过 4 位的十六进制字面量 0x{hex}"
            );
            rest = &after[hex.len()..];
        }
        // 扫描十进制整数 token（先剔除十六进制字面量再扫，避免把十六进制里的数字串误判成十进制）。
        let mut no_hex = String::new();
        let mut rem = line;
        while let Some(pos) = rem.find("0x") {
            no_hex.push_str(&rem[..pos]);
            let after = &rem[pos + 2..];
            let hex: String = after
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                .collect();
            let adv = hex.len();
            rem = &after[adv..];
        }
        no_hex.push_str(rem);
        let chars: Vec<char> = no_hex.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i].is_ascii_digit() {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
                // 标识符内部的数字片段（如 code_sha256_16 中的 256_16）不算数字字面量。
                if start > 0
                    && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_')
                {
                    continue;
                }
                if i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '_') {
                    continue;
                }
                let tok: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                if let Ok(v) = tok.parse::<u64>() {
                    assert!(
                        v <= 10_000 || tok == "1000000",
                        "源码中出现可疑大十进制字面量 {tok}"
                    );
                }
            } else {
                i += 1;
            }
        }
    }
    // 字符串字面量中不应出现疑似 2–3 字符的全小写混淆标识（枚举常量名与未混淆字段名均不在此形态内）。
    // 这里只检查已知规则中绝不能出现的拼接地址字符串模式，避免误伤 "type" 等普通词。
    assert!(!src.contains("concat!"), "不得用字符串拼接伪装标识符");
}
