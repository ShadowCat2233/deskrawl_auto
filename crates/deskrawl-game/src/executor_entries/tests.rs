//! 入口识别规则的单元测试。方法名、类型索引、token、地址与代码字节全部是虚构的；
//! 只有规则本身依赖的结构性类型名（面板、仓库等）与规范一致。

use super::*;

const BASE: u64 = 0x0000_7FF6_1000_0000;
const LAMBDA: u64 = BASE + 0x1000;
const SCRAP: u64 = BASE + 0x2000;
const AWAKE_VA: u64 = BASE + 0x3000;
const SELL: u64 = BASE + 0x3100;
const REFRESH: u64 = BASE + 0x3200;
const DEPOSIT: u64 = BASE + 0x4000;
const WITHDRAW: u64 = BASE + 0x4100;
const CALLER: u64 = BASE + 0x5000;
const COMBAT: u64 = BASE + 0x6000;
const SLOT_CHECK: u64 = BASE + 0x7000;
const PAGE_CHECK: u64 = BASE + 0x7100;
const NOTIFY: u64 = BASE + 0x7200;
const NOTIFY_INV: u64 = BASE + 0x7210;
const SLOT_FTS: u64 = BASE + 0x7300;
const MOVE_IN: u64 = BASE + 0x8000;
const MOVE_OUT: u64 = BASE + 0x8100;
const MOVE_RE: u64 = BASE + 0x8200;
const MOVE_NOT: u64 = BASE + 0x8300;

const LAMBDA_T: u32 = 9;
const SCRAP_T: u32 = 10;
const MERCHANT_T: u32 = 11;
const STORAGE_T: u32 = 12;
const COMBAT_T: u32 = 13;
const STORAGE_UI_T: u32 = 14;
const RULES_T: u32 = 15;
const SLOT_T: u32 = 16;

const GAME_IMAGE: &str = "Assembly-CSharp.dll";

#[derive(Default)]
struct Fake {
    features: HashMap<u64, CodeFeatures>,
    code: HashMap<u64, Vec<u8>>,
    classes: HashMap<u32, ClassFacts>,
    windows: HashMap<u64, EntryCode>,
}

impl GameView for Fake {
    fn features(&self, va: u64) -> Option<CodeFeatures> {
        self.features.get(&va).cloned()
    }

    fn forwarder_code(&self, va: u64) -> Result<Vec<u8>, GameError> {
        self.code.get(&va).cloned().ok_or(GameError::InvalidPe {
            reason: "虚构映像中没有这段代码".to_owned(),
        })
    }

    fn class_facts(&self, type_index: u32) -> Result<ClassFacts, GameError> {
        self.classes
            .get(&type_index)
            .cloned()
            .ok_or(GameError::InvalidMetadata {
                reason: "虚构元数据中没有这个类型".to_owned(),
            })
    }

    fn entry_code(&self, va: u64) -> Result<EntryCode, GameError> {
        self.windows
            .get(&va)
            .cloned()
            .ok_or(GameError::OutOfBounds {
                context: "入口代码",
                offset: 0,
                len: CODE_DIGEST_LEN as u64,
                size: 0,
            })
    }
}

fn record(
    type_index: u32,
    type_name: &str,
    name: &str,
    token: u32,
    is_static: bool,
    params: &[&str],
    returns: &str,
) -> MethodRecord {
    MethodRecord {
        image: GAME_IMAGE.to_owned(),
        type_index,
        type_name: type_name.to_owned(),
        name: name.to_owned(),
        token,
        is_static,
        params: params.iter().map(|p| (*p).to_owned()).collect(),
        returns: returns.to_owned(),
        runtime_params: params.iter().map(|p| runtime_form(p)).collect(),
        runtime_returns: runtime_form(returns),
    }
}

/// 夹具里的类型名都不含反引号与嵌套泛型定义，显示写法到运行时写法只差分隔符。
fn runtime_form(display: &str) -> String {
    display.replace(", ", ",").replace('+', ".")
}

fn scrap_method() -> MethodRecord {
    record(
        SCRAP_T,
        "Fixture.Scrap",
        "Qm",
        0x0600_0101,
        true,
        &[RARITY_TYPE],
        TYPE_INT32,
    )
}

fn sell_method() -> MethodRecord {
    record(
        MERCHANT_T,
        SELL_PANEL,
        "Vk",
        0x0600_0202,
        false,
        &[],
        TYPE_VOID,
    )
}

fn move_method(name: &str, token: u32, returns: &str) -> MethodRecord {
    record(
        STORAGE_T,
        STORAGE,
        name,
        token,
        false,
        &[TYPE_INT32, TYPE_INT32, TYPE_INT32],
        returns,
    )
}

fn deposit_method(name: &str, token: u32) -> MethodRecord {
    record(STORAGE_T, STORAGE, name, token, false, &[], DEPOSIT_RETURN)
}

/// 虚构的叶 lambda：`xor edx,edx`，按 `arg` 给 `ecx` 赋值（0 用 `xor ecx,ecx`），再 `jmp` 到目标。
fn forwarder(va: u64, arg: Option<u32>, target: u64) -> Vec<u8> {
    let mut code = vec![0x33, 0xD2];
    match arg {
        Some(0) => code.extend([0x33, 0xC9]),
        Some(v) => {
            code.push(0xB9);
            code.extend(v.to_le_bytes());
        }
        None => {}
    }
    let next = va + code.len() as u64 + 5;
    let rel = (target as i64 - next as i64) as i32;
    code.push(0xE9);
    code.extend(rel.to_le_bytes());
    code.resize(FORWARDER_WINDOW as usize, 0xCC);
    code
}

fn window(seed: u8) -> Vec<u8> {
    (0..CODE_DIGEST_LEN as u8)
        .map(|i| i.wrapping_mul(7) ^ seed)
        .collect()
}

fn calls(targets: &[u64]) -> CodeFeatures {
    CodeFeatures {
        calls: targets.iter().copied().collect(),
        ..CodeFeatures::default()
    }
}

fn class(namespace: &str, name: &str, singletons: &[&str]) -> ClassFacts {
    ClassFacts {
        image: Some(GAME_IMAGE.to_owned()),
        namespace: namespace.to_owned(),
        name: name.to_owned(),
        nested: false,
        singletons: singletons.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// 虚构世界：四个品质 lambda、静态分解方法、商人面板（Awake、出售、另一个带参数的方法）、
/// 仓库（存入与“全部取出”）、仓库面板的调用者、战斗自动化方法与一个静态格子检查。
fn world() -> (Catalog, Fake) {
    let mut catalog = Catalog::default();
    let mut fake = Fake::default();
    for i in 0..4u32 {
        let va = LAMBDA + 0x40 * u64::from(i);
        catalog.insert(
            va,
            record(
                LAMBDA_T,
                SALVAGE_LAMBDAS,
                &format!("<Fx>b__{i}"),
                0x0600_0010 + i,
                false,
                &[],
                TYPE_VOID,
            ),
        );
        fake.code.insert(va, forwarder(va, Some(i), SCRAP));
    }
    catalog.insert(SCRAP, scrap_method());
    catalog.insert(
        AWAKE_VA,
        record(
            MERCHANT_T,
            SELL_PANEL,
            AWAKE,
            0x0600_0201,
            false,
            &[],
            TYPE_VOID,
        ),
    );
    catalog.insert(SELL, sell_method());
    catalog.insert(
        REFRESH,
        record(
            MERCHANT_T,
            SELL_PANEL,
            "Rf",
            0x0600_0203,
            false,
            &["System.Int32"],
            TYPE_VOID,
        ),
    );
    catalog.insert(DEPOSIT, deposit_method("Dp", 0x0600_0301));
    catalog.insert(WITHDRAW, deposit_method("Wd", 0x0600_0302));
    catalog.insert(
        CALLER,
        record(
            STORAGE_UI_T,
            STORAGE_PANEL,
            "OnDeposit",
            0x0600_0401,
            false,
            &[],
            TYPE_VOID,
        ),
    );
    catalog.insert(
        COMBAT,
        record(
            COMBAT_T,
            COMBAT_AUTOMATION,
            "Zz",
            0x0600_0501,
            false,
            &[],
            TYPE_INT32,
        ),
    );
    catalog.insert(
        SLOT_CHECK,
        record(
            RULES_T,
            "Fixture.SlotRules",
            "Ck",
            0x0600_0601,
            true,
            &[SLOT_TYPE],
            TYPE_BOOLEAN,
        ),
    );
    catalog.insert(
        PAGE_CHECK,
        record(
            STORAGE_T,
            STORAGE,
            "Pc",
            0x0600_0701,
            false,
            &["System.Int32"],
            TYPE_BOOLEAN,
        ),
    );
    catalog.insert(
        NOTIFY,
        record(STORAGE_T, STORAGE, "Nt", 0x0600_0702, false, &[], TYPE_VOID),
    );
    // 背包+仓库通知：调用只通知仓库的 NOTIFY。
    catalog.insert(
        NOTIFY_INV,
        record(STORAGE_T, STORAGE, "Nv", 0x0600_0704, false, &[], TYPE_VOID),
    );
    fake.features.insert(NOTIFY_INV, calls(&[NOTIFY]));
    catalog.insert(
        SLOT_FTS,
        record(
            SLOT_T,
            SLOT_TYPE,
            "Fs",
            0x0600_0703,
            true,
            &[SLOT_TYPE, SLOT_TYPE, "System.Int32"],
            TYPE_BOOLEAN,
        ),
    );
    catalog.insert(MOVE_IN, move_method("MvIn", 0x0600_0711, TYPE_BOOLEAN));
    catalog.insert(MOVE_OUT, move_method("MvOut", 0x0600_0712, TYPE_BOOLEAN));
    catalog.insert(MOVE_RE, move_method("MvRe", 0x0600_0713, TYPE_VOID));
    catalog.insert(MOVE_NOT, move_method("MvX", 0x0600_0714, TYPE_BOOLEAN));

    fake.features.insert(
        AWAKE_VA,
        CodeFeatures {
            method_refs: BTreeSet::from([
                sell_method().label(),
                format!("{TYPE_VOID} {SELL_PANEL}::Rf(System.Int32)"),
                format!("static {TYPE_VOID} {SELL_PANEL}::Hp()"),
            ]),
            ..CodeFeatures::default()
        },
    );
    let mut sell = calls(&[SLOT_CHECK]);
    sell.types.insert(SAVE_SYSTEM.to_owned());
    fake.features.insert(SELL, sell);
    fake.features.insert(SCRAP, calls(&[SLOT_CHECK]));
    fake.features.insert(DEPOSIT, calls(&[SLOT_CHECK, COMBAT]));
    fake.features.insert(WITHDRAW, calls(&[SLOT_CHECK]));
    fake.features.insert(CALLER, calls(&[DEPOSIT]));
    fake.features
        .insert(MOVE_IN, calls(&[SLOT_FTS, PAGE_CHECK, NOTIFY_INV]));
    fake.features
        .insert(MOVE_OUT, calls(&[SLOT_FTS, NOTIFY_INV]));
    fake.features
        .insert(MOVE_RE, calls(&[SLOT_FTS, PAGE_CHECK, NOTIFY]));
    // 同签名但既不调用格子搬运也不调用变化通知的方法不是候选。
    fake.features.insert(MOVE_NOT, calls(&[PAGE_CHECK]));

    fake.classes.insert(SCRAP_T, class("Fixture", "Scrap", &[]));
    fake.classes.insert(
        MERCHANT_T,
        class("", SELL_PANEL, &["<Instance>k__BackingField"]),
    );
    fake.classes
        .insert(STORAGE_T, class("", STORAGE, &["Instance"]));
    for (va, seed) in [
        (SCRAP, 1u8),
        (SELL, 2),
        (DEPOSIT, 3),
        (MOVE_IN, 4),
        (MOVE_OUT, 5),
        (MOVE_RE, 6),
    ] {
        fake.windows.insert(
            va,
            EntryCode {
                rva: u32::try_from(va - BASE).unwrap(),
                window: window(seed),
                relocated: false,
            },
        );
    }
    (catalog, fake)
}

fn run(catalog: &Catalog, fake: &Fake) -> Result<ExecutorEntries, EntriesError> {
    discover(catalog, fake)
}

#[test]
fn forwarder_shapes_are_decoded() {
    let va = LAMBDA;
    assert_eq!(
        forwarding_call(&forwarder(va, Some(2), SCRAP), va),
        Some((2, SCRAP))
    );
    assert_eq!(
        forwarding_call(&forwarder(va, Some(0), SCRAP), va),
        Some((0, SCRAP))
    );
    // `mov ecx, 3; call rel32` 也是转调形状。
    let mut code = vec![0xB9, 3, 0, 0, 0, 0xE8];
    let rel = (SCRAP as i64 - (va + 10) as i64) as i32;
    code.extend(rel.to_le_bytes());
    assert_eq!(forwarding_call(&code, va), Some((3, SCRAP)));
}

#[test]
fn forwarder_rejects_other_shapes() {
    let va = LAMBDA;
    // 没有给 ecx 赋值。
    assert_eq!(forwarding_call(&forwarder(va, None, SCRAP), va), None);
    // 先做了其他事（push rbx）。
    let mut pushed = vec![0x53];
    pushed.extend(forwarder(va + 1, Some(1), SCRAP));
    assert_eq!(forwarding_call(&pushed, va), None);
    // 清零的是 eax 而不是 ecx/edx。
    let mut other = vec![0x33, 0xC0];
    other.extend(forwarder(va + 2, Some(1), SCRAP));
    assert_eq!(forwarding_call(&other, va), None);
    // 间接跳转（jmp qword ptr [rax]）不是近跳转。
    assert_eq!(forwarding_call(&[0xB9, 1, 0, 0, 0, 0xFF, 0x20], va), None);
    // 超过指令数上限仍未转调。
    let mut long = [0x33, 0xD2].repeat(FORWARDER_INSTRUCTIONS);
    long.extend(forwarder(va + long.len() as u64, Some(1), SCRAP));
    assert_eq!(forwarding_call(&long, va), None);
    assert_eq!(forwarding_call(&[], va), None);
}

#[test]
fn features_collect_calls_and_metadata_slots() {
    let start = BASE + 0x9000;
    let slot_type = start + 0x300;
    let slot_method = start + 0x308;
    let mut code = Vec::new();
    let mut emit = |bytes: &[u8], rel_target: Option<u64>| {
        let at = start + code.len() as u64;
        code.extend_from_slice(bytes);
        if let Some(target) = rel_target {
            let next = at + bytes.len() as u64 + 4;
            code.extend(((target as i64 - next as i64) as i32).to_le_bytes());
        }
    };
    emit(&[0xE8], Some(start + 0x100)); // call
    emit(&[0x48, 0x8B, 0x05], Some(slot_type)); // mov rax,[rip+…]
    emit(&[0x48, 0x8B, 0x0D], Some(slot_method)); // mov rcx,[rip+…]
    emit(&[0x48, 0x8B, 0x15], Some(start + 0x310)); // 不是引用槽
    emit(&[0xE9], Some(start + 0x200)); // jmp
    emit(&[0xCC, 0xCC], None);
    emit(&[0xE8], Some(start + 0x400)); // 两个 int3 之后不再分析
    let resolve = |address: u64| match address {
        a if a == slot_type => Some(SlotRef::Type(SAVE_SYSTEM.to_owned())),
        a if a == slot_method => Some(SlotRef::Method(sell_method().label())),
        _ => None,
    };
    let f = extract_features(&code, start, &resolve);
    assert_eq!(f.calls, BTreeSet::from([start + 0x100, start + 0x200]));
    assert_eq!(f.types, BTreeSet::from([SAVE_SYSTEM.to_owned()]));
    assert_eq!(f.method_refs, BTreeSet::from([sell_method().label()]));
}

#[test]
fn usage_slots_are_decoded() {
    let encoded = (USAGE_METHOD_DEF << 29) | (42 << 1) | 1;
    assert_eq!(decode_usage(encoded), Some((USAGE_METHOD_DEF, 42)));
    assert_eq!(
        decode_usage(encoded & !1),
        None,
        "已初始化的槽是指针，最低位为 0"
    );
    assert_eq!(decode_usage(encoded | (1 << 40)), None);
    assert_eq!(
        decode_usage((USAGE_TYPE_INFO << 29) | (7 << 1) | 1),
        Some((USAGE_TYPE_INFO, 7))
    );
}

#[test]
fn labels_follow_probe_format() {
    assert_eq!(
        scrap_method().label(),
        "static System.Int32 Fixture.Scrap::Qm(ItemRarity)"
    );
    assert_eq!(sell_method().label(), "System.Void MerchantUI::Vk()");
    let two = record(1, "A", "B", 1, false, &["X", "Y"], "Z");
    assert_eq!(two.label(), "Z A::B(X, Y)");
}

#[test]
fn discovers_all_three_entries() {
    let (catalog, fake) = world();
    let found = run(&catalog, &fake).unwrap();

    let salvage = &found.salvage.entry;
    assert_eq!(salvage.key, "salvage_all_by_rarity");
    assert_eq!(
        (
            salvage.class.image.as_str(),
            salvage.class.namespace.as_str(),
            salvage.class.name.as_str()
        ),
        (GAME_IMAGE, "Fixture", "Scrap")
    );
    assert!(salvage.method.is_static);
    assert_eq!(salvage.method.token, 0x0600_0101);
    assert_eq!(salvage.method.params, [RARITY_TYPE]);
    assert_eq!(salvage.method.returns, TYPE_INT32);
    assert_eq!(salvage.rva, 0x2000);
    assert_eq!(salvage.receiver, None);
    assert_eq!(salvage.args, [0, 1, 2, 3]);
    assert_eq!(salvage.code_sha256_16, code_digest_hex(&window(1)).unwrap());

    let sell = &found.sell.entry;
    assert_eq!(sell.key, "merchant_sell_all");
    assert_eq!(sell.method.token, 0x0600_0202);
    assert_eq!(sell.rva, 0x3100);
    let receiver = sell.receiver.as_ref().unwrap();
    assert_eq!(receiver.class.name, SELL_PANEL);
    assert_eq!(receiver.static_field, "<Instance>k__BackingField");
    assert!(sell.args.is_empty());

    let deposit = &found.deposit.entry;
    assert_eq!(deposit.key, "storage_deposit_all");
    assert_eq!(deposit.method.token, 0x0600_0301, "不能选中“全部取出”");
    // 规则按显示写法匹配，写入 actions.json 的是 il2cpp_type_get_name 写法。
    assert_eq!(
        deposit.method.returns,
        "System.ValueTuple<System.Int32,System.Int32>"
    );
    assert_ne!(deposit.method.returns, DEPOSIT_RETURN);
    assert_eq!(deposit.receiver.as_ref().unwrap().static_field, "Instance");
    assert_eq!(deposit.code_sha256_16, code_digest_hex(&window(3)).unwrap());
}

#[test]
fn diagnostics_match_probe_output() {
    let (catalog, fake) = world();
    let found = run(&catalog, &fake).unwrap();
    assert_eq!(found.salvage.label, scrap_method().label());
    assert_eq!(
        found.deposit_callers,
        ["System.Void StorageUI::OnDeposit()"]
    );
    assert_eq!(
        found.common_slot_checks,
        ["static System.Boolean Fixture.SlotRules::Ck(InventorySlot)"]
    );
    assert!(found.sell.reads_save_system);
    assert!(!found.salvage.reads_save_system && !found.deposit.reads_save_system);
}

fn fixture_read() -> SaveBusyRead {
    save_busy_read(
        Some(GAME_IMAGE.to_owned()),
        "Fixture",
        "Archivist",
        false,
        "Instance",
        0x31,
    )
    .unwrap()
}

#[test]
fn save_busy_read_is_built_from_structural_facts() {
    let read = fixture_read();
    assert_eq!(read.class.image, GAME_IMAGE);
    assert_eq!(read.class.namespace, "Fixture");
    assert_eq!(read.class.name, "Archivist");
    assert_eq!(read.static_field, "Instance");
    assert_eq!(read.field_offset, 0x31);
    // 全局命名空间合法。
    let global = save_busy_read(
        Some(GAME_IMAGE.to_owned()),
        "",
        "Archivist",
        false,
        "Instance",
        0x31,
    )
    .unwrap();
    assert_eq!(global.class.namespace, "");
}

#[test]
fn save_busy_read_rejects_unresolvable_facts() {
    let image = || Some(GAME_IMAGE.to_owned());
    let cases = [
        save_busy_read(image(), "Fixture", "Archivist", true, "Instance", 0x31),
        save_busy_read(None, "Fixture", "Archivist", false, "Instance", 0x31),
        save_busy_read(image(), "Fixture", "Archivist", false, "Instance", 0),
        save_busy_read(
            image(),
            "Fixture",
            "Archivist",
            false,
            "Instance",
            u64::from(MAX_FIELD_OFFSET),
        ),
        save_busy_read(image(), "Fixture", "Archivist", false, "Instance", 1 << 40),
        save_busy_read(image(), "Fixture", "", false, "Instance", 0x31),
        save_busy_read(image(), "Fixture", "Archivist", false, "", 0x31),
    ];
    for (i, case) in cases.into_iter().enumerate() {
        let reason = case.expect_err(&format!("第 {i} 个应被拒绝"));
        assert!(!reason.is_empty());
    }
}

#[test]
fn actions_file_carries_reads_when_found() {
    let (catalog, fake) = world();
    let mut found = run(&catalog, &fake).unwrap();
    assert!(found.reads.is_none() && found.reads_skipped.is_none());
    assert!(found.to_actions_file().unwrap().reads.is_none());
    found.reads = Some(Reads {
        save_busy: fixture_read(),
    });
    let file = found.to_actions_file().unwrap();
    assert_eq!(file.reads, found.reads);
    let parsed = ActionsFile::parse(file.to_json_pretty().unwrap().as_bytes()).unwrap();
    assert_eq!(parsed.reads.unwrap().save_busy, fixture_read());
}

#[test]
fn actions_file_round_trips() {
    let (catalog, fake) = world();
    let found = run(&catalog, &fake).unwrap();
    let file = found.to_actions_file().unwrap();
    assert_eq!(ActionsFile::try_from(&found).unwrap(), file);
    let json = file.to_json_pretty().unwrap();
    let parsed = ActionsFile::parse(json.as_bytes()).unwrap();
    assert_eq!(parsed, file);
    assert_eq!(
        parsed.entry(ActionKey::StorageDepositAll),
        Some(&found.deposit.entry)
    );
}

#[test]
fn salvage_without_lambdas_is_not_found() {
    let (mut catalog, fake) = world();
    catalog
        .methods
        .retain(|_, list| list.iter().all(|m| m.type_name != SALVAGE_LAMBDAS));
    let err = run(&catalog, &fake).unwrap_err();
    assert!(matches!(
        err,
        EntriesError::NotFound {
            rule: ActionKey::SalvageAllByRarity
        }
    ));
}

#[test]
fn salvage_lambdas_of_other_shapes_are_ignored() {
    let (catalog, mut fake) = world();
    for i in 0..4u64 {
        let va = LAMBDA + 0x40 * i;
        fake.code.insert(va, forwarder(va, None, SCRAP));
    }
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotFound { .. }
    ));
}

#[test]
fn salvage_with_two_targets_is_not_unique() {
    let (mut catalog, mut fake) = world();
    let other = BASE + 0x2800;
    catalog.insert(
        other,
        record(
            SCRAP_T,
            "Fixture.Scrap",
            "Qn",
            0x0600_0102,
            true,
            &[RARITY_TYPE],
            TYPE_INT32,
        ),
    );
    fake.code.insert(LAMBDA, forwarder(LAMBDA, Some(0), other));
    let err = run(&catalog, &fake).unwrap_err();
    assert!(matches!(
        err,
        EntriesError::NotUnique {
            rule: ActionKey::SalvageAllByRarity,
            count: 2
        }
    ));
}

#[test]
fn salvage_target_signature_must_match() {
    for (is_static, params, returns) in [
        (false, vec![RARITY_TYPE], TYPE_INT32),
        (true, vec!["System.Int32"], TYPE_INT32),
        (true, vec![RARITY_TYPE, RARITY_TYPE], TYPE_INT32),
        (true, vec![RARITY_TYPE], TYPE_VOID),
    ] {
        let (mut catalog, fake) = world();
        catalog.methods.insert(
            SCRAP,
            vec![record(
                SCRAP_T,
                "Fixture.Scrap",
                "Qm",
                0x0600_0101,
                is_static,
                &params,
                returns,
            )],
        );
        assert!(
            matches!(
                run(&catalog, &fake).unwrap_err(),
                EntriesError::NotFound {
                    rule: ActionKey::SalvageAllByRarity
                }
            ),
            "{is_static} {params:?} {returns}"
        );
    }
}

#[test]
fn shared_code_with_two_salvage_methods_is_not_unique() {
    let (mut catalog, fake) = world();
    catalog.insert(
        SCRAP,
        record(
            SCRAP_T,
            "Fixture.Scrap",
            "Qo",
            0x0600_0103,
            true,
            &[RARITY_TYPE],
            TYPE_INT32,
        ),
    );
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotUnique { count: 2, .. }
    ));
}

#[test]
fn salvage_rarities_must_be_four_distinct_values() {
    let (mut catalog, fake) = world();
    catalog.methods.remove(&(LAMBDA + 0xC0));
    let err = run(&catalog, &fake).unwrap_err();
    match err {
        EntriesError::Actions(e) => assert_eq!(e.field(), "args"),
        other => panic!("应为 actions 校验错误：{other}"),
    }
}

#[test]
fn salvage_rarity_above_three_is_rejected() {
    let (catalog, mut fake) = world();
    fake.code.insert(LAMBDA, forwarder(LAMBDA, Some(4), SCRAP));
    match run(&catalog, &fake).unwrap_err() {
        EntriesError::Actions(e) => {
            assert_eq!(e.field(), "args");
            assert!(e.to_string().contains("不得大于 3"), "{e}");
        }
        other => panic!("应为 actions 校验错误：{other}"),
    }
}

#[test]
fn sell_without_reference_is_not_found() {
    let (catalog, mut fake) = world();
    fake.features.remove(&AWAKE_VA);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotFound {
            rule: ActionKey::MerchantSellAll
        }
    ));
}

#[test]
fn sell_with_two_references_is_not_unique() {
    let (mut catalog, mut fake) = world();
    let second = record(
        MERCHANT_T,
        SELL_PANEL,
        "Vl",
        0x0600_0204,
        false,
        &[],
        TYPE_VOID,
    );
    fake.features
        .get_mut(&AWAKE_VA)
        .unwrap()
        .method_refs
        .insert(second.label());
    catalog.insert(BASE + 0x3300, second);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotUnique {
            rule: ActionKey::MerchantSellAll,
            count: 2
        }
    ));
}

#[test]
fn sell_reference_signature_must_match() {
    // Awake 只引用带参数的方法或静态方法时，没有出售候选。
    for replacement in [
        record(
            MERCHANT_T,
            SELL_PANEL,
            "Vk",
            0x0600_0202,
            true,
            &[],
            TYPE_VOID,
        ),
        record(
            MERCHANT_T,
            SELL_PANEL,
            "Vk",
            0x0600_0202,
            false,
            &["System.Int32"],
            TYPE_VOID,
        ),
        record(
            MERCHANT_T,
            SELL_PANEL,
            "Vk",
            0x0600_0202,
            false,
            &[],
            TYPE_INT32,
        ),
    ] {
        let (mut catalog, mut fake) = world();
        let label = replacement.label();
        catalog.methods.insert(SELL, vec![replacement]);
        fake.features
            .get_mut(&AWAKE_VA)
            .unwrap()
            .method_refs
            .insert(label.clone());
        assert!(
            matches!(
                run(&catalog, &fake).unwrap_err(),
                EntriesError::NotFound {
                    rule: ActionKey::MerchantSellAll
                }
            ),
            "{label}"
        );
    }
}

#[test]
fn deposit_requires_combat_automation_call() {
    let (catalog, mut fake) = world();
    fake.features.insert(DEPOSIT, calls(&[SLOT_CHECK]));
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotFound {
            rule: ActionKey::StorageDepositAll
        }
    ));
}

#[test]
fn deposit_with_two_candidates_is_not_unique() {
    let (catalog, mut fake) = world();
    fake.features.insert(WITHDRAW, calls(&[COMBAT]));
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NotUnique {
            rule: ActionKey::StorageDepositAll,
            count: 2
        }
    ));
}

#[test]
fn deposit_signature_must_match() {
    for replacement in [
        record(
            STORAGE_T,
            STORAGE,
            "Dp",
            0x0600_0301,
            false,
            &[],
            TYPE_INT32,
        ),
        record(
            STORAGE_T,
            STORAGE,
            "Dp",
            0x0600_0301,
            true,
            &[],
            DEPOSIT_RETURN,
        ),
        record(
            STORAGE_T,
            STORAGE,
            "Dp",
            0x0600_0301,
            false,
            &["System.Int32"],
            DEPOSIT_RETURN,
        ),
    ] {
        let (mut catalog, fake) = world();
        catalog.methods.insert(DEPOSIT, vec![replacement]);
        assert!(matches!(
            run(&catalog, &fake).unwrap_err(),
            EntriesError::NotFound {
                rule: ActionKey::StorageDepositAll
            }
        ));
    }
}

#[test]
fn receiver_must_be_a_unique_singleton() {
    for singletons in [vec![], vec!["A", "B"]] {
        let (catalog, mut fake) = world();
        fake.classes
            .insert(STORAGE_T, class("", STORAGE, &singletons));
        // 仓库类型的单例字段同时影响搬运条目（先识别）与存入条目；两边都必须报接收对象错误。
        match run(&catalog, &fake).unwrap_err() {
            EntriesError::Move(MoveEntriesError::Receiver { rule, count }) => {
                assert_eq!(rule, MoveKey::InventoryToStorage);
                assert_eq!(count, singletons.len());
            }
            other => panic!("应为接收对象错误：{other}"),
        }
        let deposit = build_entry(
            &fake,
            ActionKey::StorageDepositAll,
            DEPOSIT,
            &deposit_method("Dp", 0x0600_0301),
            Vec::new(),
        );
        assert!(matches!(
            deposit.unwrap_err(),
            EntriesError::Receiver {
                rule: ActionKey::StorageDepositAll,
                count
            } if count == singletons.len()
        ));
    }
}

#[test]
fn nested_or_imageless_declaring_types_are_rejected() {
    let (catalog, mut fake) = world();
    let mut nested = class("Fixture", "Scrap", &[]);
    nested.nested = true;
    fake.classes.insert(SCRAP_T, nested);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NestedClass {
            rule: ActionKey::SalvageAllByRarity
        }
    ));

    let (catalog, mut fake) = world();
    let mut orphan = class("", SELL_PANEL, &["I"]);
    orphan.image = None;
    fake.classes.insert(MERCHANT_T, orphan);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::NoImage {
            rule: ActionKey::MerchantSellAll
        }
    ));
}

#[test]
fn relocated_or_short_entry_code_is_rejected() {
    let (catalog, mut fake) = world();
    fake.windows.get_mut(&SELL).unwrap().relocated = true;
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::Relocated {
            rule: ActionKey::MerchantSellAll
        }
    ));

    let (catalog, mut fake) = world();
    fake.windows
        .get_mut(&DEPOSIT)
        .unwrap()
        .window
        .truncate(CODE_DIGEST_LEN - 1);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::Code {
            rule: ActionKey::StorageDepositAll,
            ..
        }
    ));

    let (catalog, mut fake) = world();
    fake.windows.remove(&SCRAP);
    assert!(matches!(
        run(&catalog, &fake).unwrap_err(),
        EntriesError::Code {
            rule: ActionKey::SalvageAllByRarity,
            ..
        }
    ));
}

#[test]
fn digest_covers_exactly_the_fixed_window() {
    let (catalog, mut fake) = world();
    let before = run(&catalog, &fake).unwrap().salvage.entry.code_sha256_16;
    // 窗口之后的字节不参与摘要。
    fake.windows.get_mut(&SCRAP).unwrap().window.push(0xAA);
    let longer = run(&catalog, &fake).unwrap().salvage.entry.code_sha256_16;
    assert_eq!(before, longer);
    // 窗口内任一字节变化都会改变摘要。
    fake.windows.get_mut(&SCRAP).unwrap().window[CODE_DIGEST_LEN - 1] ^= 1;
    let changed = run(&catalog, &fake).unwrap().salvage.entry.code_sha256_16;
    assert_ne!(before, changed);
    assert_eq!(before.len(), 32);
}

#[test]
fn unreadable_forwarder_code_is_a_game_error() {
    let (catalog, mut fake) = world();
    fake.code.remove(&LAMBDA);
    let err = run(&catalog, &fake).unwrap_err();
    assert!(matches!(err, EntriesError::Game(_)));
    assert_eq!(err.rule(), None);
}

#[test]
fn error_messages_name_the_rule_without_addresses() {
    let (catalog, mut fake) = world();
    fake.features.insert(WITHDRAW, calls(&[COMBAT]));
    let err = run(&catalog, &fake).unwrap_err();
    let text = err.to_string();
    assert_eq!(err.rule(), Some(ActionKey::StorageDepositAll));
    assert!(text.contains("全部存入（storage_deposit_all）"), "{text}");
    assert!(text.contains("2 个"), "{text}");
    assert!(!text.contains("0x"), "{text}");
    for rule in ActionKey::ALL {
        assert!(rule_label(rule).contains(rule.as_str()));
    }
}

#[test]
fn discovers_three_move_entries_by_call_shape() {
    let (catalog, fake) = world();
    let found = run(&catalog, &fake).unwrap();
    let moves = &found.moves;
    let expected = [
        (
            MoveKey::InventoryToStorage,
            MOVE_IN,
            "MvIn",
            4u8,
            TYPE_BOOLEAN,
        ),
        (
            MoveKey::StorageToInventory,
            MOVE_OUT,
            "MvOut",
            5,
            TYPE_BOOLEAN,
        ),
        (MoveKey::StorageToStorage, MOVE_RE, "MvRe", 6, TYPE_VOID),
    ];
    for (key, va, name, seed, returns) in expected {
        let discovered = match key {
            MoveKey::InventoryToStorage => &moves.inventory_to_storage,
            MoveKey::StorageToInventory => &moves.storage_to_inventory,
            MoveKey::StorageToStorage => &moves.storage_to_storage,
        };
        let entry = &discovered.entry;
        assert_eq!(entry.key, key.as_str());
        assert_eq!(entry.class.name, STORAGE);
        assert!(entry.class.image == GAME_IMAGE);
        assert!(!entry.method.is_static);
        assert_eq!(entry.method.params, [TYPE_INT32, TYPE_INT32, TYPE_INT32]);
        assert_eq!(entry.method.returns, returns);
        assert_eq!(entry.rva, u32::try_from(va - BASE).unwrap());
        assert_eq!(
            entry.code_sha256_16,
            code_digest_hex(&window(seed)).unwrap()
        );
        assert!(entry.args.is_empty());
        let receiver = entry.receiver.as_ref().unwrap();
        assert_eq!(receiver.static_field, "Instance");
        assert_eq!(receiver.class.name, STORAGE);
        assert!(discovered.label.contains(name));
        assert!(!discovered.reads_save_system);
    }
    // 识别结果写出的 actions.json 带 moves，三个搬运条目都通过协议校验。
    let file = found.to_actions_file().unwrap();
    for key in MoveKey::ALL {
        assert!(file.move_entry(key).is_some());
    }
}

#[test]
fn move_entries_require_calls_to_fts_and_unique_candidates() {
    // 去掉 MOVE_IN 对格子搬运方法的调用后，背包 → 仓库这一条规则没有候选。
    let (catalog, mut fake) = world();
    fake.features
        .insert(MOVE_IN, calls(&[PAGE_CHECK, NOTIFY_INV]));
    let err = run(&catalog, &fake).unwrap_err();
    assert!(matches!(
        err,
        EntriesError::Move(MoveEntriesError::NotFound {
            rule: MoveKey::InventoryToStorage
        })
    ));
    // 再给仓库格 → 背包格加一个同形状候选：不唯一。
    let (catalog, mut fake) = world();
    let extra = BASE + 0x8400;
    let mut catalog = catalog;
    catalog.insert(extra, move_method("MvTwo", 0x0600_0715, TYPE_BOOLEAN));
    fake.features.insert(extra, calls(&[SLOT_FTS, NOTIFY_INV]));
    let err = run(&catalog, &fake).unwrap_err();
    assert!(matches!(
        err,
        EntriesError::Move(MoveEntriesError::NotUnique {
            rule: MoveKey::StorageToInventory,
            count: 2
        })
    ));
}
