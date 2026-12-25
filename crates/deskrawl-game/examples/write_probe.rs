//! M7 写操作预研探针（`docs/write-spike.md`）：只读地分析游戏代码与运行状态，不写游戏内存、
//! 不注入、不调用游戏函数、不修改存档。
//!
//! ```text
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] scan
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] callers --type <类型全名> --method <方法名>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] writers --type <类型全名> --field <字段名>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] literal --text <子串>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] refs --text <类型名子串>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] components --text <脚本命名空间子串>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] disasm --type <类型全名> --method <方法名>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] calls --type <类型全名>
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] entries
//! cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] [--pid <PID>] live
//!     [--container inventory|storage --index <格子>] [--watch <秒>]
//! ```
//!
//! - `scan`：反汇编 `Assembly-CSharp.dll` 的全部方法，按结构找出写格子或装备实例锁定字段的方法、
//!   同时调用两个容器方法的方法、调用 `File` 写入 API 的方法，并检查进程内调用所需的 IL2CPP 导出。
//! - `callers`：列出直接调用某个方法的全部方法。
//! - `writers`：列出对某类型某个单字节字段所在位移做单字节写入、并引用该类型的方法。
//! - `literal`：列出引用了包含该子串的字符串字面量的方法。
//! - `refs`：列出引用了名称包含该子串的类型或其方法的方法。
//! - `components`：统计场景与资源文件中脚本命名空间包含该子串的组件数与启用数。
//! - `calls`：列出一个或多个（逗号分隔）类型（含嵌套类型）每个方法的直接调用、方法引用与字面量（M8 预研）。
//! - `disasm`：反汇编方法（含全部重载；`--method` 可逗号分隔，`--type` 为一个或与之一一对应），把调用目标、导出与引用槽标注为名称（M8 预研）。
//! - `entries`：按结构识别分解、出售、存入三个批量按钮最终调用的游戏方法，打印签名、token、
//!   RVA、代码摘要、共同的锁定检查与是否读取存档系统，并检查进程内执行器所需的 IL2CPP 导出与
//!   Unity 主线程挂接相关方法是否保留在构建中（M8c 预研，`docs/executor-spike.md`）。
//! - `live`：只读连接游戏，打印指定格子的两个锁定字段、`Missing` 格子统计、物品注册表条目数、
//!   存档系统的标量字段，以及按结构推出的存档目录的文件名、大小与修改时间。`--watch` 按秒重复采样。
//!
//! 输出中的游戏文本只打印到控制台，不写入任何文件。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskrawl_game::assets::{CLASS_MONO_BEHAVIOUR, CLASS_MONO_SCRIPT, MonoScript, SerializedFile};
use deskrawl_game::item_catalog::{DATA_DIR, serialized_file_paths};
use deskrawl_game::metadata::element;
use deskrawl_game::pe::function_containing;
use deskrawl_game::process::{find_game_process, read_bytes, read_u32, read_u64};
use deskrawl_game::snapshot::SlotSnapshot;
use deskrawl_game::{
    GameConnection, GameInstall, GameModel, GameProcess, LogicalKey, PeImage, identify,
};
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

type BoxError = Box<dyn std::error::Error>;

const USAGE: &str = "用法：write_probe [--game <游戏目录>] [--pid <PID>] \
    (scan | callers --type <类型全名> --method <方法名> | writers --type <类型全名> --field <字段名> | \
    literal --text <子串> | refs --text <子串> | components --text <子串> | \
    disasm --type <类型全名> --method <方法名> | calls --type <类型全名> | entries | \
    live [--container inventory|storage --index <格子>] [--watch <秒>])";
const IMAGES: [&str; 5] = [
    "Assembly-CSharp.dll",
    "Assembly-CSharp-firstpass.dll",
    "mscorlib.dll",
    "UnityEngine.CoreModule.dll",
    "ACTk.Runtime.dll",
];
const SCANNED_IMAGE: &str = "Assembly-CSharp.dll";
const CODE_WINDOW: u64 = 0x800;
const MAX_INSTRUCTIONS: usize = 4000;
const STRING_LITERALS: u64 = 0;
const STRING_LITERAL_DATA: u64 = 1;
const USAGE_TYPE_INFO: u64 = 1;
const USAGE_IL2CPP_TYPE: u64 = 2;
const USAGE_METHOD_DEF: u64 = 3;
const USAGE_STRING_LITERAL: u64 = 5;
/// 进程内调用方案（D-020）会用到的 IL2CPP 导出。
const IN_PROCESS_EXPORTS: [&str; 6] = [
    "il2cpp_thread_attach",
    "il2cpp_thread_detach",
    "il2cpp_domain_get",
    "il2cpp_runtime_invoke",
    "il2cpp_gc_wbarrier_set_field",
    "il2cpp_gc_is_incremental",
];
const MAX_ENTRIES: u64 = 1_000_000;
/// 进程内执行器（D-022）按 token 定位方法、经 `il2cpp_runtime_invoke` 调用并捕获托管异常、
/// 用 GC 句柄跨帧持有对象所需的 IL2CPP 导出。
const EXECUTOR_EXPORTS: [&str; 18] = [
    "il2cpp_domain_get",
    "il2cpp_domain_get_assemblies",
    "il2cpp_assembly_get_image",
    "il2cpp_image_get_name",
    "il2cpp_class_from_name",
    "il2cpp_class_get_field_from_name",
    "il2cpp_field_static_get_value",
    "il2cpp_class_get_methods",
    "il2cpp_method_get_token",
    "il2cpp_method_get_param_count",
    "il2cpp_runtime_invoke",
    "il2cpp_thread_attach",
    "il2cpp_thread_detach",
    "il2cpp_thread_current",
    "il2cpp_is_vm_thread",
    "il2cpp_gchandle_new",
    "il2cpp_gchandle_free",
    "il2cpp_object_unbox",
];
/// 主线程挂接与进程内前置检查可能用到的 Unity 托管方法（类型全名、方法名）。
/// IL2CPP 构建会裁剪未使用的方法，所以要确认它们的代码仍在构建中。
const UNITY_HOOK_METHODS: [(&str, &str); 4] = [
    ("UnityEngine.LowLevel.PlayerLoop", "GetCurrentPlayerLoop"),
    ("UnityEngine.LowLevel.PlayerLoop", "SetPlayerLoop"),
    ("UnityEngine.GameObject", "get_activeInHierarchy"),
    ("UnityEngine.Application", "get_isFocused"),
];
const SALVAGE_LAMBDAS: &str = "SalvagePanelUI+<>c";
const SELL_PANEL: &str = "MerchantUI";
const STORAGE: &str = "Storage";
const STORAGE_PANEL: &str = "StorageUI";
/// 叶 lambda 最多解码的指令数：它们只设置参数后尾调用。
const FORWARDER_INSTRUCTIONS: usize = 6;

#[derive(Default)]
struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    command: String,
    type_name: Option<String>,
    method: Option<String>,
    text: Option<String>,
    container: Option<String>,
    index: Option<u64>,
    watch: Option<u64>,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .and_then(|v| v.into_string().ok())
                .ok_or(format!("{name} 缺少参数"))
        };
        match arg.to_str() {
            Some("--game") => parsed.game = Some(PathBuf::from(value("--game")?)),
            Some("--pid") => {
                parsed.pid = Some(value("--pid")?.parse().map_err(|_| "--pid 需要整数")?);
            }
            Some("--type") => parsed.type_name = Some(value("--type")?),
            Some("--method") => parsed.method = Some(value("--method")?),
            Some("--field") => parsed.method = Some(value("--field")?),
            Some("--text") => parsed.text = Some(value("--text")?),
            Some("--container") => parsed.container = Some(value("--container")?),
            Some("--index") => {
                parsed.index = Some(value("--index")?.parse().map_err(|_| "--index 需要整数")?);
            }
            Some("--watch") => {
                parsed.watch = Some(value("--watch")?.parse().map_err(|_| "--watch 需要整数")?);
            }
            Some(
                cmd @ ("scan" | "callers" | "writers" | "literal" | "refs" | "components" | "live"
                | "disasm" | "calls" | "entries"),
            ) if parsed.command.is_empty() => {
                parsed.command = cmd.to_owned();
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    if parsed.command.is_empty() {
        return Err("缺少子命令".to_owned());
    }
    Ok(parsed)
}

/// metadata 中的字符串字面量表（第 0 节为字面量记录，第 1 节为字面量数据）。
struct Literals {
    data: Vec<u8>,
    table: (u64, u64, u64),
    blob: (u64, u64),
}

impl Literals {
    fn open(path: &Path) -> Result<Self, BoxError> {
        let data = std::fs::read(path)?;
        let section = |i: u64| -> Result<(u64, u64, u64), BoxError> {
            let at = (8 + 12 * i) as usize;
            let word = |o: usize| -> Result<u64, BoxError> {
                let b = data.get(at + o..at + o + 4).ok_or("metadata 头不完整")?;
                Ok(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            };
            Ok((word(0)?, word(4)?, word(8)?))
        };
        let table = section(STRING_LITERALS)?;
        let (offset, size, _) = section(STRING_LITERAL_DATA)?;
        Ok(Self {
            data,
            table,
            blob: (offset, size),
        })
    }

    fn u32_at(&self, at: u64) -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let b = self.data.get(at..at + 4)?;
        Some(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
    }

    fn get(&self, index: u64) -> Option<String> {
        let (offset, size, count) = self.table;
        if index >= count || count == 0 {
            return None;
        }
        let (start, len) = if size / count == 8 {
            let at = offset + index * 8;
            (self.u32_at(at + 4)?, self.u32_at(at)?)
        } else {
            let start = self.u32_at(offset + index * 4)?;
            let end = if index + 1 < count {
                self.u32_at(offset + (index + 1) * 4)?
            } else {
                self.blob.1
            };
            (start, end.checked_sub(start)?)
        };
        let begin = usize::try_from(self.blob.0 + start).ok()?;
        let bytes = self.data.get(begin..begin + usize::try_from(len).ok()?)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn find_codegen_module(pe: &PeImage, image_name: &str, method_count: u64) -> Result<u64, BoxError> {
    let mut needle = image_name.as_bytes().to_vec();
    needle.push(0);
    let mut string_vas = BTreeSet::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        let mut at = 0;
        while let Some(pos) = data[at..].windows(needle.len()).position(|w| w == needle) {
            if at + pos == 0 || data[at + pos - 1] == 0 {
                string_vas
                    .insert(pe.image_base() + (section.virtual_address as usize + at + pos) as u64);
            }
            at += pos + 1;
        }
    }
    let mut modules = Vec::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if !string_vas.contains(&u64::from_le_bytes(*chunk)) {
                continue;
            }
            let va = pe.image_base() + u64::from(section.virtual_address) + 8 * i as u64;
            if u64::from(pe.u32_at_va(va + 8, "Il2CppCodeGenModule")?) == method_count {
                modules.push(va);
            }
        }
    }
    match modules.as_slice() {
        [one] => Ok(*one),
        other => Err(format!("{image_name} 的代码生成模块候选数为 {}", other.len()).into()),
    }
}

/// 一个托管方法的代码与签名。
struct Method {
    image: &'static str,
    type_name: String,
    name: String,
    label: String,
    token: u32,
}

/// 方法代码中观察到的结构特征。
#[derive(Default)]
struct Features {
    calls: BTreeSet<u64>,
    types: BTreeSet<String>,
    literals: BTreeSet<String>,
    method_refs: BTreeSet<String>,
    /// 对 `[非栈寄存器 + 位移]` 的单字节写入：位移 → 是否写入立即数。
    byte_stores: BTreeMap<i64, BTreeSet<&'static str>>,
    /// 读取 `[非栈寄存器 + 位移]` 的 8 字节值的位移集合。
    qword_loads: BTreeSet<i64>,
}

struct Index {
    methods: HashMap<u64, Vec<Method>>,
    features: HashMap<u64, Features>,
}

fn method_label(model: &GameModel, global: u32) -> Result<(String, String, String), BoxError> {
    let md = model.metadata();
    let method = md.method(global)?;
    let ty = method.declaring_type.ok_or("方法没有声明类型")?;
    let type_name = md.type_full_name(ty)?;
    let name = md.string(method.name_index)?.to_owned();
    let params: Vec<String> = md
        .method_parameters(method)
        .iter()
        .map(|p| model.type_name_by_index(p.type_index))
        .collect::<Result<_, _>>()?;
    let ret = match method.return_type {
        Some(t) => model.type_name_by_index(t)?,
        None => "System.Void".to_owned(),
    };
    let stat = if method.is_static() { "static " } else { "" };
    Ok((
        type_name.clone(),
        name.clone(),
        format!("{stat}{ret} {type_name}::{name}({})", params.join(", ")),
    ))
}

fn build_index(model: &GameModel, literals: &Literals) -> Result<Index, BoxError> {
    let md = model.metadata();
    let mut methods: HashMap<u64, Vec<Method>> = HashMap::new();
    for image_name in IMAGES {
        let Some(image) = md
            .images()
            .iter()
            .find(|i| md.string(i.name_index).ok() == Some(image_name))
        else {
            continue;
        };
        let Some(start) = image.type_start else {
            continue;
        };
        let mut globals = Vec::new();
        for t in start..start + image.type_count {
            globals.extend(md.method_range(t)?);
        }
        let module = find_codegen_module(model.pe(), image_name, globals.len() as u64)?;
        let pointers = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
        for global in globals {
            let token = md.method(global)?.token;
            let rid = u64::from(token & 0x00FF_FFFF);
            let va = model.pe().u64_at_va(pointers + 8 * (rid - 1), "方法指针")?;
            if va == 0 {
                continue;
            }
            let (type_name, name, label) = method_label(model, global)?;
            methods.entry(va).or_default().push(Method {
                image: image_name,
                type_name,
                name,
                label,
                token,
            });
        }
    }
    let functions = model.pe().runtime_functions()?;
    let mut features = HashMap::new();
    for (&va, list) in &methods {
        if !list.iter().any(|m| m.image == SCANNED_IMAGE) {
            continue;
        }
        if let Ok(f) = analyze(model, literals, &functions, va) {
            features.insert(va, f);
        }
    }
    Ok(Index { methods, features })
}

fn describe_usage(model: &GameModel, literals: &Literals, value: u64) -> Option<(u64, String)> {
    if value & 1 == 0 || value >> 32 != 0 {
        return None;
    }
    let usage = value >> 29;
    let index = (value & 0x1FFF_FFFF) >> 1;
    let index32 = u32::try_from(index).ok()?;
    let text = match usage {
        USAGE_TYPE_INFO | USAGE_IL2CPP_TYPE => model.type_name_by_index(index32).ok()?,
        USAGE_METHOD_DEF => method_label(model, index32).ok()?.2,
        USAGE_STRING_LITERAL => literals.get(index)?,
        _ => return None,
    };
    Some((usage, text))
}

fn is_stack(register: Register) -> bool {
    matches!(register, Register::RSP | Register::RBP | Register::None)
}

fn analyze(
    model: &GameModel,
    literals: &Literals,
    functions: &[deskrawl_game::pe::RuntimeFunction],
    va: u64,
) -> Result<Features, BoxError> {
    let pe = model.pe();
    let rva = pe.va_to_rva(va)?;
    let range = function_containing(functions, rva).ok_or("找不到函数范围")?;
    let len = u64::from(range.end - range.begin).max(CODE_WINDOW);
    let code = pe.read_rva(range.begin, len, "代码")?;
    let start_va = pe.image_base() + u64::from(range.begin);
    let mut decoder = Decoder::with_ip(64, code, start_va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut out = Features::default();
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
        if instruction.is_ip_rel_memory_operand() {
            let target = instruction.ip_rel_memory_address();
            if let Ok(value) = pe.u64_at_va(target, "引用槽")
                && let Some((usage, text)) = describe_usage(model, literals, value)
            {
                match usage {
                    USAGE_STRING_LITERAL => out.literals.insert(text),
                    USAGE_METHOD_DEF => out.method_refs.insert(text),
                    _ => out.types.insert(text),
                };
            }
        }
        if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && instruction.op0_kind() == OpKind::NearBranch64
        {
            out.calls.insert(instruction.near_branch_target());
        }
        let base = instruction.memory_base();
        if !is_stack(base) && !instruction.is_ip_rel_memory_operand() {
            let disp = instruction.memory_displacement64() as i64;
            if instruction.mnemonic() == Mnemonic::Mov
                && instruction.op0_kind() == OpKind::Memory
                && instruction.memory_size() == iced_x86::MemorySize::UInt8
            {
                let kind = if instruction.op1_kind() == OpKind::Immediate8 {
                    if instruction.immediate8() == 0 {
                        "写 0"
                    } else {
                        "写 1"
                    }
                } else {
                    "写寄存器"
                };
                out.byte_stores.entry(disp).or_default().insert(kind);
            }
            if instruction.mnemonic() == Mnemonic::Mov
                && instruction.op1_kind() == OpKind::Memory
                && instruction.memory_size() == iced_x86::MemorySize::UInt64
            {
                out.qword_loads.insert(disp);
            }
        }
    }
    Ok(out)
}

fn field_offset(model: &GameModel, index: u32, name: &str) -> Result<i64, BoxError> {
    model
        .fields(index)?
        .into_iter()
        .find(|f| f.name == name && !f.is_static)
        .and_then(|f| f.offset)
        .map(i64::from)
        .ok_or_else(|| format!("类型 {index} 没有实例字段 {name}").into())
}

fn names_of(index: &Index, va: u64) -> String {
    index
        .methods
        .get(&va)
        .and_then(|l| l.first())
        .map_or_else(|| format!("0x{va:X}"), |m| m.label.clone())
}

fn calls_into(index: &Index, f: &Features, type_name: &str) -> Vec<String> {
    f.calls
        .iter()
        .filter_map(|c| index.methods.get(c))
        .flat_map(|l| l.iter())
        .filter(|m| m.type_name == type_name)
        .map(|m| m.name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn scan(model: &GameModel, index: &Index) -> Result<(), BoxError> {
    let logical = identify(model)?;
    let get = |key| logical.get(key).ok_or("逻辑类型未识别");
    let slot = get(LogicalKey::Slot)?;
    let instance = get(LogicalKey::ItemInstance)?;
    let registry = model.type_info(get(LogicalKey::ItemRegistry)?)?.full_name;
    let slot_name = model.type_info(slot)?.full_name;
    let instance_name = model.type_info(instance)?.full_name;
    let inventory = model.type_info(get(LogicalKey::Inventory)?)?.full_name;
    let storage = model.type_info(get(LogicalKey::Storage)?)?.full_name;
    let slot_locked = field_offset(model, slot, "Locked")?;
    let instance_locked = field_offset(model, instance, "Locked")?;
    println!(
        "格子 {slot_name}.Locked 偏移 0x{slot_locked:X}；装备实例 {instance_name}.Locked 偏移 0x{instance_locked:X}"
    );
    println!("注册表 {registry}；背包 {inventory}；仓库 {storage}");
    for name in IN_PROCESS_EXPORTS {
        let present = model.pe().export_rva(name)?.is_some();
        println!("导出 {name}：{}", if present { "存在" } else { "缺失" });
    }
    println!(
        "已索引方法 {} 个地址，扫描 {} 个 {SCANNED_IMAGE} 方法体",
        index.methods.len(),
        index.features.len()
    );

    let mut vas: Vec<&u64> = index.features.keys().collect();
    vas.sort();
    println!("\n== 写装备实例锁定字段、且调用注册表或引用装备实例类型的方法 ==");
    for &va in &vas {
        let f = &index.features[va];
        let Some(kinds) = f.byte_stores.get(&instance_locked) else {
            continue;
        };
        let reg_calls = calls_into(index, f, &registry);
        if reg_calls.is_empty() && !f.types.contains(&instance_name) {
            continue;
        }
        print_method(
            index,
            *va,
            f,
            kinds,
            &[&registry, &slot_name, &inventory, &storage],
        );
    }
    println!("\n== 写格子锁定字段、且引用格子类型或调用容器方法的方法 ==");
    for &va in &vas {
        let f = &index.features[va];
        let Some(kinds) = f.byte_stores.get(&slot_locked) else {
            continue;
        };
        let touches = f.types.contains(&slot_name)
            || !calls_into(index, f, &inventory).is_empty()
            || !calls_into(index, f, &storage).is_empty()
            || index
                .methods
                .get(va)
                .is_some_and(|l| l.iter().any(|m| m.type_name == slot_name));
        if !touches {
            continue;
        }
        print_method(
            index,
            *va,
            f,
            kinds,
            &[&registry, &slot_name, &inventory, &storage],
        );
    }
    println!("\n== 同时调用背包与仓库方法的方法（搬移候选） ==");
    for &va in &vas {
        let f = &index.features[va];
        let inv = calls_into(index, f, &inventory);
        let sto = calls_into(index, f, &storage);
        if inv.is_empty() || sto.is_empty() {
            continue;
        }
        println!("  {}", names_of(index, *va));
        println!("      背包：{}；仓库：{}", inv.join(", "), sto.join(", "));
        let save = calls_into(index, f, "SaveSystem");
        if !save.is_empty() {
            println!("      存档系统：{}", save.join(", "));
        }
    }
    println!("\n== 调用 System.IO.File 写入 API 的方法 ==");
    for &va in &vas {
        let f = &index.features[va];
        let io: BTreeSet<String> = f
            .calls
            .iter()
            .filter_map(|c| index.methods.get(c))
            .flat_map(|l| l.iter())
            .filter(|m| {
                m.type_name == "System.IO.File"
                    && (m.name.starts_with("Write")
                        || m.name == "Move"
                        || m.name == "Replace"
                        || m.name == "Copy"
                        || m.name == "Delete")
            })
            .map(|m| m.name.clone())
            .collect();
        if io.is_empty() {
            continue;
        }
        println!("  {}", names_of(index, *va));
        println!(
            "      File：{}；字面量：{:?}",
            io.into_iter().collect::<Vec<_>>().join(", "),
            f.literals
        );
    }
    Ok(())
}

fn print_method(
    index: &Index,
    va: u64,
    f: &Features,
    kinds: &BTreeSet<&str>,
    interesting: &[&str],
) {
    println!(
        "  {}  [{}]",
        names_of(index, va),
        kinds.iter().copied().collect::<Vec<_>>().join("/")
    );
    for ty in interesting {
        let calls = calls_into(index, f, ty);
        if !calls.is_empty() {
            println!("      调用 {ty}：{}", calls.join(", "));
        }
    }
    let others: BTreeSet<String> = f
        .calls
        .iter()
        .filter_map(|c| index.methods.get(c))
        .filter_map(|l| l.first())
        .filter(|m| !interesting.contains(&m.type_name.as_str()))
        .map(|m| format!("{}::{}", m.type_name, m.name))
        .collect();
    if !others.is_empty() {
        println!(
            "      其他调用：{}",
            others.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    if !f.literals.is_empty() {
        println!("      字面量：{:?}", f.literals);
    }
}

fn callers(index: &Index, type_name: &str, method: &str) -> Result<(), BoxError> {
    let targets: BTreeSet<u64> = index
        .methods
        .iter()
        .filter(|(_, l)| {
            l.iter()
                .any(|m| m.type_name == type_name && m.name == method)
        })
        .map(|(va, _)| *va)
        .collect();
    if targets.is_empty() {
        return Err(format!("找不到方法 {type_name}::{method} 的代码").into());
    }
    for t in &targets {
        println!("目标 {} @ 0x{t:X}", names_of(index, *t));
    }
    let mut found: Vec<String> = index
        .features
        .iter()
        .filter(|(_, f)| f.calls.iter().any(|c| targets.contains(c)))
        .map(|(va, _)| names_of(index, *va))
        .collect();
    found.sort();
    println!("直接调用者 {} 个：", found.len());
    for name in found {
        println!("  {name}");
    }
    Ok(())
}

/// 列出对 `type_name` 的单字节字段 `field` 所在位移做单字节写入、并引用该类型的方法。
fn writers(model: &GameModel, index: &Index, type_name: &str, field: &str) -> Result<(), BoxError> {
    let ty = type_index(model, type_name)?;
    let offset = field_offset(model, ty, field)?;
    println!("{type_name}.{field} 偏移 0x{offset:X}");
    let mut found: Vec<(String, String)> = index
        .features
        .iter()
        .filter_map(|(va, f)| {
            let kinds = f.byte_stores.get(&offset)?;
            let own = index
                .methods
                .get(va)
                .is_some_and(|l| l.iter().any(|m| m.type_name == type_name));
            (own || f.types.contains(type_name)).then(|| {
                (
                    names_of(index, *va),
                    kinds.iter().copied().collect::<Vec<_>>().join("/"),
                )
            })
        })
        .collect();
    found.sort();
    for (name, kinds) in found {
        println!("  {name}  [{kinds}]");
    }
    Ok(())
}

/// 列出引用了名称包含 `text` 的类型、或调用了这些类型的方法的方法。
fn refs(index: &Index, text: &str) {
    let mut found: Vec<(String, BTreeSet<String>)> = index
        .features
        .iter()
        .filter_map(|(va, f)| {
            let mut hits: BTreeSet<String> = f
                .types
                .iter()
                .chain(&f.method_refs)
                .filter(|t| t.contains(text))
                .cloned()
                .collect();
            hits.extend(
                f.calls
                    .iter()
                    .filter_map(|c| index.methods.get(c))
                    .flat_map(|l| l.iter())
                    .filter(|m| m.type_name.contains(text))
                    .map(|m| format!("{}::{}", m.type_name, m.name)),
            );
            (!hits.is_empty()).then(|| (names_of(index, *va), hits))
        })
        .collect();
    found.sort();
    println!("引用 {text:?} 的方法 {} 个：", found.len());
    for (name, hits) in found {
        println!("  {name}\n      {hits:?}");
    }
}

/// 统计资源文件中脚本命名空间包含 `namespace` 的 `MonoBehaviour` 组件（场景与预制体中挂载的组件）。
fn components(install: &GameInstall, namespace: &str) -> Result<(), BoxError> {
    let data_dir = install.root.join(DATA_DIR);
    let files: Vec<SerializedFile> = serialized_file_paths(&data_dir)?
        .iter()
        .map(|p| SerializedFile::open(p))
        .collect::<Result<_, _>>()?;
    let mut scripts: HashMap<(String, i64), MonoScript> = HashMap::new();
    for file in &files {
        let name = file
            .path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for object in file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_SCRIPT)
        {
            scripts.insert((name.clone(), object.path_id), file.mono_script(object)?);
        }
    }
    let mut counts: BTreeMap<(String, String, bool), usize> = BTreeMap::new();
    for file in &files {
        let own = file
            .path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for object in file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR)
        {
            let Some(script) = file.script_of(object) else {
                continue;
            };
            let target = match file.external(script.file_id) {
                Some(external) => external.file_name().to_owned(),
                None => own.clone(),
            };
            let Some(ms) = scripts.get(&(target, script.path_id)) else {
                continue;
            };
            if !ms.namespace.contains(namespace) {
                continue;
            }
            let enabled = file.mono_behaviour(object)?.enabled;
            *counts
                .entry((own.clone(), ms.class_name.clone(), enabled))
                .or_default() += 1;
        }
    }
    println!("命名空间包含 {namespace:?} 的组件：");
    if counts.is_empty() {
        println!("  （无）");
    }
    for ((file, class, enabled), n) in counts {
        println!("  {file}: {class} × {n}（启用 {enabled}）");
    }
    Ok(())
}

/// 列出类型名等于 `type_name`（或以 `type_name+` 开头的嵌套类型）的每个方法直接调用的方法、
/// 引用的类型与字面量，用于快速建立调用图。
fn calls(index: &Index, type_name: &str) {
    let nested = format!("{type_name}+");
    let mut vas: Vec<(&u64, String)> = index
        .methods
        .iter()
        .filter(|(va, l)| {
            index.features.contains_key(va)
                && l.iter()
                    .any(|m| m.type_name == type_name || m.type_name.starts_with(&nested))
        })
        .map(|(va, _)| (va, names_of(index, *va)))
        .collect();
    vas.sort_by(|a, b| a.1.cmp(&b.1));
    for (va, name) in vas {
        let f = &index.features[va];
        let callees: BTreeSet<String> = f
            .calls
            .iter()
            .filter_map(|c| index.methods.get(c))
            .filter_map(|l| l.first())
            .map(|m| format!("{}::{}", m.type_name, m.name))
            .collect();
        println!("  {name}");
        if !callees.is_empty() {
            println!(
                "      调用：{}",
                callees.into_iter().collect::<Vec<_>>().join(", ")
            );
        }
        if !f.method_refs.is_empty() {
            println!("      方法引用：{:?}", f.method_refs);
        }
        if !f.literals.is_empty() {
            println!("      字面量：{:?}", f.literals);
        }
    }
}

/// 反汇编 `type_name::method` 的全部重载，并把调用目标、类型/方法/字面量引用槽标注为名称。
fn disasm(
    model: &GameModel,
    literals: &Literals,
    index: &Index,
    type_name: &str,
    method: &str,
) -> Result<(), BoxError> {
    let functions = model.pe().runtime_functions()?;
    let mut targets: Vec<u64> = index
        .methods
        .iter()
        .filter(|(_, l)| {
            l.iter()
                .any(|m| m.type_name == type_name && m.name == method)
        })
        .map(|(va, _)| *va)
        .collect();
    targets.sort();
    if targets.is_empty() {
        return Err(format!("找不到方法 {type_name}::{method} 的代码").into());
    }
    let pe = model.pe();
    let exports: HashMap<u32, String> = pe
        .exports()?
        .into_iter()
        .filter_map(|e| Some((e.rva, e.name?)))
        .collect();
    for va in targets {
        println!("\n== {} @ 0x{va:X} ==", names_of(index, va));
        let rva = pe.va_to_rva(va)?;
        // 没有 `.pdata` 记录的叶函数（多为只转调一次的小 lambda）解码到第一个 ret 或 jmp 为止。
        // `.pdata` 记录可能只覆盖函数的第一个展开块，因此按 `analyze` 的做法读到填充的 int3 为止。
        let (begin, len, leaf) = match function_containing(&functions, rva) {
            Some(range) => (
                range.begin,
                u64::from(range.end - range.begin).max(CODE_WINDOW),
                false,
            ),
            None => (rva, 0x100, true),
        };
        let code = pe.read_rva(begin, len, "代码")?;
        let start_va = pe.image_base() + u64::from(begin);
        let mut decoder = Decoder::with_ip(64, code, start_va, DecoderOptions::NONE);
        let mut instruction = Instruction::default();
        let mut int3_run = 0;
        while decoder.can_decode() {
            decoder.decode_out(&mut instruction);
            if instruction.mnemonic() == Mnemonic::Int3 {
                int3_run += 1;
                if int3_run >= 2 {
                    break;
                }
            } else {
                int3_run = 0;
            }
            let stop = leaf && matches!(instruction.mnemonic(), Mnemonic::Ret | Mnemonic::Jmp);
            let mut note = String::new();
            if instruction.is_ip_rel_memory_operand() {
                let target = instruction.ip_rel_memory_address();
                if let Ok(value) = pe.u64_at_va(target, "引用槽")
                    && let Some((usage, text)) = describe_usage(model, literals, value)
                {
                    let kind = match usage {
                        USAGE_STRING_LITERAL => "字面量",
                        USAGE_METHOD_DEF => "方法",
                        _ => "类型",
                    };
                    note = format!("  ; {kind} {text:?}");
                }
            }
            if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                && instruction.op0_kind() == OpKind::NearBranch64
            {
                let t = instruction.near_branch_target();
                if let Some(m) = index.methods.get(&t).and_then(|l| l.first()) {
                    note = format!("  ; → {}", m.label);
                } else if let Some(name) = pe.va_to_rva(t).ok().and_then(|r| exports.get(&r)) {
                    note = format!("  ; → 导出 {name}");
                }
            }
            println!("  {:X}  {instruction}{note}", instruction.ip());
            if stop {
                break;
            }
        }
    }
    Ok(())
}

/// 叶 lambda 的转调形状：只允许清零 `edx`（方法信息指针）与给 `ecx` 赋常量，随后 `jmp`/`call`
/// 到目标。返回 `ecx` 的常量与目标地址；不是这种形状时返回 `None`。
fn forwarding_call(model: &GameModel, va: u64) -> Result<Option<(u32, u64)>, BoxError> {
    let pe = model.pe();
    let code = pe.read_rva(pe.va_to_rva(va)?, 0x40, "代码")?;
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut ecx = None;
    for _ in 0..FORWARDER_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        let reg_reg = instruction.op0_kind() == OpKind::Register
            && instruction.op1_kind() == OpKind::Register;
        match instruction.mnemonic() {
            Mnemonic::Xor
                if reg_reg && instruction.op0_register() == instruction.op1_register() =>
            {
                match instruction.op0_register() {
                    Register::ECX => ecx = Some(0),
                    Register::EDX => {}
                    _ => return Ok(None),
                }
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op0_register() == Register::ECX
                    && instruction.op1_kind() == OpKind::Immediate32 =>
            {
                ecx = Some(instruction.immediate32());
            }
            Mnemonic::Jmp | Mnemonic::Call if instruction.op0_kind() == OpKind::NearBranch64 => {
                return Ok(ecx.map(|v| (v, instruction.near_branch_target())));
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// 方法代码的 SHA-256 前 16 位十六进制：有 `.pdata` 记录时取记录的范围，叶函数解码到第一个
/// `ret`/`jmp`。只用于比较两个游戏版本中入口代码是否变化，结果只打印、不入库。
fn code_digest(
    model: &GameModel,
    functions: &[deskrawl_game::pe::RuntimeFunction],
    va: u64,
) -> Result<String, BoxError> {
    use sha2::{Digest, Sha256};
    let pe = model.pe();
    let rva = pe.va_to_rva(va)?;
    let bytes = match function_containing(functions, rva) {
        Some(range) => pe
            .read_rva(range.begin, u64::from(range.end - range.begin), "代码")?
            .to_vec(),
        None => {
            let code = pe.read_rva(rva, 0x40, "代码")?;
            let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
            let mut instruction = Instruction::default();
            let mut len = 0;
            while decoder.can_decode() {
                decoder.decode_out(&mut instruction);
                len += instruction.len();
                if matches!(instruction.mnemonic(), Mnemonic::Ret | Mnemonic::Jmp) {
                    break;
                }
            }
            code.get(..len).ok_or("叶函数超出读取窗口")?.to_vec()
        }
    };
    Ok(Sha256::digest(&bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// 按结构识别三个批量按钮最终调用的游戏方法（M8c 预研）。只做静态分析，不连接游戏。
fn entries(model: &GameModel, index: &Index) -> Result<(), BoxError> {
    let pe = model.pe();
    let functions = pe.runtime_functions()?;
    let of_type = |ty: &str| -> BTreeMap<u64, &Method> {
        index
            .methods
            .iter()
            .filter_map(|(va, l)| l.iter().find(|m| m.type_name == ty).map(|m| (*va, m)))
            .collect()
    };
    let signature = |va: &u64, pred: &dyn Fn(&str) -> bool| {
        index
            .methods
            .get(va)
            .is_some_and(|l| l.iter().any(|m| pred(&m.label)))
    };

    // 分解面板的品质按钮各是一个静态 lambda，只设置品质参数后尾调用同一个静态分解方法，
    // 所以按“转调形状 + 目标签名”识别，不依赖混淆名。
    let mut salvage: BTreeMap<u64, BTreeSet<u32>> = BTreeMap::new();
    for va in of_type(SALVAGE_LAMBDAS).keys() {
        let Some((arg, target)) = forwarding_call(model, *va)? else {
            continue;
        };
        if signature(&target, &|l| {
            l.starts_with("static System.Int32 ") && l.ends_with("(ItemRarity)")
        }) {
            salvage.entry(target).or_default().insert(arg);
        }
    }
    let [(salvage_va, rarities)] = <[_; 1]>::try_from(salvage.into_iter().collect::<Vec<_>>())
        .map_err(|v| format!("分解入口候选 {} 个（应恰好 1 个）", v.len()))?;

    // 出售：商人面板 Awake 中唯一一个注册为按钮回调的无参实例方法。
    let prefix = format!("System.Void {SELL_PANEL}::");
    let panel = of_type(SELL_PANEL);
    let refs: BTreeSet<&String> = panel
        .iter()
        .filter(|(_, m)| m.name == "Awake")
        .filter_map(|(va, _)| index.features.get(va))
        .flat_map(|f| f.method_refs.iter())
        .filter(|r| r.starts_with(&prefix) && r.ends_with("()"))
        .collect();
    let sell: Vec<u64> = panel
        .iter()
        .filter(|(_, m)| refs.contains(&m.label))
        .map(|(va, _)| *va)
        .collect();
    let [sell_va] = <[u64; 1]>::try_from(sell)
        .map_err(|v| format!("出售入口候选 {} 个（应恰好 1 个）", v.len()))?;

    // 存入：仓库上唯一一个无参、返回两个整数、并读取战斗自动化（跳过分配给它的消耗品）的实例方法。
    // 另一个同签名方法是“全部取出”，它不读取战斗自动化。
    let deposit: Vec<u64> = of_type(STORAGE)
        .into_iter()
        .filter(|(va, m)| {
            m.label
                .starts_with("System.ValueTuple<System.Int32, System.Int32> ")
                && m.label.ends_with("()")
                && index
                    .features
                    .get(va)
                    .is_some_and(|f| !calls_into(index, f, "CombatAutomationSystem").is_empty())
        })
        .map(|(va, _)| va)
        .collect();
    let [deposit_va] = <[u64; 1]>::try_from(deposit)
        .map_err(|v| format!("存入入口候选 {} 个（应恰好 1 个）", v.len()))?;
    let deposit_callers: Vec<String> = of_type(STORAGE_PANEL)
        .into_iter()
        .filter(|(va, _)| {
            index
                .features
                .get(va)
                .is_some_and(|f| f.calls.contains(&deposit_va))
        })
        .map(|(_, m)| m.label.clone())
        .collect();

    let static_slot_checks = |va: u64| -> BTreeSet<u64> {
        index
            .features
            .get(&va)
            .map(|f| {
                f.calls
                    .iter()
                    .copied()
                    .filter(|c| {
                        signature(c, &|l| {
                            l.starts_with("static System.Boolean ")
                                && l.ends_with("(InventorySlot)")
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let common: Vec<String> = static_slot_checks(salvage_va)
        .intersection(&static_slot_checks(sell_va))
        .copied()
        .collect::<BTreeSet<u64>>()
        .intersection(&static_slot_checks(deposit_va))
        .map(|va| names_of(index, *va))
        .collect();

    for (role, va, note) in [
        (
            "按品质全部分解",
            salvage_va,
            format!("分解面板 lambda 传入的品质值：{rarities:?}"),
        ),
        (
            "全部出售",
            sell_va,
            "由商人面板 Awake 注册为按钮回调".to_owned(),
        ),
        (
            "全部存入",
            deposit_va,
            format!("仓库面板中的调用者：{}", deposit_callers.join("；")),
        ),
    ] {
        let method = index
            .methods
            .get(&va)
            .and_then(|l| l.first())
            .ok_or("入口没有方法")?;
        println!("\n{role}：{}", method.label);
        println!(
            "    token 0x{:08X}  RVA 0x{:X}  代码摘要 {}",
            method.token,
            pe.va_to_rva(va)?,
            code_digest(model, &functions, va)?
        );
        println!("    {note}");
        println!(
            "    读取存档系统（忙标志检查）：{}",
            index
                .features
                .get(&va)
                .is_some_and(|f| f.types.contains("SaveSystem"))
        );
    }
    println!(
        "\n三个入口共同调用的格子检查（静态 bool(InventorySlot)）：{}",
        common.join("；")
    );
    println!("\n进程内执行器所需的 IL2CPP 导出：");
    for name in EXECUTOR_EXPORTS {
        let present = pe.export_rva(name)?.is_some();
        println!("  {name}：{}", if present { "存在" } else { "缺失" });
    }
    println!("Unity 托管方法是否保留：");
    for (ty, name) in UNITY_HOOK_METHODS {
        let kept = index
            .methods
            .values()
            .flatten()
            .any(|m| m.type_name == ty && m.name == name);
        println!(
            "  {ty}::{name}：{}",
            if kept {
                "有代码"
            } else {
                "已裁剪或不存在"
            }
        );
    }
    Ok(())
}

fn literal(index: &Index, text: &str) {
    let mut found: Vec<(String, Vec<String>)> = index
        .features
        .iter()
        .filter_map(|(va, f)| {
            let hits: Vec<String> = f
                .literals
                .iter()
                .filter(|l| l.contains(text))
                .cloned()
                .collect();
            (!hits.is_empty()).then(|| (names_of(index, *va), hits))
        })
        .collect();
    found.sort();
    for (name, hits) in found {
        println!("  {name}\n      {hits:?}");
    }
}

/// 读取对象 `object` 中按名称给出的实例字段的值（宽度由调用方给出）。
fn read_field(
    process: &GameProcess,
    model: &GameModel,
    type_index: u32,
    object: u64,
    name: &str,
    width: u64,
) -> Result<u64, BoxError> {
    let offset = u64::try_from(field_offset(model, type_index, name)?)?;
    let bytes = read_bytes(process, object + offset, width)?;
    let mut b = [0u8; 8];
    b[..bytes.len()].copy_from_slice(&bytes);
    Ok(u64::from_le_bytes(b))
}

/// `List<T>` 的条目数：按运行时类的字段名 `_size` 读取。
fn list_len(
    process: &GameProcess,
    conn: &GameConnection,
    list: u64,
) -> Result<Option<u32>, BoxError> {
    if list == 0 {
        return Ok(None);
    }
    let rt = conn.runtime();
    let class = read_u64(process, list + rt.offsets().object_class)?;
    let class = deskrawl_game::il2cpp::read_class(process, rt.offsets(), class)?;
    let size = class.field("_size").ok_or("List 没有 _size 字段")?.offset;
    Ok(Some(read_u32(process, list + u64::try_from(size)?)?))
}

fn type_index(model: &GameModel, name: &str) -> Result<u32, BoxError> {
    let found = model.metadata().find_types("", name)?;
    match found.as_slice() {
        [one] => Ok(*one),
        other => Err(format!("类型 {name} 的候选数为 {}", other.len()).into()),
    }
}

fn save_system_state(
    process: &GameProcess,
    conn: &GameConnection,
    model: &GameModel,
) -> Result<(), BoxError> {
    let save = conn.save_system().map_err(|r| r.to_owned())?;
    let rt = conn.runtime();
    let class = save.class(process, rt)?;
    let statics = read_u64(process, class + rt.offsets().class_static_fields)?;
    let object = read_u64(process, statics + save.ty().static_field.offset)?;
    if object == 0 {
        println!("存档系统单例为空");
        return Ok(());
    }
    let ss = save.ty().index;
    let mut line = Vec::new();
    for f in model.fields(ss)? {
        if f.is_static || f.is_const {
            continue;
        }
        let Some(kind) = model.scalar_kind(f.type_index)? else {
            continue;
        };
        let width = match kind {
            element::BOOLEAN | element::I1 | element::U1 => 1,
            element::I4 | element::U4 | element::R4 => 4,
            element::I8 | element::U8 => 8,
            _ => continue,
        };
        let raw = read_field(process, model, ss, object, &f.name, width)?;
        let text = match kind {
            element::R4 => format!("{}", f32::from_bits(raw as u32)),
            element::I4 => format!("{}", raw as u32 as i32),
            _ => format!("{raw}"),
        };
        line.push(format!("{}={text}", f.name));
    }
    println!("存档系统标量字段：{}", line.join(" "));
    let container_ty = type_index(model, "SaveContainer")?;
    let stash_ty = type_index(model, "SavedStash")?;
    let container_field = model
        .fields(ss)?
        .into_iter()
        .find(|f| !f.is_static && f.type_name == "SaveContainer")
        .ok_or("存档系统没有存档容器字段")?;
    let container = read_field(process, model, ss, object, &container_field.name, 8)?;
    if container == 0 {
        println!("存档容器为空");
        return Ok(());
    }
    let local = read_field(process, model, container_ty, container, "LocalSlots", 8)?;
    let online = read_field(process, model, container_ty, container, "OnlineSlots", 8)?;
    let stash = read_field(process, model, container_ty, container, "LocalStash", 8)?;
    println!(
        "存档容器：本地角色 {:?}，在线角色 {:?}",
        list_len(process, conn, local)?,
        list_len(process, conn, online)?
    );
    if stash != 0 {
        let slots = read_field(process, model, stash_ty, stash, "Slots", 8)?;
        let registry = read_field(process, model, stash_ty, stash, "Registry", 8)?;
        println!(
            "存档容器中的共享仓库：格子记录 {:?}，注册表记录 {:?}",
            list_len(process, conn, slots)?,
            list_len(process, conn, registry)?
        );
    }
    Ok(())
}

fn registry_count(
    process: &GameProcess,
    conn: &GameConnection,
    model: &GameModel,
) -> Result<usize, BoxError> {
    let logical = identify(model)?;
    let registry = logical
        .get(LogicalKey::ItemRegistry)
        .ok_or("注册表未识别")?;
    let field = model
        .fields(registry)?
        .into_iter()
        .find(|f| f.is_static)
        .ok_or("注册表没有静态字段")?;
    let rt = conn.runtime();
    let class = rt
        .class_of(LogicalKey::ItemRegistry)
        .ok_or("注册表未定位")?;
    let statics = read_u64(process, class + rt.offsets().class_static_fields)?;
    let dict = read_u64(
        process,
        statics + u64::try_from(field.offset.ok_or("没有偏移")?)?,
    )?;
    if dict == 0 {
        return Ok(0);
    }
    Ok(rt.dictionary_entries(process, dict, MAX_ENTRIES)?.len())
}

/// 按结构推出存档目录名：取调用了 `Application.get_dataPath` 的方法，以及调用了这些方法和
/// `Path.Combine` 的方法所引用的字符串字面量，保留在安装目录下确实存在的子目录。
fn save_dirs(index: &Index, root: &Path) -> Vec<String> {
    let find = |ty: &str, name: &str| -> BTreeSet<u64> {
        index
            .methods
            .iter()
            .filter(|(_, list)| list.iter().any(|m| m.type_name == ty && m.name == name))
            .map(|(va, _)| *va)
            .collect()
    };
    let data_path = find("UnityEngine.Application", "get_dataPath");
    let combine = find("System.IO.Path", "Combine");
    let roots: BTreeSet<u64> = index
        .features
        .iter()
        .filter(|(_, f)| !f.calls.is_disjoint(&data_path))
        .map(|(va, _)| *va)
        .collect();
    let mut dirs = BTreeSet::new();
    for (va, f) in &index.features {
        let uses_root = roots.contains(va) || !f.calls.is_disjoint(&roots);
        if !uses_root || f.calls.is_disjoint(&combine) {
            continue;
        }
        for text in &f.literals {
            let plain = !text.chars().all(|c| c == '.') && !text.contains(['\\', '/', '*']);
            if plain && root.join(text).is_dir() {
                dirs.insert(text.clone());
            }
        }
    }
    dirs.into_iter().collect()
}

fn list_save_dirs(root: &Path, dirs: &[String]) {
    if dirs.is_empty() {
        println!("未推出存档目录");
    }
    for dir in dirs {
        let path = root.join(dir);
        let Ok(entries) = std::fs::read_dir(&path) else {
            println!("存档目录 {dir}\\ 不存在");
            continue;
        };
        println!("存档目录 {dir}\\：");
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            println!(
                "  {}  {} 字节  修改时间 {mtime}（Unix 秒）{}",
                entry.file_name().to_string_lossy(),
                meta.len(),
                if meta.is_dir() { "  [目录]" } else { "" }
            );
        }
    }
}

fn live(args: &Args) -> Result<(), BoxError> {
    let mut conn = GameConnection::connect(args.game.as_deref(), args.pid)?;
    let process = GameProcess::open(find_game_process(Some(conn.pid()))?)?;
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;
    let literals = Literals::open(&install.global_metadata)?;
    let dirs = save_dirs(&build_index(&model, &literals)?, conn.game_dir());
    let rounds = args.watch.map_or(1, |_| 120);
    for round in 0..rounds {
        let snapshot = conn.snapshot()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        println!(
            "\n--- 采样 {round}（Unix 秒 {now}）complete={} ---",
            snapshot.complete
        );
        for (name, container) in [
            ("inventory", &snapshot.containers.inventory),
            ("storage", &snapshot.containers.storage),
        ] {
            let slots: &[SlotSnapshot] = &container.slots;
            let with_uid = slots.iter().filter(|s| s.uid.is_some()).count();
            let missing: Vec<&SlotSnapshot> = slots
                .iter()
                .filter(|s| s.uid.is_some() && s.instance.is_none())
                .collect();
            let slot_locked = slots.iter().filter(|s| s.slot_locked).count();
            let inst_locked = slots
                .iter()
                .filter(|s| s.instance.as_ref().is_some_and(|i| i.locked))
                .count();
            println!(
                "{name}: 非空 {} 有 uid {with_uid} Missing {} 格子锁定 {slot_locked} 实例锁定 {inst_locked}",
                slots.len(),
                missing.len()
            );
            let mut groups: BTreeMap<String, usize> = BTreeMap::new();
            for s in &missing {
                let key = s.item.as_ref().map_or_else(
                    || "无定义".to_owned(),
                    |i| {
                        format!(
                            "类型 {} 部位 {} 基础品质 {} 堆叠 {}",
                            i.item_type, i.equip_slot, i.base_rarity, i.max_stack
                        )
                    },
                );
                *groups.entry(key).or_default() += 1;
            }
            for (key, n) in groups {
                println!("    Missing {n} 个：{key}");
            }
            if args.container.as_deref() == Some(name)
                && let Some(index) = args.index
            {
                match slots.iter().find(|s| s.index == index) {
                    Some(s) => println!(
                        "    格子 {index}：count={} uid={} slot_locked={} instance.locked={:?}",
                        s.count,
                        s.uid.is_some(),
                        s.slot_locked,
                        s.instance.as_ref().map(|i| i.locked)
                    ),
                    None => println!("    格子 {index} 为空"),
                }
            }
        }
        match registry_count(&process, &conn, &model) {
            Ok(n) => println!("物品注册表条目 {n}"),
            Err(e) => println!("物品注册表读取失败：{e}"),
        }
        if let Err(e) = save_system_state(&process, &conn, &model) {
            println!("存档系统读取失败：{e}");
        }
        list_save_dirs(conn.game_dir(), &dirs);
        if let Some(secs) = args.watch
            && round + 1 < rounds
        {
            std::thread::sleep(Duration::from_secs(secs));
        }
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), BoxError> {
    if args.command == "live" {
        return live(args);
    }
    let install = GameInstall::locate(args.game.as_deref())?;
    if args.command == "components" {
        return components(
            &install,
            args.text.as_deref().ok_or("components 需要 --text")?,
        );
    }
    let model = GameModel::load(&install)?;
    let literals = Literals::open(&install.global_metadata)?;
    let index = build_index(&model, &literals)?;
    match args.command.as_str() {
        "scan" => scan(&model, &index),
        "entries" => entries(&model, &index),
        "callers" => {
            let ty = args.type_name.as_deref().ok_or("callers 需要 --type")?;
            let method = args.method.as_deref().ok_or("callers 需要 --method")?;
            callers(&index, ty, method)
        }
        "literal" => {
            literal(&index, args.text.as_deref().ok_or("literal 需要 --text")?);
            Ok(())
        }
        "writers" => writers(
            &model,
            &index,
            args.type_name.as_deref().ok_or("writers 需要 --type")?,
            args.method.as_deref().ok_or("writers 需要 --field")?,
        ),
        "refs" => {
            refs(&index, args.text.as_deref().ok_or("refs 需要 --text")?);
            Ok(())
        }
        "calls" => {
            let types = args.type_name.as_deref().ok_or("calls 需要 --type")?;
            for ty in types.split(',') {
                println!("\n### {ty}");
                calls(&index, ty);
            }
            Ok(())
        }
        "disasm" => {
            let types: Vec<&str> = args
                .type_name
                .as_deref()
                .ok_or("disasm 需要 --type")?
                .split(',')
                .collect();
            let methods: Vec<&str> = args
                .method
                .as_deref()
                .ok_or("disasm 需要 --method")?
                .split(',')
                .collect();
            for (i, method) in methods.iter().enumerate() {
                let ty = if types.len() == 1 {
                    types[0]
                } else {
                    types.get(i).ok_or("--type 与 --method 的个数不一致")?
                };
                disasm(&model, &literals, &index, ty, method)?;
            }
            Ok(())
        }
        other => Err(format!("未知子命令 {other}").into()),
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
