//! 神秘商人相关只读实机数据探针（纯外部 `ReadProcessMemory` / `VirtualQueryEx`，零钩子零写入）。
//!
//! 用法：`cargo run --release -p deskrawl-game --example merchant_live_probe -- [--pid <PID>]`

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;

use deskrawl_game::il2cpp::read_class;
use deskrawl_game::process::{GameProcess, MemoryReader, find_game_process, read_u32, read_u64};
use deskrawl_game::runtime::RuntimeTypes;
use deskrawl_game::{GameConnection, GameInstall, GameModel};

type BoxError = Box<dyn std::error::Error>;

trait ReadExt: MemoryReader {
    fn read_vec(&self, address: u64, len: u64) -> Result<Vec<u8>, deskrawl_game::GameError> {
        let mut buf = vec![0u8; len as usize];
        self.read_raw(address, &mut buf)?;
        Ok(buf)
    }
}
impl<T: MemoryReader + ?Sized> ReadExt for T {}

fn class_va_for(
    process: &GameProcess,
    model: &GameModel,
    rt: &RuntimeTypes,
    base: u64,
    type_name: &str,
) -> Result<u64, BoxError> {
    let indices: Vec<u32> = model
        .metadata()
        .find_types("", type_name)?
        .into_iter()
        .filter(|&i| {
            model
                .metadata()
                .type_full_name(i)
                .is_ok_and(|f| f == type_name)
        })
        .collect();
    let [idx] = indices.as_slice() else {
        return Err(format!("类型 {type_name} 非唯一").into());
    };
    let byval = model
        .metadata()
        .type_definition(*idx)?
        .byval_type
        .ok_or("缺 byval_type")?;
    let usage = (1u64 << 29) | (u64::from(byval) << 1) | 1;
    let mut found = BTreeSet::new();
    for sec in model
        .pe()
        .sections()
        .iter()
        .filter(|s| s.is_writable() && s.is_initialized_data())
    {
        let len = u64::from(sec.raw_size.min(sec.virtual_size));
        let data = model.pe().read_rva(sec.virtual_address, len, "data")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if u64::from_le_bytes(*chunk) == usage {
                let va_slot = base + u64::from(sec.virtual_address) + 8 * i as u64;
                let v = read_u64(process, va_slot)?;
                if v != 0 && v & 1 == 0 {
                    let rc = read_class(process, rt.offsets(), v)?;
                    if rc.name == type_name {
                        found.insert(v);
                    }
                }
            }
        }
    }
    let v: Vec<u64> = found.into_iter().collect();
    if v.len() != 1 {
        return Err(format!("{type_name} 类地址不唯一或无 TypeInfo 槽：{v:?}").into());
    }
    Ok(v[0])
}

fn scan_objects_of_class(process: &GameProcess, class_va: u64, regions: &[(u64, u64)]) -> Vec<u64> {
    let mut out = BTreeSet::new();
    let needle = class_va.to_le_bytes();
    const CHUNK: u64 = 4 * 1024 * 1024;
    for &(start, len) in regions {
        let mut off = 0u64;
        while off < len {
            let step = (len - off).min(CHUNK);
            let read_len = (step + 64).min(len - off);
            let base_addr = start + off;
            off += step;
            let Ok(buf) = process.read_vec(base_addr, read_len) else {
                continue;
            };
            for (i, chunk) in buf.as_chunks::<8>().0.iter().enumerate() {
                if chunk == &needle {
                    out.insert(base_addr + (i * 8) as u64);
                }
            }
        }
    }
    out.into_iter().collect()
}

fn read_managed_str(process: &GameProcess, rt: &RuntimeTypes, obj: u64) -> String {
    if obj == 0 {
        return String::new();
    }
    rt.string(process, obj, 96).unwrap_or_default()
}

fn seed_class_by_name(
    process: &GameProcess,
    rt: &RuntimeTypes,
    regions: &[(u64, u64)],
    target_name: &str,
    cond: impl Fn(&GameProcess, &[u64]) -> bool,
) -> Option<u64> {
    let mut votes: BTreeMap<u64, u32> = BTreeMap::new();
    for &(start, len) in regions {
        let mut off = 0u64;
        while off < len {
            let step = (len - off).min(4 * 1024 * 1024);
            let rl = (step + 64).min(len - off);
            let baddr = start + off;
            off += step;
            let Ok(buf) = process.read_vec(baddr, rl) else {
                continue;
            };
            let words: Vec<u64> = buf
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| u64::from_le_bytes(*c))
                .collect();
            for (i, w) in words.iter().enumerate() {
                let off8 = i * 8;
                if off8 + 360 > buf.len() {
                    break;
                }
                if *w < 0x10000 || *w >= 0x0000_8000_0000_0000 || *w & 7 != 0 {
                    continue;
                }
                if cond(process, &words[i..]) {
                    *votes.entry(*w).or_insert(0) += 1;
                }
            }
        }
    }
    let mut ranked: Vec<(u64, u32)> = votes.into_iter().collect();
    ranked.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
    for (k, c) in ranked.into_iter().take(20) {
        if c == 0 {
            continue;
        }
        if let Ok(rc) = read_class(process, rt.offsets(), k)
            && rc.name == target_name
        {
            println!("种子确认类 {target_name} -> VA={k:#x} (票数 {c})");
            return Some(k);
        }
    }
    None
}

fn run() -> Result<(), BoxError> {
    let mut args = std::env::args_os().skip(1);
    let mut pid = None;
    while let Some(a) = args.next() {
        if a == "--pid" {
            pid = args
                .next()
                .and_then(|v| v.to_string_lossy().parse::<u32>().ok());
        }
    }
    let target_pid = find_game_process(pid)?;
    let conn = GameConnection::connect(None, Some(target_pid))?;
    let process = GameProcess::open(target_pid)?;
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;
    let rt = conn.runtime();
    let base = conn.game_assembly_base();
    let regions = process.readable_regions();

    let assets = conn.save_system()?.read_item_assets(&process, rt)?;
    println!(
        "物品字典定义数 = {}，可读私有区域字节 ≈ {} MiB",
        assets.len(),
        regions.iter().map(|r| r.1).sum::<u64>() >> 20
    );

    // 1. RandomEquipment 实例：先在 MerchantUI 槽位或堆里找（用种子：Slot@248 < 20, Kind@252 < 64, 继承 ItemData 且不在字典）
    let re_cls = seed_class_by_name(&process, rt, &regions, "RandomEquipment", |_p, w| {
        w[31] < 20 && w[32 - 1 + 1] == w[31] || (w[31] < 20 && w[31 + 1] < 64 && w[4] < 30)
    });
    if let Some(rva) = re_cls {
        let objs = scan_objects_of_class(&process, rva, &regions);
        println!("RandomEquipment 类={rva:#x} 实例数={}", objs.len());
        for obj in objs.iter().take(10) {
            let slot = read_u32(&process, obj + 248)?;
            let kind = read_u32(&process, obj + 252)?;
            let t = read_u32(&process, obj + 32)?;
            let rar = read_u32(&process, obj + 36)?;
            println!("  RE obj={obj:#x} Type={t} Rarity={rar} Slot={slot} Kind={kind}");
        }
    } else {
        println!("未找到 RandomEquipment 实例");
    }

    // 2. MerchantUI 单例与槽位列表
    if let Ok(mui_va) = class_va_for(&process, &model, rt, base, "MerchantUI") {
        let rc = read_class(&process, rt.offsets(), mui_va)?;
        let mui = read_u64(&process, rc.static_fields)?;
        println!("\nMerchantUI 单例对象 = {mui:#x}");
        if mui != 0 && read_u64(&process, mui)? == mui_va {
            for (off, label) in [(168u64, "qtu"), (176, "qtv"), (184, "qtw")] {
                let v = read_u64(&process, mui + off)?;
                if v == 0 {
                    println!("  {label}(@{off}) = null");
                    continue;
                }
                let arr = read_u64(&process, v + 16).unwrap_or(0);
                let sz = read_u32(&process, v + 24).unwrap_or(0);
                println!("  {label}(@{off}) List size={sz}");
                if arr != 0 {
                    for j in 0..sz.min(6) {
                        let e = read_u64(&process, arr + 0x20 + u64::from(j) * 8).unwrap_or(0);
                        if e == 0 {
                            continue;
                        }
                        let ec = read_u64(&process, e).unwrap_or(0);
                        let ecn = read_class(&process, rt.offsets(), ec)
                            .map(|r| r.name)
                            .unwrap_or_default();
                        if off != 184 {
                            let item = read_u64(&process, e + 88).unwrap_or(0);
                            let item_asset = assets
                                .get(&item)
                                .cloned()
                                .unwrap_or_else(|| "<非字典物品>".to_owned());
                            let ik = read_u64(&process, item).unwrap_or(0);
                            let icn = read_class(&process, rt.offsets(), ik)
                                .map(|r| r.name)
                                .unwrap_or_default();
                            let s2 = read_managed_str(&process, rt, read_u64(&process, e + 96)?);
                            let num = read_u32(&process, e + 104).unwrap_or(0);
                            println!(
                                "    [{j}] 槽类={ecn} 物品类={icn} asset={item_asset} qtd={s2:?} qte={num}"
                            );
                        } else {
                            println!("    [{j}] qtw 元素类={ecn}");
                        }
                    }
                }
            }
        }
    }

    // 3. GambleSlotStock 实例
    let gs_cls = class_va_for(&process, &model, rt, base, "GambleSlotStock")
        .ok()
        .or_else(|| {
            seed_class_by_name(&process, rt, &regions, "GambleSlotStock", |p, w| {
                let lvl = w[3];
                if !(1..=300).contains(&lvl) {
                    return false;
                }
                let arr = w[5];
                if !(0x10000..0x0000_8000_0000_0000).contains(&arr) {
                    return false;
                }
                let n = read_u32(p, arr + 0x18).unwrap_or(0);
                if !(1..=32).contains(&n) {
                    return false;
                }
                let it0 = read_u64(p, arr + 0x20).unwrap_or(0);
                if it0 == 0 {
                    return false;
                }
                let pr = read_u32(p, it0 + 68).unwrap_or(u32::MAX);
                pr > 0 && pr <= 10_000_000
            })
        });
    if let Some(gs_va) = gs_cls {
        let objs = scan_objects_of_class(&process, gs_va, &regions);
        println!("\nGambleSlotStock 实例数 = {}", objs.len());
        let mut unique_rows = BTreeSet::new();
        for &obj in &objs {
            let slot_s = read_managed_str(&process, rt, read_u64(&process, obj + 16)?);
            let level = read_u32(&process, obj + 24)?;
            let diff = read_managed_str(&process, rt, read_u64(&process, obj + 32)?);
            let items_arr = read_u64(&process, obj + 40)?;
            let n = if items_arr != 0 {
                read_u32(&process, items_arr + 0x18)?
            } else {
                0
            };
            let key = format!("{slot_s}|{level}|{diff}|{n}");
            if unique_rows.insert(key) {
                println!("  槽 slot={slot_s:?} level={level} diff={diff:?} items={n}");
                for j in 0..n.min(3) {
                    let it = read_u64(&process, items_arr + 0x20 + u64::from(j) * 8)?;
                    let iid = read_managed_str(&process, rt, read_u64(&process, it + 16)?);
                    let base_id = read_managed_str(&process, rt, read_u64(&process, it + 24)?);
                    let price = read_u32(&process, it + 68)?;
                    println!("     商品 iid={iid} base={base_id} price={price}");
                }
            }
        }
    } else {
        println!("\n未定位到 GambleSlotStock 实例");
    }

    // 4. DialogueInteractable 商品数组（MerchantStock@336）
    let di_cls = seed_class_by_name(&process, rt, &regions, "DialogueInteractable", |p, w| {
        let arr = w[42];
        if !(0x10000..0x0000_8000_0000_0000).contains(&arr) {
            return false;
        }
        let n = read_u32(p, arr + 0x18).unwrap_or(0);
        if !(1..=64).contains(&n) {
            return false;
        }
        let e0 = read_u64(p, arr + 0x20).unwrap_or(0);
        if e0 == 0 {
            return false;
        }
        let ek = read_u64(p, e0).unwrap_or(0);
        ek > 0x10000 && ek < 0x0000_8000_0000_0000
    });
    if let Some(dv) = di_cls {
        let objs: Vec<u64> = scan_objects_of_class(&process, dv, &regions)
            .into_iter()
            .take(800)
            .collect();
        println!("\nDialogueInteractable 实例（前800）= {}", objs.len());
        for obj in objs {
            let stock_arr = read_u64(&process, obj + 336)?;
            let n = if stock_arr != 0 {
                read_u32(&process, stock_arr + 0x18)?
            } else {
                0
            };
            if n > 0 {
                let cur_override = read_u64(&process, obj + 344)?;
                let cur_asset = if cur_override != 0 {
                    assets
                        .get(&cur_override)
                        .cloned()
                        .unwrap_or_else(|| "<非字典物品>".to_owned())
                } else {
                    "<空>".to_owned()
                };
                let first = read_u64(&process, stock_arr + 0x20)?;
                let f_klass = read_u64(&process, first).unwrap_or(0);
                let f_cls_name = read_class(&process, rt.offsets(), f_klass)
                    .map(|r| r.name)
                    .unwrap_or_default();
                let in_dict = assets.get(&first).cloned().unwrap_or_default();
                let f_t = read_u32(&process, first + 32).unwrap_or(u32::MAX);
                println!(
                    "  NPC@{obj:#x} 商品数={n} 首件类={f_cls_name} dict_asset={in_dict} Type={f_t} 货币覆盖={cur_asset}"
                );
            }
        }
    } else {
        println!("未找到带非空 MerchantStock 的 DialogueInteractable");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("探针失败：{e}");
            ExitCode::from(1)
        }
    }
}
