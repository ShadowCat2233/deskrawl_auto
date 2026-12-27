//! M14 合成、神秘商人/成长与交易所预研探针（纯只读，不写游戏内存、不调用游戏函数）。
//!
//! ```text
//! cargo run -p deskrawl-game --example m14_probe -- [--game <游戏目录>] types <kw1,kw2,...>
//! cargo run -p deskrawl-game --example m14_probe -- [--game <游戏目录>] detail <type_substr>
//! cargo run -p deskrawl-game --example m14_probe -- [--game <游戏目录>] enum <type_substr>
//! ```
//!
//! 输出中的游戏文本只打印到控制台，不写入文件。

use std::path::PathBuf;
use std::process::ExitCode;

use std::collections::BTreeSet;

use deskrawl_game::{GameInstall, GameModel};
use iced_x86::{Decoder, DecoderOptions, OpKind};

fn find_codegen_module(
    pe: &deskrawl_game::pe::PeImage,
    image_name: &str,
    method_count: u64,
) -> Result<u64, BoxError> {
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

type BoxError = Box<dyn std::error::Error>;

fn fmt_operand(ins: &iced_x86::Instruction, i: u32) -> String {
    match ins.op_kind(i) {
        OpKind::Register => format!("{:?}", ins.op_register(i)).to_lowercase(),
        OpKind::Immediate8 => format!("{:#x}", ins.immediate8()),
        OpKind::Immediate8to16 => format!("{:#x}", { ins.immediate8to16() }),
        OpKind::Immediate8to32 => format!("{:#x}", { ins.immediate8to32() }),
        OpKind::Immediate8to64 => format!("{:#x}", ins.immediate8to64()),
        OpKind::Immediate32 => format!("{:#x}", ins.immediate32()),
        OpKind::Immediate32to64 => format!("{:#x}", ins.immediate32to64()),
        OpKind::Immediate64 => format!("{:#x}", ins.immediate64()),
        OpKind::NearBranch64 => format!("{:#x}", ins.near_branch_target()),
        OpKind::NearBranch32 => format!("{:#x}", ins.near_branch32()),
        OpKind::NearBranch16 => format!("{:#x}", ins.near_branch16()),
        OpKind::Memory => {
            let base = ins.memory_base();
            let idx = ins.memory_index();
            let mut s = String::new();
            if base != iced_x86::Register::None {
                s.push_str(&format!("{:?}", base).to_lowercase());
            }
            if idx != iced_x86::Register::None {
                if !s.is_empty() {
                    s.push('+');
                }
                s.push_str(
                    &format!("{:?}*{}", ins.memory_index(), ins.memory_index_scale())
                        .to_lowercase(),
                );
            }
            let disp = ins.memory_displacement64();
            if disp != 0 || s.is_empty() {
                if base == iced_x86::Register::RIP {
                    return format!("[{:#x}]", ins.ip_rel_memory_address());
                } else {
                    s.push_str(&format!("+{disp:#x}"));
                }
            }
            format!("[{s}]")
        }
        other => format!("{:?}", other),
    }
}

fn read_ascii(pe: &deskrawl_game::pe::PeImage, va: u64, max: usize) -> Option<String> {
    let bytes = pe.read_va(va, max as u64, "ascii").ok()?;
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    if slice.len() < 4 || !slice.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return None;
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn read_il2cpp_str(pe: &deskrawl_game::pe::PeImage, obj: u64) -> Option<String> {
    if !(0x180000000..0x190000000).contains(&obj) {
        return None;
    }
    let len = pe.u32_at_va(obj + 16, "strlen").ok()? as usize;
    if len == 0 || len > 160 {
        return None;
    }
    let raw = pe.read_va(obj + 20, (len * 2) as u64, "strdata").ok()?;
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let s: String = char::decode_utf16(units)
        .map(|r| r.ok())
        .collect::<Option<_>>()?;
    if !s.chars().all(|c| !c.is_control() || c == '\n') {
        return None;
    }
    Some(s)
}

fn build_symbols(model: &GameModel) -> std::collections::HashMap<u64, String> {
    let mut out = std::collections::HashMap::new();
    let md = model.metadata();
    for img in md.images() {
        let Ok(iname) = md.string(img.name_index) else {
            continue;
        };
        if iname != "Assembly-CSharp.dll" && iname != "mscorlib.dll" {
            continue;
        }
        let Some(start) = img.type_start else {
            continue;
        };
        let mut count = 0u64;
        for t in start..start + img.type_count {
            count += md.method_range(t).map(|r| r.len() as u64).unwrap_or(0);
        }
        let Ok(module) = find_codegen_module(model.pe(), iname, count) else {
            continue;
        };
        let Ok(ptrs) = model.pe().u64_at_va(module + 16, "ptrs") else {
            continue;
        };
        for t in start..start + img.type_count {
            let Ok(full) = md.type_full_name(t) else {
                continue;
            };
            for g in md.method_range(t).into_iter().flatten() {
                let Ok(mdef) = md.method(g) else { continue };
                let Ok(mname) = md.string(mdef.name_index) else {
                    continue;
                };
                let rid = u64::from(mdef.token & 0x00FF_FFFF);
                if let Ok(va) = model.pe().u64_at_va(ptrs + 8 * (rid - 1), "va")
                    && va != 0
                {
                    out.entry(va).or_insert_with(|| format!("{full}::{mname}"));
                }
            }
        }
    }
    out
}

fn open_model(args: &mut Vec<String>) -> Result<GameModel, BoxError> {
    let dir = if args.first().map(String::as_str) == Some("--game") {
        if args.len() < 2 {
            return Err("--game 缺少路径".into());
        }
        let p = PathBuf::from(args.remove(1));
        args.remove(0);
        p
    } else if let Ok(env) = std::env::var("DESKRAWL_GAME_DIR") {
        PathBuf::from(env)
    } else {
        PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Deskrawl")
    };
    let install = GameInstall::from_dir(&dir)?;
    Ok(GameModel::load(&install)?)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), BoxError> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let model = open_model(&mut args)?;
    let cmd = args.first().map(String::as_str).unwrap_or("");
    match cmd {
        "types" => {
            let kws: Vec<String> = args
                .get(1)
                .ok_or("types 需要逗号分隔关键字")?
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            let md = model.metadata();
            let mut count = 0;
            for idx in 0..model.type_count() {
                let Ok(full) = md.type_full_name(idx) else {
                    continue;
                };
                if md.image_name_of(idx)?.ok_or("无镜像")? != "Assembly-CSharp.dll" {
                    continue;
                }
                let fields = model.fields(idx)?;
                let methods = model.methods(idx)?;
                let parent = md
                    .type_definition(idx)?
                    .parent
                    .and_then(|ti| model.type_name_by_index(ti).ok());
                let mut hay = format!(
                    "{} {}",
                    full.to_ascii_lowercase(),
                    parent.as_deref().unwrap_or("").to_ascii_lowercase()
                );
                for f in &fields {
                    hay.push(' ');
                    hay.push_str(&f.name.to_ascii_lowercase());
                    hay.push(' ');
                    hay.push_str(&f.type_name.to_ascii_lowercase());
                }
                for m in &methods {
                    hay.push(' ');
                    hay.push_str(&m.name.to_ascii_lowercase());
                    for p in &m.parameters {
                        hay.push(' ');
                        hay.push_str(&p.type_name.to_ascii_lowercase());
                    }
                }
                if kws.is_empty() || kws.iter().any(|k| hay.contains(k.as_str())) {
                    println!(
                        "[{idx}] {full} | parent={:?} | fields={} methods={}",
                        parent,
                        fields.len(),
                        methods.len()
                    );
                    count += 1;
                }
            }
            println!("共 {count} 个匹配类型");
        }
        "detail" | "methods" => {
            let only_methods = cmd == "methods";
            let needle = args
                .get(1)
                .ok_or("detail 需要类型名子串")?
                .to_ascii_lowercase();
            let md = model.metadata();
            let mut matched: Vec<(bool, u32, String)> = Vec::new();
            for idx in 0..model.type_count() {
                let Ok(full) = md.type_full_name(idx) else {
                    continue;
                };
                let low = full.to_ascii_lowercase();
                if md.image_name_of(idx)?.ok_or("无镜像")? != "Assembly-CSharp.dll"
                    && !low.starts_with("system.")
                {
                    continue;
                }
                if low == needle {
                    matched.push((true, idx, full));
                } else if low.contains(&needle) {
                    matched.push((false, idx, full));
                }
            }
            matched.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let mut count = 0;
            for (_, idx, full) in matched {
                println!("=== [{idx}] {full} ===");
                if !only_methods {
                    for f in model.fields(idx)? {
                        println!(
                            "  F {:<32} {:<44} off={:?} static={} const={}",
                            f.name, f.type_name, f.offset, f.is_static, f.is_const
                        );
                    }
                }
                let globals: Vec<u32> = md.method_range(idx)?.collect();
                for (mi, global) in model.methods(idx)?.into_iter().zip(globals) {
                    let mdef = md.method(global)?;
                    let params_rt: Vec<String> = md
                        .method_parameters(mdef)
                        .iter()
                        .map(|p| {
                            model
                                .runtime_type_name_by_index(p.type_index)
                                .unwrap_or_default()
                        })
                        .collect();
                    println!(
                        "  M {:<40} ({}) -> {} static={} token={:#x} rt=[{}]",
                        mi.name,
                        params_rt.join(", "),
                        mi.return_type,
                        mi.is_static,
                        mi.token,
                        mi.parameters
                            .iter()
                            .map(|p| p.type_name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                count += 1;
                if count >= 30 {
                    println!("（超过 30 个类型，截断）");
                    break;
                }
            }
            println!("共显示 {count} 个类型");
        }
        "enum" => {
            let needle = args
                .get(1)
                .ok_or("enum 需要类型名子串")?
                .to_ascii_lowercase();
            let md = model.metadata();
            for idx in 0..model.type_count() {
                let Ok(full) = md.type_full_name(idx) else {
                    continue;
                };
                if !full.to_ascii_lowercase().contains(&needle) {
                    continue;
                }
                let td = md.type_definition(idx)?;
                if !td.is_enum() {
                    continue;
                }
                println!("=== {full} ===");
                for c in model.enum_constants(idx)? {
                    println!("  {} = {}", c.name, c.value);
                }
            }
        }
        "disasm-va" => {
            let va: u64 = u64::from_str_radix(
                args.get(1)
                    .ok_or("disasm-va 需要十六进制 VA")?
                    .trim_start_matches("0x"),
                16,
            )?;
            let max_count: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(160);
            let symbols = build_symbols(&model);
            let bytes = model.pe().read_va(va, 0x1000, "方法代码")?;
            let mut dec = Decoder::with_ip(64, bytes, va, DecoderOptions::NONE);
            let mut n = 0;
            while dec.can_decode() && n < max_count {
                let ins = dec.decode();
                let mnem = format!("{:?}", ins.mnemonic()).to_lowercase();
                let mut text = format!("{mnem:<8}");
                for i in 0..ins.op_count() {
                    if i > 0 {
                        text.push_str(", ");
                    }
                    text.push_str(&fmt_operand(&ins, i));
                }
                // 注释：分支/调用目标符号名
                for i in 0..ins.op_count() {
                    if ins.op_kind(i) == OpKind::NearBranch64 {
                        let target = ins.near_branch_target();
                        if let Some(name) = symbols.get(&target) {
                            text.push_str(&format!("  ; -> {name}"));
                        } else {
                            text.push_str(&format!("  ; -> {target:#x}"));
                        }
                    }
                }
                // 注释：rip 相对内存引用（尝试解析字符串字面量或 ASCII）
                for i in 0..ins.op_count() {
                    if ins.op_kind(i) == OpKind::Memory
                        && ins.memory_base() == iced_x86::Register::RIP
                    {
                        let addr = ins.ip_rel_memory_address();
                        if let Ok(ptr) = model.pe().u64_at_va(addr, "ptr") {
                            if let Some(s) = read_il2cpp_str(model.pe(), ptr) {
                                text.push_str(&format!("  ; str@{ptr:#x} = {s:?}"));
                            } else if (ptr >> 29) == 5 && ptr & 1 == 1 {
                                if let Ok(lit) = model
                                    .metadata()
                                    .string_literal(((ptr & 0x1FFF_FFFF) >> 1) as u32)
                                {
                                    text.push_str(&format!("  ; LIT {:?}", lit));
                                }
                            } else if let Some(s) = read_ascii(model.pe(), addr, 48) {
                                text.push_str(&format!("  ; ascii {s:?}"));
                            } else if let Some(s) = read_ascii(model.pe(), ptr, 48) {
                                text.push_str(&format!("  ; ptr->ascii {s:?}"));
                            } else {
                                text.push_str(&format!("  ; [{addr:#x}]={ptr:#x}"));
                            }
                        } else if let Some(s) = read_ascii(model.pe(), addr, 48) {
                            text.push_str(&format!("  ; ascii {s:?}"));
                        } else {
                            text.push_str(&format!("  ; [{addr:#x}]"));
                        }
                    }
                }
                println!("  {:x}  {text}", ins.ip());
                n += 1;
            }
        }
        "strings" => {
            let kws: Vec<String> = args
                .get(1)
                .map(|s| s.as_str())
                .unwrap_or("")
                .split(',')
                .map(|x| x.trim().to_ascii_lowercase())
                .filter(|x| !x.is_empty())
                .collect();
            for i in 0u32..1_000_000 {
                let Ok(lit) = model.metadata().string_literal(i) else {
                    break;
                };
                let low = lit.to_ascii_lowercase();
                if kws.is_empty() || kws.iter().any(|k| low.contains(k.as_str())) {
                    println!("  [{i}] {lit:?}");
                }
            }
        }
        "xref" => {
            let target: u64 = u64::from_str_radix(
                args.get(1)
                    .ok_or("xref 需要目标十六进制 VA")?
                    .trim_start_matches("0x"),
                16,
            )?;
            let symbols = build_symbols(&model);
            let mut keys: Vec<u64> = symbols.keys().copied().collect();
            keys.sort_unstable();
            let pe = model.pe();
            let mut hits = 0;
            for sec in pe
                .sections()
                .iter()
                .filter(|s| s.characteristics & 0x2000_0000 != 0)
            {
                let base = pe.image_base() + u64::from(sec.virtual_address);
                let len = u64::from(sec.raw_size.min(sec.virtual_size));
                let Ok(data) = pe.read_rva(sec.virtual_address, len, "text") else {
                    continue;
                };
                for pos in 0..data.len().saturating_sub(5) {
                    if data[pos] != 0xE8 {
                        continue;
                    }
                    let rel = i32::from_le_bytes([
                        data[pos + 1],
                        data[pos + 2],
                        data[pos + 3],
                        data[pos + 4],
                    ]) as i64;
                    let call_va = base + pos as u64;
                    if (call_va as i64).wrapping_add(5).wrapping_add(rel) as u64 == target {
                        let sym = match keys.binary_search(&call_va) {
                            Ok(i) => symbols.get(&keys[i]),
                            Err(0) => None,
                            Err(i) => symbols.get(&keys[i - 1]),
                        };
                        let owner_off = keys
                            .binary_search(&call_va)
                            .map(|i| (keys[i], 0u64))
                            .unwrap_or_else(|i| (keys[i - 1], call_va - keys[i - 1]));
                        println!(
                            "  caller_site={call_va:#x} in {} (+{:#x})",
                            sym.map(String::as_str).unwrap_or("?"),
                            owner_off.1
                        );
                        hits += 1;
                        if hits > 80 {
                            break;
                        }
                    }
                }
            }
            println!("共 {hits} 处直接调用");
        }
        "va-of" => {
            let tsub = args
                .get(1)
                .ok_or("va-of 需要类型名子串")?
                .to_ascii_lowercase();
            let mname = args.get(2).ok_or("va-of 需要方法名")?;
            let md = model.metadata();
            for img in md.images() {
                let iname = md.string(img.name_index)?;
                if iname != "Assembly-CSharp.dll" && iname != "mscorlib.dll" {
                    continue;
                }
                let Some(start) = img.type_start else {
                    continue;
                };
                let mut count = 0u64;
                for t in start..start + img.type_count {
                    count += md.method_range(t)?.len() as u64;
                }
                let module = find_codegen_module(model.pe(), iname, count)?;
                let ptrs = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
                for t in start..start + img.type_count {
                    let full = md.type_full_name(t)?;
                    if !full.to_ascii_lowercase().contains(&tsub) {
                        continue;
                    }
                    for g in md.method_range(t)? {
                        let mdef = md.method(g)?;
                        if md.string(mdef.name_index)? != mname {
                            continue;
                        }
                        let rid = u64::from(mdef.token & 0x00FF_FFFF);
                        let va = model.pe().u64_at_va(ptrs + 8 * (rid - 1), "方法指针")?;
                        println!(
                            "{full}::{mname} params={} VA={:#x} token={:#x}",
                            mdef.parameter_count, va, mdef.token
                        );
                    }
                }
            }
        }
        "hex" => {
            let va: u64 = u64::from_str_radix(
                args.get(1).ok_or("hex 需要 VA")?.trim_start_matches("0x"),
                16,
            )?;
            let n = args
                .get(2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(32);
            let b = model.pe().read_va(va, n as u64, "bytes")?;
            println!("{:02x?}", b);
            let ptr = model.pe().u64_at_va(va, "ptr")?;
            println!("u64 = {:#x}", ptr);
            if let Some(s) = read_il2cpp_str(model.pe(), ptr) {
                println!("il2cpp str = {s:?}");
            }
        }
        "find-lit" => {
            let kw = args
                .get(1)
                .ok_or("find-lit 需要字符串子串")?
                .to_ascii_lowercase();
            let mut lit_indices = Vec::new();
            for i in 0u32..200_000 {
                let Ok(lit) = model.metadata().string_literal(i) else {
                    if i > 40_000 {
                        break;
                    }
                    continue;
                };
                if lit.to_ascii_lowercase().contains(&kw) {
                    lit_indices.push(i);
                    println!("LIT[{i}] = {lit:?}");
                }
            }
            if lit_indices.is_empty() {
                println!("未找到匹配字符串字面量");
            } else {
                let pe = model.pe();
                // 先在数据段收集指向目标字面量的 usage 槽 VA：(v >> 29) == 5 且 v & 1 == 1，序号为低 28 位右移 1。
                let mut slot_vas = BTreeSet::new();
                for sec in pe.sections().iter().filter(|s| s.is_initialized_data()) {
                    let len = u64::from(sec.raw_size.min(sec.virtual_size));
                    let Ok(data) = pe.read_rva(sec.virtual_address, len, "data") else {
                        continue;
                    };
                    for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
                        let v = u64::from_le_bytes(*chunk);
                        if (v >> 29) == 5 && v & 1 == 1 {
                            let idx = ((v & 0x1fff_ffff) >> 1) as u32;
                            if lit_indices.contains(&idx) {
                                slot_vas.insert(
                                    pe.image_base() + u64::from(sec.virtual_address) + 8 * i as u64,
                                );
                            }
                        }
                    }
                }
                println!("字面量槽位数 = {}", slot_vas.len());
                let mut hits: Vec<(u64, u64)> = Vec::new();
                for sec in pe
                    .sections()
                    .iter()
                    .filter(|s| s.characteristics & 0x2000_0000 != 0)
                {
                    let base = pe.image_base() + u64::from(sec.virtual_address);
                    let len = u64::from(sec.raw_size.min(sec.virtual_size));
                    let Ok(data) = pe.read_rva(sec.virtual_address, len, "text") else {
                        continue;
                    };
                    for i in 0..data.len().saturating_sub(8) {
                        if (data[i] != 0x48 && data[i] != 0x4c)
                            || data[i + 1] != 0x8d
                            || (data[i + 2] & 0xc7) != 0x05
                        {
                            continue;
                        }
                        let disp = i32::from_le_bytes([
                            data[i + 3],
                            data[i + 4],
                            data[i + 5],
                            data[i + 6],
                        ]) as i64;
                        let target = ((base + i as u64 + 7) as i64 + disp) as u64;
                        if slot_vas.contains(&target) {
                            hits.push((base + i as u64, target));
                        }
                    }
                }
                println!("lea 匹配条数 = {}", hits.len());
                let mut method_vas = Vec::new();
                let md = model.metadata();
                for img in md.images() {
                    let iname = md.string(img.name_index)?;
                    if iname != "Assembly-CSharp.dll" {
                        continue;
                    }
                    let Some(start) = img.type_start else {
                        continue;
                    };
                    let mut count = 0u64;
                    for t in start..start + img.type_count {
                        count += md.method_range(t)?.len() as u64;
                    }
                    let module = find_codegen_module(model.pe(), iname, count)?;
                    let ptrs = model.pe().u64_at_va(module + 16, "方法指针表")?;
                    for t in start..start + img.type_count {
                        let full = md.type_full_name(t)?;
                        for g in md.method_range(t)? {
                            let mdef = md.method(g)?;
                            let rid = u64::from(mdef.token & 0x00FF_FFFF);
                            let pva = model.pe().u64_at_va(ptrs + 8 * (rid - 1), "方法指针")?;
                            if pva > 0 {
                                method_vas.push((
                                    pva,
                                    format!("{full}::{}", md.string(mdef.name_index)?),
                                ));
                            }
                        }
                    }
                }
                method_vas.sort_by_key(|(v, _)| *v);
                let keys: Vec<u64> = method_vas.iter().map(|(v, _)| *v).collect();
                let mut owners = BTreeSet::new();
                for (ip, slot) in hits {
                    let name = match keys.binary_search(&ip) {
                        Ok(i) => method_vas[i].1.clone(),
                        Err(0) => format!("{ip:#x}"),
                        Err(i) => format!("{} (+{:#x})", method_vas[i - 1].1, ip - keys[i - 1]),
                    };
                    owners.insert(format!("引用 {name}（lea 指令 VA {ip:#x}，槽 {slot:#x}）"));
                }
                for line in owners {
                    println!("  {line}");
                }
            }
        }
        "method-at" => {
            let va: u64 = u64::from_str_radix(
                args.get(1)
                    .ok_or("method-at 需要十六进制 VA")?
                    .trim_start_matches("0x"),
                16,
            )?;
            let md = model.metadata();
            for img in md.images() {
                let iname = md.string(img.name_index)?;
                if iname != "Assembly-CSharp.dll" {
                    continue;
                }
                let Some(start) = img.type_start else {
                    continue;
                };
                let mut count = 0u64;
                for t in start..start + img.type_count {
                    count += md.method_range(t)?.len() as u64;
                }
                let module = find_codegen_module(model.pe(), iname, count)?;
                let ptrs = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
                for t in start..start + img.type_count {
                    let full = md.type_full_name(t)?;
                    for g in md.method_range(t)? {
                        let mdef = md.method(g)?;
                        let rid = u64::from(mdef.token & 0x00FF_FFFF);
                        let pva = model.pe().u64_at_va(ptrs + 8 * (rid - 1), "方法指针")?;
                        if pva == va {
                            println!(
                                "{full}::{} params={} token={:#x} VA={:#x}",
                                md.string(mdef.name_index)?,
                                mdef.parameter_count,
                                mdef.token,
                                pva
                            );
                        }
                    }
                }
            }
        }
        _ => {
            return Err("子命令须为 types / detail / methods / enum / disasm-va".into());
        }
    }
    Ok(())
}
