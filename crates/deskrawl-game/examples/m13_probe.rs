//! M13 只读预研探针：静态 metadata / GameAssembly 反汇编检索与运行中游戏只读状态核对。
//!
//! ```text
//! cargo run -p deskrawl-game --example m13_probe -- types --filter <子串>
//! cargo run -p deskrawl-game --example m13_probe -- type --name <类型名或全名>
//! cargo run -p deskrawl-game --example m13_probe -- enum --name <枚举名>
//! cargo run -p deskrawl-game --example m13_probe -- find [--decl-substr X] [--ret T] [--params a,b]
//!     [--nparams N] [--static true|false|any] [--call 子串]... [--not-call 子串]... [--type-ref X]
//!     [--disp N] [--store8 N] [--max-len N]
//! cargo run -p deskrawl-game --example m13_probe -- disasm --type T --method M [--params a,b]
//! cargo run -p deskrawl-game --example m13_probe -- callers (--va HEX | --target-type T --target-method M)
//! cargo run -p deskrawl-game --example m13_probe -- live [--pid PID]
//! ```
//!
//! 安全约束：静态命令只读本机游戏文件；`live` 只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`
//! （0x1010）读取进程内存。不注入、不调用任何游戏函数、不写内存或注册表、不修改存档、不模拟输入、不联网。
//! 识别规则只依赖未混淆类型/字段/枚举常量名、签名与方法体结构特征；混淆方法名与偏移只作运行时查询结果输出到控制台，
//! 不写入文档。字符串字面量默认只显示编号与长度，不打印游戏文本原文。

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::pe::{PeImage, RuntimeFunction};
use deskrawl_game::{GameConnection, GameInstall, GameModel};
use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use serde::{Deserialize, Serialize};

type BoxError = Box<dyn std::error::Error>;

const IMAGE_MAIN: &str = "Assembly-CSharp.dll";
const IMAGES: [&str; 4] = [
    IMAGE_MAIN,
    "Assembly-CSharp-firstpass.dll",
    "mscorlib.dll",
    "UnityEngine.CoreModule.dll",
];
const USAGE_TYPE_INFO: u64 = 1;
const USAGE_IL2CPP_TYPE: u64 = 2;
const USAGE_METHOD_DEF: u64 = 3;
const USAGE_STRING_LITERAL: u64 = 5;
const MAX_INSNS: usize = 2500;

#[derive(Default)]
struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    cache: Option<PathBuf>,
    command: String,
    opts: HashMap<String, Vec<String>>,
}

impl Args {
    fn one(&self, key: &str) -> Option<&str> {
        self.opts
            .get(key)
            .and_then(|v| v.last())
            .map(String::as_str)
    }
    fn all(&self, key: &str) -> Vec<&str> {
        self.opts
            .get(key)
            .map_or_default(|v| v.iter().map(String::as_str).collect())
    }
    fn flag(&self, key: &str) -> bool {
        self.opts.contains_key(key)
    }
}

fn parse_args() -> Result<Args, String> {
    let mut p = Args::default();
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        let s = a.to_str().ok_or("参数须为 UTF-8")?.to_owned();
        if !s.starts_with("--") {
            if p.command.is_empty() {
                p.command = s;
                continue;
            }
            return Err(format!("多余的位置参数 {s}"));
        }
        let key = s.trim_start_matches("--").to_owned();
        if matches!(key.as_str(), "show-strings" | "live") {
            if key == "live" && p.command.is_empty() {
                p.command = "live".to_owned();
            } else {
                p.opts.entry(key).or_default().push("true".to_owned());
            }
            continue;
        }
        let v = it
            .next()
            .and_then(|x| x.into_string().ok())
            .ok_or_else(|| format!("--{key} 缺少值"))?;
        match key.as_str() {
            "game" => p.game = Some(PathBuf::from(&v)),
            "pid" => {
                p.pid = Some(v.parse().map_err(|_| "--pid 需整数".to_owned())?);
            }
            "cache" => p.cache = Some(PathBuf::from(v)),
            _ => p.opts.entry(key).or_default().push(v),
        }
    }
    if p.command.is_empty() {
        return Err("缺少子命令".to_owned());
    }
    Ok(p)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MethodRec {
    type_index: u32,
    type_name: String,
    name: String,
    label: String,
    ret: String,
    params: Vec<String>,
    is_static: bool,
    token: u32,
    va: u64,
    code_len: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Features {
    calls: BTreeSet<u64>,
    method_refs: BTreeSet<String>,
    types: BTreeSet<String>,
    strings: Vec<(u64, usize)>,
    disps: BTreeSet<i64>,
    store8: BTreeSet<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TypeRow {
    index: u32,
    name: String,
    full_name: String,
    parent: Option<String>,
    is_enum: bool,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    assembly_size: u64,
    assembly_mtime: u64,
    types: Vec<TypeRow>,
    methods_by_va: HashMap<u64, Vec<MethodRec>>,
    features: HashMap<u64, Features>,
}

struct Ctx {
    model: GameModel,
    types: Vec<TypeRow>,
    methods_by_va: HashMap<u64, Vec<MethodRec>>,
    features: HashMap<u64, Features>,
    exports: HashMap<u32, String>,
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
                string_vas.insert(
                    pe.image_base() + (usize::try_from(section.virtual_address)? + at + pos) as u64,
                );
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
        other => Err(format!("{image_name} 代码生成模块候选数 {}", other.len()).into()),
    }
}

fn method_va(pe: &PeImage, module: u64, token: u32) -> Result<u64, BoxError> {
    let rid = u64::from(token & 0x00FF_FFFF);
    if rid == 0 {
        return Ok(0);
    }
    let pointers = pe.u64_at_va(module + 16, "Il2CppCodeGenModule pointers")?;
    Ok(pe.u64_at_va(pointers + 8 * (rid - 1), "方法指针")?)
}

fn method_sig(rec_ret: &str, ty: &str, name: &str, params: &[String], is_static: bool) -> String {
    let stat = if is_static { "static " } else { "" };
    format!("{stat}{rec_ret} {ty}::{name}({})", params.join(", "))
}

fn decode_code(
    ctx_pe: &PeImage,
    _functions: &[RuntimeFunction],
    va: u64,
    known_vas: &std::collections::HashSet<u64>,
) -> Result<(Vec<Instruction>, u64), BoxError> {
    // 从方法入口做基本块递归遍历：避免线性扫描遇到函数内数据/对齐后失步，也避免首 ret 截断尾部 else。
    const WINDOW: u64 = 0x4000;
    let rva = ctx_pe.va_to_rva(va)?;
    let code = ctx_pe.read_rva(rva, WINDOW, "代码")?;
    let mut worklist = std::collections::VecDeque::from([va]);
    let mut visited_blocks = std::collections::HashSet::new();
    let mut ins_map = std::collections::BTreeMap::new();
    while let Some(start_ip) = worklist.pop_front() {
        if !(va..va + WINDOW).contains(&start_ip) || !visited_blocks.insert(start_ip) {
            continue;
        }
        if ins_map.len() >= MAX_INSNS {
            break;
        }
        let off = usize::try_from(start_ip - va)?;
        if off >= code.len() {
            continue;
        }
        let mut dec = Decoder::with_ip(64, &code[off..], start_ip, DecoderOptions::NONE);
        while dec.can_decode() && ins_map.len() < MAX_INSNS {
            let mut ins = Instruction::default();
            dec.decode_out(&mut ins);
            if ins.is_invalid() || ins.mnemonic() == Mnemonic::Int3 {
                break;
            }
            if ins_map.contains_key(&ins.ip()) {
                break;
            }
            let mnem = ins.mnemonic();
            ins_map.insert(ins.ip(), ins);
            if mnem == Mnemonic::Ret {
                break;
            }
            if mnem == Mnemonic::Jmp {
                if matches!(
                    ins.op0_kind(),
                    OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16
                ) {
                    let t = ins.near_branch_target();
                    if (va..va + WINDOW).contains(&t) && !known_vas.contains(&t) {
                        worklist.push_back(t);
                    }
                }
                break;
            }
            if format!("{mnem:?}").starts_with('J')
                && matches!(
                    ins.op0_kind(),
                    OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16
                )
            {
                let t = ins.near_branch_target();
                if (va..va + WINDOW).contains(&t) {
                    worklist.push_back(t);
                }
            }
        }
    }
    let end = ins_map
        .keys()
        .next_back()
        .copied()
        .unwrap_or(va)
        .saturating_sub(va);
    Ok((ins_map.into_values().collect(), end))
}

fn describe_usage(model: &GameModel, value: u64) -> Option<(u64, String)> {
    if value & 1 == 0 || value >> 32 != 0 {
        return None;
    }
    let usage = value >> 29;
    let index32 = u32::try_from((value & 0x1FFF_FFFF) >> 1).ok()?;
    let md = model.metadata();
    let text = match usage {
        USAGE_TYPE_INFO | USAGE_IL2CPP_TYPE => model.type_name_by_index(index32).ok()?,
        USAGE_METHOD_DEF => {
            let m = md.method(index32).ok()?;
            let ty = m.declaring_type?;
            let tname = md.type_full_name(ty).ok()?;
            let name = md.string(m.name_index).ok()?;
            format!("{tname}::{name}")
        }
        USAGE_STRING_LITERAL => format!("literal#{index32}"),
        _ => return None,
    };
    Some((usage, text))
}

fn is_stack(reg: Register) -> bool {
    matches!(reg, Register::RSP | Register::RBP | Register::None)
}

fn analyze_insns(ctx_pe: &PeImage, model: &GameModel, insns: &[Instruction]) -> Features {
    let mut f = Features::default();
    for ins in insns {
        if ins.is_ip_rel_memory_operand() {
            let target = ins.ip_rel_memory_address();
            if let Ok(value) = ctx_pe.u64_at_va(target, "引用槽")
                && let Some((usage, text)) = describe_usage(model, value)
            {
                if usage == USAGE_STRING_LITERAL {
                    let idx = text
                        .trim_start_matches("literal#")
                        .parse::<u32>()
                        .unwrap_or(0);
                    let len = model
                        .metadata()
                        .string_literal(idx)
                        .map(|s| s.chars().count())
                        .unwrap_or(0);
                    f.strings.push((u64::from(idx), len));
                } else if usage == USAGE_METHOD_DEF {
                    f.method_refs.insert(text);
                } else {
                    f.types.insert(text);
                }
            }
        }
        if matches!(ins.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && ins.op0_kind() == OpKind::NearBranch64
        {
            f.calls.insert(ins.near_branch_target());
        }
        let base = ins.memory_base();
        if !is_stack(base) && !ins.is_ip_rel_memory_operand() {
            let disp = ins.memory_displacement64() as i64;
            if disp > 0 {
                f.disps.insert(disp);
                if ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_size() == MemorySize::UInt8
                {
                    f.store8.insert(disp);
                }
            }
        }
    }
    f
}

fn build_cache(install: &GameInstall, model: &GameModel) -> Result<CacheFile, BoxError> {
    let md = model.metadata();
    let mut types = Vec::new();
    for i in 0..model.type_count() {
        let ti = model.type_info(i)?;
        if ti.image.as_deref() == Some(IMAGE_MAIN) {
            types.push(TypeRow {
                index: ti.index,
                name: ti.name,
                full_name: ti.full_name,
                parent: ti.parent,
                is_enum: ti.is_enum,
            });
        }
    }
    let mut methods_by_va: HashMap<u64, Vec<MethodRec>> = HashMap::new();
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
        let mut count = 0u64;
        for t in start..start + image.type_count {
            count += u64::try_from(md.method_range(t)?.len())?;
        }
        let module = find_codegen_module(model.pe(), image_name, count)?;
        for t in start..start + image.type_count {
            for m in model.methods(t)? {
                let va = method_va(model.pe(), module, m.token)?;
                if va == 0 {
                    continue;
                }
                let params: Vec<String> =
                    m.parameters.iter().map(|p| p.type_name.clone()).collect();
                let full_ty = md.type_full_name(t).unwrap_or_else(|_| m.name.clone());
                let label = method_sig(&m.return_type, &full_ty, &m.name, &params, m.is_static);
                methods_by_va.entry(va).or_default().push(MethodRec {
                    type_index: t,
                    type_name: full_ty,
                    name: m.name,
                    label,
                    ret: m.return_type,
                    params,
                    is_static: m.is_static,
                    token: m.token,
                    va,
                    code_len: 0,
                });
            }
        }
    }
    let functions = model.pe().runtime_functions()?;
    let mut features = HashMap::new();
    let type_set: std::collections::HashSet<u32> = types.iter().map(|t| t.index).collect();
    let vlist: Vec<u64> = methods_by_va
        .iter()
        .filter(|(_, l)| l.iter().any(|m| type_set.contains(&m.type_index)))
        .map(|(va, _)| *va)
        .collect();
    let known_vas: std::collections::HashSet<u64> = methods_by_va.keys().copied().collect();
    for va in vlist {
        if let Ok((insns, len)) = decode_code(model.pe(), &functions, va, &known_vas) {
            let real_len = insns
                .last()
                .map(|i| {
                    i.next_ip()
                        - (model.pe().image_base()
                            + u64::from(model.pe().va_to_rva(va).unwrap_or(0)))
                })
                .unwrap_or(len);
            for m in methods_by_va.get_mut(&va).into_iter().flatten() {
                m.code_len = real_len;
            }
            features.insert(va, analyze_insns(model.pe(), model, &insns));
        }
    }
    let meta = std::fs::metadata(&install.game_assembly)?;
    let mtime = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    Ok(CacheFile {
        assembly_size: meta.len(),
        assembly_mtime: mtime,
        types,
        methods_by_va,
        features,
    })
}

fn va_labels(ctx: &Ctx, va: u64) -> String {
    match ctx.methods_by_va.get(&va) {
        Some(list) if !list.is_empty() => {
            let first = &list[0].label;
            if list.len() > 1 {
                format!("{first} (+{} ICF别名)", list.len() - 1)
            } else {
                first.clone()
            }
        }
        _ => ctx
            .exports
            .get(&ctx.model.pe().va_to_rva(va).unwrap_or(0))
            .map(|n| format!("导出 {n}"))
            .unwrap_or_else(|| format!("VA 0x{va:X}")),
    }
}

fn parse_param_filter(s: &str) -> Vec<String> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split(',').map(|x| x.trim().to_owned()).collect()
    }
}

fn method_matches(m: &MethodRec, args: &Args) -> bool {
    if let Some(decl) = args.one("decl") {
        let full_ok = resolve_type_simple_name(m, decl);
        if !full_ok {
            return false;
        }
    }
    if let Some(ds) = args.one("decl-substr")
        && !m.type_name.contains(ds)
    {
        return false;
    }
    if let Some(ret) = args.one("ret")
        && m.ret != ret
    {
        return false;
    }
    if let Some(p) = args.one("params") {
        if m.params != parse_param_filter(p) {
            return false;
        }
    } else if let Some(n) = args.one("nparams") {
        let want: usize = n.parse().unwrap_or(usize::MAX);
        if m.params.len() != want {
            return false;
        }
    }
    match args.one("static").unwrap_or("any") {
        "true" if !m.is_static => return false,
        "false" if m.is_static => return false,
        _ => {}
    }
    if let Some(ms) = args.one("name-substr")
        && !m.name.contains(ms)
    {
        return false;
    }
    true
}

fn resolve_type_simple_name(m: &MethodRec, decl: &str) -> bool {
    m.type_name == decl || m.type_name.ends_with(&format!(".{decl}"))
}

fn find_types_matching<'a>(ctx: &'a Ctx, sel: &str) -> Vec<&'a TypeRow> {
    let mut out: Vec<&TypeRow> = ctx
        .types
        .iter()
        .filter(|t| {
            t.full_name == sel || t.name == sel || t.full_name.ends_with(&format!(".{sel}"))
        })
        .collect();
    if out.is_empty() {
        out = ctx
            .types
            .iter()
            .filter(|t| t.full_name.contains(sel))
            .collect();
    }
    out.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    out
}

fn run_static(args: &Args) -> Result<(), BoxError> {
    let install = GameInstall::locate(args.game.as_deref())?;
    let model = GameModel::load(&install)?;
    let meta = std::fs::metadata(&install.game_assembly)?;
    let mtime = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let cache_path = args
        .cache
        .clone()
        .unwrap_or_else(|| PathBuf::from("target/m13-index.json"));
    let loaded = if cache_path.exists() {
        let data = std::fs::read(&cache_path)?;
        serde_json::from_slice::<CacheFile>(&data)
            .ok()
            .and_then(|c| (c.assembly_size == meta.len() && c.assembly_mtime == mtime).then_some(c))
    } else {
        None
    };
    let cache = match loaded {
        Some(c) => c,
        None => {
            let c = build_cache(&install, &model)?;
            if let Some(parent) = cache_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&cache_path, serde_json::to_vec(&c)?)?;
            c
        }
    };
    let exports: HashMap<u32, String> = model
        .pe()
        .exports()?
        .into_iter()
        .filter_map(|e| Some((e.rva, e.name?)))
        .collect();
    let ctx = Ctx {
        model,
        types: cache.types,
        methods_by_va: cache.methods_by_va,
        features: cache.features,
        exports,
    };

    let main_module = find_codegen_module(
        ctx.model.pe(),
        IMAGE_MAIN,
        assembly_main_method_count(&ctx.model)?,
    )?;

    match args.command.as_str() {
        "types" => {
            let filter = args.one("filter").unwrap_or("");
            let filters: Vec<&str> = filter.split(',').filter(|s| !s.is_empty()).collect();
            for t in &ctx.types {
                if filters.is_empty() || filters.iter().any(|f| t.full_name.contains(f)) {
                    let nf = ctx.model.fields(t.index)?.len();
                    let nm = ctx.model.methods(t.index)?.len();
                    println!(
                        "{} (index={} parent={} fields={nf} methods={nm})",
                        t.full_name,
                        t.index,
                        t.parent.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        "type" => {
            let name = args.one("name").ok_or("--name 必填")?;
            let found = find_types_matching(&ctx, name);
            for t in &found {
                println!(
                    "\n== {} (index={} parent={}) ==",
                    t.full_name,
                    t.index,
                    t.parent.as_deref().unwrap_or("-")
                );
                for f in ctx.model.fields(t.index)? {
                    println!(
                        "  field {} : {} static={} const={} offset={:?}",
                        f.name, f.type_name, f.is_static, f.is_const, f.offset
                    );
                }
                let methods = ctx.model.methods(t.index)?;
                for (ord, m) in methods.iter().enumerate() {
                    let params: Vec<String> =
                        m.parameters.iter().map(|p| p.type_name.clone()).collect();
                    let va = method_va(ctx.model.pe(), main_module, m.token).unwrap_or(0);
                    println!(
                        "  [{ord}] {} (token=0x{:08X}, va=0x{:X})",
                        method_sig(&m.return_type, &t.full_name, &m.name, &params, m.is_static),
                        m.token,
                        va
                    );
                }
            }
            if found.is_empty() {
                println!("未找到类型 {name}");
            }
        }
        "enum" => {
            let name = args.one("name").ok_or("--name 必填")?;
            for t in find_types_matching(&ctx, name) {
                if t.is_enum {
                    println!("== {} ==", t.full_name);
                    for c in ctx.model.enum_constants(t.index)? {
                        println!("  {} = {}", c.name, c.value);
                    }
                }
            }
        }
        "find" => {
            let mut matched = 0usize;
            let mut keys: Vec<u64> = ctx.features.keys().copied().collect();
            keys.sort();
            for va in keys {
                let Some(recs) = ctx.methods_by_va.get(&va) else {
                    continue;
                };
                let f = &ctx.features[&va];
                let callee_texts: BTreeSet<String> = f
                    .calls
                    .iter()
                    .map(|c| va_labels(&ctx, *c))
                    .chain(f.method_refs.iter().cloned())
                    .collect();
                let ok_rec = recs.iter().any(|m| {
                    if !method_matches(m, args) {
                        return false;
                    }
                    if let Some(lim) = args.one("max-len")
                        && m.code_len > lim.parse::<u64>().unwrap_or(u64::MAX)
                    {
                        return false;
                    }
                    for c in args.all("call") {
                        if !callee_texts.iter().any(|t| t.contains(c)) {
                            return false;
                        }
                    }
                    for c in args.all("not-call") {
                        if callee_texts.iter().any(|t| t.contains(c)) {
                            return false;
                        }
                    }
                    for tr in args.all("type-ref") {
                        if !f.types.iter().any(|t| t.contains(tr)) {
                            return false;
                        }
                    }
                    if let Some(d) = args.one("disp") {
                        let want: i64 = d.parse().unwrap_or(i64::MIN);
                        if !f.disps.contains(&want) {
                            return false;
                        }
                    }
                    if let Some(d) = args.one("store8") {
                        let want: i64 = d.parse().unwrap_or(i64::MIN);
                        if !f.store8.contains(&want) {
                            return false;
                        }
                    }
                    true
                });
                if ok_rec {
                    matched += 1;
                    for m in recs.iter().filter(|m| method_matches(m, args)) {
                        println!("\n0x{va:X} code_len={} {}", m.code_len, m.label);
                    }
                    let callees: Vec<String> = f
                        .calls
                        .iter()
                        .map(|c| va_labels(&ctx, *c))
                        .take(16)
                        .collect();
                    println!("  调用: {}", callees.join(" | "));
                    if !f.strings.is_empty() {
                        println!("  字面量(索引,字符数): {:?}", f.strings);
                    }
                    if !f.disps.is_empty() {
                        println!("  位移: {:?}", f.disps.iter().take(32).collect::<Vec<_>>());
                    }
                }
            }
            println!("\n共匹配 {matched} 个方法地址");
        }
        "disasm" => {
            let ty_sel = args.one("type").ok_or("--type 必填")?;
            let method_sel = args.one("method").unwrap_or("all");
            let method_sels: Vec<&str> = method_sel.split(',').map(str::trim).collect();
            let tys = find_types_matching(&ctx, ty_sel);
            let pe = ctx.model.pe();
            let functions = pe.runtime_functions()?;
            let known_vas: std::collections::HashSet<u64> =
                ctx.methods_by_va.keys().copied().collect();
            for t in tys {
                let mut recs_in_type: Vec<MethodRec> = ctx
                    .methods_by_va
                    .values()
                    .flatten()
                    .filter(|m| m.type_index == t.index)
                    .filter(|m| {
                        method_sels
                            .iter()
                            .any(|s| *s == "all" || m.name == *s || m.name.contains(s))
                            && method_matches(m, args)
                    })
                    .cloned()
                    .collect();
                recs_in_type.sort_by(|a, b| (a.va, &a.label).cmp(&(b.va, &b.label)));
                let mut seen = BTreeSet::new();
                for m in recs_in_type {
                    if !seen.insert(m.va) {
                        continue;
                    }
                    let fields = ctx.model.fields(t.index)?;
                    println!("\n== 0x{:X} {} ==", m.va, m.label);
                    let (insns, _) = decode_code(pe, &functions, m.va, &known_vas)?;
                    let mut prev_end = 0u64;
                    for ins in &insns {
                        if prev_end != 0 && ins.ip().saturating_sub(prev_end) > 4 {
                            println!("  ---- 间隙至 {:X} ----", ins.ip());
                        }
                        prev_end = ins.next_ip();
                        let mut note = String::new();
                        if ins.is_ip_rel_memory_operand() {
                            let target = ins.ip_rel_memory_address();
                            if let Ok(value) = pe.u64_at_va(target, "引用槽")
                                && let Some((usage, text)) = describe_usage(&ctx.model, value)
                            {
                                if usage == USAGE_STRING_LITERAL && !args.flag("show-strings") {
                                    note = format!("  ; 字面量 {text}（原文略）");
                                } else {
                                    note = format!("  ; {text}");
                                }
                            }
                        }
                        if matches!(ins.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                            && ins.op0_kind() == OpKind::NearBranch64
                        {
                            note = format!("  ; → {}", va_labels(&ctx, ins.near_branch_target()));
                        }
                        let base = ins.memory_base();
                        if !is_stack(base) && !ins.is_ip_rel_memory_operand() {
                            let disp = ins.memory_displacement64() as i64;
                            let cand: Vec<String> = fields
                                .iter()
                                .filter(|f| {
                                    !f.is_static && i64::from(f.offset.unwrap_or(-1)) == disp
                                })
                                .map(|f| format!("{}:{}", f.name, f.type_name))
                                .collect();
                            note.push_str(&format!("  ; disp={disp}"));
                            if !cand.is_empty() {
                                note.push_str(&format!(" 本类字段[{}]", cand.join(",")));
                            }
                        }
                        println!("  {:X}  {}{}", ins.ip(), ins, note);
                    }
                }
            }
        }
        "callers" => {
            let mut target_vas: BTreeSet<u64> = BTreeSet::new();
            for v in args.all("va") {
                for part in v.split(',') {
                    target_vas.insert(u64::from_str_radix(part.trim_start_matches("0x"), 16)?);
                }
            }
            if let (Some(tt), Some(tm)) = (args.one("target-type"), args.one("target-method")) {
                for t in find_types_matching(&ctx, tt) {
                    for m in ctx.model.methods(t.index)? {
                        if m.name == tm || tm == "all" {
                            let va = method_va(ctx.model.pe(), main_module, m.token)?;
                            if va != 0 {
                                target_vas.insert(va);
                            }
                        }
                    }
                }
            }
            println!("目标方法地址 {} 个", target_vas.len());
            let mut keys: Vec<u64> = ctx.features.keys().copied().collect();
            keys.sort();
            for va in keys {
                let f = &ctx.features[&va];
                let direct: Vec<u64> = f.calls.intersection(&target_vas).copied().collect();
                let label_hit = ctx
                    .methods_by_va
                    .get(&va)
                    .map(|l| l.iter().any(|m| m.token != 0))
                    .unwrap_or(false);
                let _ = label_hit;
                if !direct.is_empty() {
                    let labels: Vec<&str> = ctx
                        .methods_by_va
                        .get(&va)
                        .map_or(Vec::new(), |l| l.iter().map(|m| m.label.as_str()).collect());
                    println!("0x{va:X} {} -> {:?}", labels.first().unwrap_or(&""), direct);
                }
            }
        }
        other => return Err(format!("未知静态子命令 {other}").into()),
    }
    Ok(())
}

fn assembly_main_method_count(model: &GameModel) -> Result<u64, BoxError> {
    let md = model.metadata();
    let image = md
        .images()
        .iter()
        .find(|i| md.string(i.name_index).ok() == Some(IMAGE_MAIN))
        .ok_or("缺 Assembly-CSharp 镜像")?;
    let start = image.type_start.ok_or("镜像无 type_start")?;
    let mut count = 0u64;
    for t in start..start + image.type_count {
        count += u64::try_from(md.method_range(t)?.len())?;
    }
    Ok(count)
}

fn run_live(args: &Args) -> Result<(), BoxError> {
    use deskrawl_game::il2cpp::{read_class, type_info_slots_for};
    use deskrawl_game::process::{GameProcess, read_bytes, read_u32, read_u64};

    let mut conn = GameConnection::connect(args.game.as_deref(), args.pid)?;
    println!("pid={}", conn.pid());
    match conn.save_state() {
        Ok(s) => println!("save_state: {:?}", s),
        Err(e) => println!("save_state 失败: {e}"),
    }
    match conn.game_state() {
        Ok(st) => println!("game_state: {:?}", st),
        Err(e) => println!("game_state 失败: {e}"),
    }

    // 额外只读实测：GameManager.HorseCarriage 上各 List<LootDrop> 的独立长度。
    let pid = conn.pid();
    let install = GameInstall::locate(args.game.as_deref())?;
    let model = GameModel::load(&install)?;
    let process = GameProcess::open(pid)?;
    let base = conn.game_assembly_base();
    let offsets = *conn.runtime().offsets();
    let gm_idx = *model
        .metadata()
        .find_types("", "GameManager")?
        .first()
        .ok_or("无 GameManager")?;
    let hc_idx = *model
        .metadata()
        .find_types("", "HorseCarriage")?
        .first()
        .ok_or("无 HorseCarriage")?;
    let slots = type_info_slots_for(model.pe(), &model, &[gm_idx, hc_idx])?;
    let runtime_class_for = |idx: u32| -> Result<deskrawl_game::il2cpp::RuntimeClass, BoxError> {
        let full_name = model.type_info(idx)?.full_name;
        // 优先从静态无参自返回 getter 代码的首个 RIP 相对 mov 槽读运行时 Il2CppClass*。
        for m in model.methods(idx)? {
            if !m.is_static || !m.parameters.is_empty() || m.return_type != full_name {
                continue;
            }
            let module =
                find_codegen_module(model.pe(), IMAGE_MAIN, assembly_main_method_count(&model)?)?;
            let fva = method_va(model.pe(), module, m.token)?;
            if fva == 0 {
                continue;
            }
            let live_va = base + (fva - model.pe().image_base());
            let code = read_bytes(&process, live_va, 96)?;
            let mut dec = Decoder::with_ip(64, &code, live_va, DecoderOptions::NONE);
            while dec.can_decode() {
                let ins = dec.decode();
                if ins.mnemonic() == Mnemonic::Ret {
                    break;
                }
                if ins.mnemonic() == Mnemonic::Mov && ins.is_ip_rel_memory_operand() {
                    let slot = ins.ip_rel_memory_address();
                    let class_ptr = read_u64(&process, slot)?;
                    if class_ptr != 0
                        && let Ok(c) = read_class(&process, &offsets, class_ptr)
                        && c.token == model.type_info(idx)?.token
                    {
                        return Ok(c);
                    }
                }
            }
        }
        // 回退：TypeInfo 引用槽。
        for rva in slots.get(&idx).into_iter().flatten() {
            let v = read_u64(&process, base + u64::from(*rva))?;
            if v != 0
                && let Ok(c) = read_class(&process, &offsets, v)
                && c.token == model.type_info(idx)?.token
            {
                return Ok(c);
            }
        }
        Err(format!("idx={idx} 未能只读定位运行时类").into())
    };
    let gm_cls = runtime_class_for(gm_idx)?;
    let gm_meta = model.fields(gm_idx)?;
    let gm_singleton_field = gm_meta
        .iter()
        .find(|f| f.is_static && !f.is_const && f.type_name == "GameManager")
        .ok_or("无 GameManager 静态自类型字段")?;
    let gm_static_off = gm_cls
        .field(&gm_singleton_field.name)
        .map(|f| f.offset)
        .unwrap_or(gm_singleton_field.offset.unwrap_or(0)) as u64;
    let gm_obj = read_u64(&process, gm_cls.static_fields + gm_static_off)?;
    println!(
        "GameManager 单例非空={}（静态区 0x{:X}）",
        gm_obj != 0,
        gm_cls.static_fields
    );
    if gm_obj == 0 {
        return Ok(());
    }
    let hc_ref_field = gm_meta
        .iter()
        .find(|f| !f.is_static && f.name == "HorseCarriage" && f.type_name == "HorseCarriage")
        .ok_or("无 HorseCarriage 字段")?;
    let hc_off = gm_cls
        .field(&hc_ref_field.name)
        .map(|f| f.offset)
        .unwrap_or(hc_ref_field.offset.unwrap_or(0)) as u64;
    let hc_obj = read_u64(&process, gm_obj + hc_off)?;
    println!(
        "HorseCarriage 引用非空={}（对象偏移 {hc_off}）",
        hc_obj != 0
    );
    if hc_obj == 0 {
        return Ok(());
    }
    let hc_cls = read_class(
        &process,
        &offsets,
        read_u64(&process, hc_obj + offsets.object_class)?,
    )?;
    let hc_meta = model.fields(hc_idx)?;
    let cap_f = hc_meta
        .iter()
        .find(|f| f.name == "Capacity")
        .ok_or("无 Capacity")?;
    let cap_off = hc_cls
        .field(&cap_f.name)
        .map(|f| f.offset)
        .unwrap_or(cap_f.offset.unwrap_or(0)) as u64;
    let cap = read_u32(&process, hc_obj + cap_off)? as i32;
    println!("HorseCarriage.Capacity={cap} (offset={cap_off})");
    for f in &hc_meta {
        if f.is_static || f.type_name != "System.Collections.Generic.List<LootDrop>" {
            continue;
        }
        let foff = hc_cls
            .field(&f.name)
            .map(|x| x.offset)
            .unwrap_or(f.offset.unwrap_or(0)) as u64;
        let lobj = read_u64(&process, hc_obj + foff)?;
        if lobj == 0 {
            println!("  列表字段 offset={foff} 指针为空");
            continue;
        }
        let lcls = read_class(
            &process,
            &offsets,
            read_u64(&process, lobj + offsets.object_class)?,
        )?;
        let size_off = lcls.field("_size").ok_or("List 缺 _size")?.offset as u64;
        let items_off = lcls
            .field("_items")
            .or_else(|| lcls.field("items"))
            .ok_or("List 缺 _items")?
            .offset as u64;
        let ver_off = lcls.field("_version").ok_or("List 缺 _version")?.offset as u64;
        let sz = read_u32(&process, lobj + size_off)?;
        let ver = read_u32(&process, lobj + ver_off)?;
        let arr = read_u64(&process, lobj + items_off)?;
        let alen = if arr == 0 {
            0
        } else {
            read_u32(&process, arr + offsets.array_length)?
        };
        println!(
            "  List<LootDrop> 字段 offset={foff} (_size@+{size_off}) count={sz} items_len={alen} version={ver}"
        );
    }
    // 顺带核对地面掉落列表 _size
    let gm_ground_f = gm_meta
        .iter()
        .filter(|f| !f.is_static && f.type_name == "System.Collections.Generic.List<LootDrop>")
        .collect::<Vec<_>>();
    for f in gm_ground_f {
        let foff = gm_cls
            .field(&f.name)
            .map(|x| x.offset)
            .unwrap_or(f.offset.unwrap_or(0)) as u64;
        let lobj = read_u64(&process, gm_obj + foff)?;
        let sz = if lobj == 0 {
            0
        } else {
            let lcls = read_class(
                &process,
                &offsets,
                read_u64(&process, lobj + offsets.object_class)?,
            )?;
            let so = lcls.field("_size").ok_or("List 缺 _size")?.offset as u64;
            read_u32(&process, lobj + so)?
        };
        println!("  GameManager List<LootDrop> offset={foff} count={sz}");
    }
    // 核对地图资产名对协议白名单 ^[A-Za-z0-9_-]{1,64}$ 的适配（只输出统计，不打印地图名）。
    let gam_idx = *model
        .metadata()
        .find_types("", "GameAreaManager")?
        .first()
        .ok_or("无 GameAreaManager")?;
    let gam_cls = runtime_class_for(gam_idx)?;
    let gam_meta = model.fields(gam_idx)?;
    let arr_f = gam_meta
        .iter()
        .find(|f| !f.is_static && f.type_name == "MapData[]")
        .ok_or("无 MapData[] 字段")?;
    let arr_off = gam_cls
        .field(&arr_f.name)
        .map(|x| x.offset)
        .unwrap_or(arr_f.offset.unwrap_or(0)) as u64;
    let gam_singleton = gam_meta
        .iter()
        .find(|f| f.is_static && f.type_name == "GameAreaManager")
        .ok_or("无 GameAreaManager 单例字段")?;
    let gs_off = gam_cls
        .field(&gam_singleton.name)
        .map(|x| x.offset)
        .unwrap_or(gam_singleton.offset.unwrap_or(0)) as u64;
    let gam_obj = read_u64(&process, gam_cls.static_fields + gs_off)?;
    if gam_obj != 0 {
        let maps_arr = read_u64(&process, gam_obj + arr_off)?;
        if maps_arr != 0 {
            let n = (read_u32(&process, maps_arr + offsets.array_length)? as usize).min(256);
            let mut mp_list = Vec::new();
            for i in 0..n {
                let mp = read_u64(&process, maps_arr + offsets.array_data + (i as u64) * 8)?;
                if mp != 0 {
                    mp_list.push(mp);
                }
            }
            // 由 UnityEngine.Object 父类字段表取 m_CachedPtr，再在原生对象前部扫描唯一满足全部资产
            // SSO 短字符串（末字节存 31-长度、正文 NUL 结尾）的候选起点，不硬编码原生结构偏移。
            let first_cls = read_class(
                &process,
                &offsets,
                read_u64(&process, mp_list[0] + offsets.object_class)?,
            )?;
            let mut cur = first_cls.parent;
            let mut native_off_opt = None;
            for _ in 0..16 {
                if cur == 0 {
                    break;
                }
                let pc = read_class(&process, &offsets, cur)?;
                if pc.namespace == "UnityEngine" && pc.name == "Object" {
                    native_off_opt = pc.field("m_CachedPtr").map(|x| x.offset as u64);
                    break;
                }
                cur = pc.parent;
            }
            let native_off = native_off_opt.ok_or("未找到 m_CachedPtr 字段")?;
            let natives: Vec<u64> = mp_list
                .iter()
                .map(|mp| read_u64(&process, mp + native_off))
                .collect::<Result<Vec<_>, _>>()?;
            let natives: Vec<u64> = natives.into_iter().filter(|p| *p != 0).collect();
            let mut best: Option<(u64, usize)> = None;
            for cand in (0x10u64..0x80).step_by(1) {
                let mut hits = 0usize;
                for nat in &natives {
                    let buf = read_bytes(&process, nat + cand, 32)?;
                    let tail = buf[31] as usize;
                    if tail > 31 || buf[31 - tail] != 0 {
                        continue;
                    }
                    let len = 31 - tail;
                    if (1..=64).contains(&len)
                        && buf[..len]
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                    {
                        hits += 1;
                    }
                }
                if best.map(|(_, h)| hits > h).unwrap_or(true) {
                    best = Some((cand, hits));
                }
            }
            let (name_off, _) = best.ok_or("原生名称偏移扫描失败")?;
            let mut valid_sso = 0usize;
            let mut whitelist_ok = 0usize;
            let mut max_len = 0usize;
            for nat in &natives {
                let buf = read_bytes(&process, nat + name_off, 32)?;
                let tail = buf[31] as usize;
                if tail > 31 || buf[31 - tail] != 0 {
                    continue;
                }
                let len = 31 - tail;
                valid_sso += 1;
                max_len = max_len.max(len);
                if (1..=64).contains(&len)
                    && buf[..len]
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                {
                    whitelist_ok += 1;
                }
            }
            println!(
                "地图资产名核对：原生名偏移={name_off} 非空原生对象={} SSO有效={valid_sso} 符合白名单={whitelist_ok} 最大长度={max_len}",
                natives.len()
            );
        }
    }

    // MythicCompletionUI 单例、静态显示布尔与 Panel 字段只读实测。
    let mc_idx = *model
        .metadata()
        .find_types("", "MythicCompletionUI")?
        .first()
        .ok_or("无 MythicCompletionUI")?;
    let mc_cls = runtime_class_for(mc_idx)?;
    let mc_meta = model.fields(mc_idx)?;
    if let Some(qus) = mc_meta
        .iter()
        .find(|f| f.is_static && !f.is_const && f.type_name == "System.Boolean")
    {
        let bo = mc_cls
            .field(&qus.name)
            .map(|x| x.offset)
            .unwrap_or(qus.offset.unwrap_or(8)) as u64;
        let val = read_bytes(&process, mc_cls.static_fields + bo, 1)?[0];
        println!("MythicCompletionUI 唯一静态非 const Boolean 字段偏移={bo} 当前值={val}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let res = if args.command == "live" {
        run_live(&args)
    } else {
        run_static(&args)
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}
