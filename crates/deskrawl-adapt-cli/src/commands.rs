//! 各子命令的实现。

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use deskrawl_adapt::container::is_valid_key_id;
use deskrawl_adapt::fsutil::write_atomic;
use deskrawl_adapt::source::read_zip_file;
use deskrawl_adapt::time::now_rfc3339;
use deskrawl_adapt::verify::current_tool_version;
use deskrawl_adapt::{
    AdaptError, CheckedPackage, GenerateOptions, PackageFiles, PackageInput, PackageSource,
    PublicKey, SecretKey, SignaturePolicy, StepStatus, TrustStore, TrustedKey, VerifyOptions,
    check_package, sign_package,
};
use deskrawl_updater::{ReleaseKey, release};
use serde::Serialize;
use serde_json::{Value, json};

use crate::cli::{Command, TrustAction, TrustArgs};
use crate::diff;
use crate::exit::{AlreadyReported, UsageError, adapt_code};
use crate::trust_file::TrustLocation;

/// 执行子命令。
pub fn run(command: Command) -> Result<()> {
    match command {
        Command::Keygen { out } => keygen(&out),
        Command::Generate {
            game,
            out,
            id,
            revision,
        } => generate(&game, &out, id, revision),
        Command::Pack { dir, out } => pack(&dir, &out),
        Command::Sign {
            zip,
            key,
            key_id,
            out,
            replace,
        } => sign(&zip, &key, &key_id, out.as_deref(), replace),
        Command::Verify {
            source,
            trust,
            game,
            local,
            json,
        } => verify(&source, &trust, game.as_deref(), local, json),
        Command::Inspect {
            source,
            trust,
            json,
        } => inspect(&source, &trust, json),
        Command::Diff { a, b, json } => diff_command(&a, &b, json),
        Command::Trust { action } => trust(action),
        Command::ReleaseSign { key, input, out } => release_sign(&key, &input, &out),
        Command::ReleaseVerify {
            public_key,
            input,
            sig,
        } => release_verify(&public_key, &input, &sig),
    }
}

// SHA256SUMS 只有几行；上限只为避免误把大文件读入内存。
const MAX_RELEASE_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RELEASE_SIGNATURE_BYTES: u64 = 1024;

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let io = |source| AdaptError::Io {
        path: path.to_path_buf(),
        source,
    };
    let file = std::fs::File::open(path).map_err(io)?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > limit {
        return Err(UsageError(format!("{} 超过 {limit} 字节", path.display())).into());
    }
    Ok(bytes)
}

fn release_sign(key: &Path, input: &Path, out: &Path) -> Result<()> {
    let secret = SecretKey::read_file(key)?;
    let bytes = read_limited(input, MAX_RELEASE_INPUT_BYTES)?;
    write_atomic(
        out,
        release::sign_release(secret.signing_key(), &bytes).as_bytes(),
    )?;
    println!(
        "已为 {} 生成发布签名，写入 {}（公钥 {}）",
        input.display(),
        out.display(),
        secret.public_key()
    );
    Ok(())
}

fn release_verify(public_key: &str, input: &Path, sig: &Path) -> Result<()> {
    let key = PublicKey::from_base64(public_key)
        .and_then(|key| ReleaseKey::from_bytes(&key.to_bytes()))
        .map_err(|e| UsageError(format!("--public-key {e}")))?;
    let bytes = read_limited(input, MAX_RELEASE_INPUT_BYTES)?;
    let signature = read_limited(sig, MAX_RELEASE_SIGNATURE_BYTES)?;
    match key.verify_file(&bytes, &signature) {
        Ok(()) => {
            println!("发布签名验证通过：{}", input.display());
            Ok(())
        }
        Err(reason) => {
            eprintln!("发布签名验证失败：{reason}");
            Err(AlreadyReported(crate::exit::VERIFY_FAILED).into())
        }
    }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn keygen(out: &Path) -> Result<()> {
    let key = SecretKey::generate()?;
    key.write_new_file(out)?;
    eprintln!("私钥已写入 {}（请妥善保管，不要提交到仓库）", out.display());
    println!("{}", key.public_key().to_base64());
    Ok(())
}

fn generate(game: &Path, out: &Path, id: Option<String>, revision: u64) -> Result<()> {
    require_dir(game, "--game")?;
    let options = GenerateOptions {
        id,
        revision,
        created_at: None,
    };
    let generated = deskrawl_adapt::generate(game, &options)?;
    generated.files.write_dir(out)?;
    let manifest = &generated.manifest;
    println!("已生成未签名的包目录 {}", out.display());
    println!("  id：{}，revision：{}", manifest.id, manifest.revision);
    println!(
        "  game.build：{}",
        if manifest.game.build.is_empty() {
            "（读不到 Steam 应用清单，留空）"
        } else {
            &manifest.game.build
        }
    );
    println!(
        "  {} 个类型，{} 个静态入口，{} 个枚举",
        generated.data.layouts.types.len(),
        generated.data.statics.entries.len(),
        generated.data.enums.enums.len()
    );
    // 识别失败不是生成失败：只读与锁定所需的 data 已写出，因此说明原因后仍以 0 退出。
    match (&generated.data.actions, &generated.actions_skipped) {
        (Some(actions), _) => {
            println!(
                "  actions.json：已生成并通过校验（{} 个执行器入口）",
                actions.executor.len()
            );
            // 不打印读取规则的具体值（类型名、偏移），只说明有没有。
            match (&actions.reads, &generated.reads_skipped) {
                (Some(_), _) => println!("    reads.save_busy：已生成"),
                (None, Some(reason)) => {
                    println!("    reads：未生成，存档系统“忙”标志识别失败：{reason}");
                    println!("    缺少 reads 时执行器会拒绝 Arm，批量动作不可用。");
                }
                (None, None) => println!("    reads：未生成"),
            }
        }
        (None, Some(reason)) => {
            println!("  actions.json：未生成，执行器入口识别失败：{reason}");
            println!("    只读与锁定功能不受影响；游戏更新后可重新生成。");
        }
        (None, None) => println!("  actions.json：未生成"),
    }
    Ok(())
}

fn require_dir(path: &Path, flag: &str) -> Result<()> {
    if path.is_dir() {
        Ok(())
    } else {
        Err(UsageError(format!("{flag} {} 不是存在的目录", path.display())).into())
    }
}

fn pack(dir: &Path, out: &Path) -> Result<()> {
    require_dir(dir, "包目录")?;
    let files = PackageFiles::from_dir(dir)?;
    let checked = check_package(files)?;
    let bytes = checked.files.to_zip()?;
    write_atomic(out, &bytes)?;
    println!(
        "已打包 {}（{} 字节，{} 个签名）",
        out.display(),
        bytes.len(),
        checked.files.signatures.len()
    );
    Ok(())
}

fn sign(zip: &Path, key: &Path, key_id: &str, out: Option<&Path>, replace: bool) -> Result<()> {
    if !is_valid_key_id(key_id) {
        return Err(UsageError(format!(
            "--key-id {key_id:?} 不符合 ^[a-z0-9][a-z0-9_-]{{0,63}}$"
        ))
        .into());
    }
    let secret = SecretKey::read_file(key)?;
    let files = PackageFiles::from_zip(&read_zip_file(zip)?)?;
    let signed = sign_package(files, &secret, key_id, replace)?;
    let bytes = signed.to_zip()?;
    let target = out.unwrap_or(zip);
    write_atomic(target, &bytes)?;
    println!(
        "已用 {key_id} 签名，写入 {}（共 {} 个签名）",
        target.display(),
        signed.signatures.len()
    );
    Ok(())
}

fn read_source(text: &str) -> Result<(PackageSource, PackageInput)> {
    let source = PackageSource::from_cli_arg(text)?;
    let input = if source.is_remote() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("无法启动下载所需的异步运行时")?;
        runtime.block_on(source.fetch())?
    } else {
        source.read_local()?
    };
    Ok((source, input))
}

#[derive(Serialize)]
struct StepJson {
    step: u8,
    code: &'static str,
    title: &'static str,
    status: &'static str,
    detail: String,
}

fn verify(
    source_text: &str,
    trust_args: &TrustArgs,
    game: Option<&Path>,
    local: bool,
    json: bool,
) -> Result<()> {
    if let Some(dir) = game {
        require_dir(dir, "--game")?;
    }
    let trust = if local {
        None
    } else {
        Some(TrustLocation::resolve(trust_args)?.load()?)
    };
    let (source, input) = read_source(source_text)?;
    let options = VerifyOptions {
        signatures: match &trust {
            Some(trust) => SignaturePolicy::Trusted(trust),
            None => SignaturePolicy::Skip,
        },
        tool_version: current_tool_version(),
        game_dir: game,
    };
    let report = deskrawl_adapt::verify(&input, &options);
    let steps: Vec<StepJson> = report
        .steps
        .iter()
        .map(|record| {
            let (status, detail) = match &record.status {
                StepStatus::Passed(d) => ("passed", d.clone()),
                StepStatus::Skipped(d) => ("skipped", d.clone()),
                StepStatus::Failed(d) => ("failed", d.clone()),
            };
            StepJson {
                step: record.step.number(),
                code: record.step.code(),
                title: record.step.title(),
                status,
                detail,
            }
        })
        .collect();
    if json {
        let (ok, signature_verified, game_verified, error) = match &report.outcome {
            Ok(loaded) => (
                true,
                loaded.signature_verified,
                loaded.game_verified,
                Value::Null,
            ),
            Err(e) => (
                false,
                false,
                false,
                json!({ "step": e.step().map(|s| s.number()), "message": e.to_string() }),
            ),
        };
        print_json(&json!({
            "source": source.to_string(),
            "ok": ok,
            "signature_verified": signature_verified,
            "game_verified": game_verified,
            "steps": steps,
            "error": error,
        }))?;
    } else {
        println!("来源：{source}");
        for step in &steps {
            let status = match step.status {
                "passed" => "通过",
                "skipped" => "跳过",
                _ => "失败",
            };
            println!(
                "第 {} 步（{}）：{status}——{}",
                step.step, step.title, step.detail
            );
        }
        match &report.outcome {
            Ok(loaded) if !loaded.signature_verified => {
                println!("结果：通过（未验证签名）");
            }
            Ok(_) => println!("结果：通过"),
            Err(e) => match e.step() {
                Some(step) => println!("结果：失败，{step}未通过"),
                None => println!("结果：失败（{e}）"),
            },
        }
    }
    match report.outcome {
        Ok(_) => Ok(()),
        Err(e) => Err(AlreadyReported(adapt_code(&e)).into()),
    }
}

fn load_checked(text: &str) -> Result<(PackageSource, CheckedPackage)> {
    let (source, input) = read_source(text)?;
    let files = input.read_files()?;
    let checked = check_package(files)?;
    Ok((source, checked))
}

#[derive(Serialize)]
struct SignatureJson {
    key_id: String,
    trusted: bool,
    valid: Option<bool>,
}

#[derive(Serialize)]
struct TypeJson {
    key: String,
    namespace: String,
    name: String,
    fields: usize,
    static_fields: usize,
}

fn inspect(source_text: &str, trust_args: &TrustArgs, json: bool) -> Result<()> {
    let location = TrustLocation::resolve(trust_args)?;
    let trust = location.load()?;
    let (source, checked) = load_checked(source_text)?;
    let signatures = signature_summary(&checked, &trust);
    let types: Vec<TypeJson> = checked
        .data
        .layouts
        .types
        .iter()
        .map(|t| TypeJson {
            key: t.key.clone(),
            namespace: t.namespace.clone(),
            name: t.name.clone(),
            fields: t.fields.len(),
            static_fields: t.fields.iter().filter(|f| f.is_static).count(),
        })
        .collect();
    let manifest = &checked.manifest.manifest;
    if json {
        return print_json(&json!({
            "source": source.to_string(),
            "trust_file": location.path(),
            "manifest": manifest,
            "signatures": signatures,
            "types": types,
            "statics": checked.data.statics.entries.len(),
            "enums": checked.data.enums.enums.len(),
            "actions": checked.data.actions.is_some(),
        }));
    }
    println!("来源：{source}");
    println!("包 ID：{}（revision {}）", manifest.id, manifest.revision);
    println!(
        "游戏版本：{}",
        if manifest.game.build.is_empty() {
            "（未记录 Steam build）"
        } else {
            &manifest.game.build
        }
    );
    for (name, hash) in &manifest.game.files {
        println!("  {name}  {hash}");
    }
    println!(
        "工具版本范围：{} – {}",
        manifest.tool.min,
        manifest.tool.max.as_deref().unwrap_or("不限")
    );
    println!(
        "生成：{} {}，{}",
        manifest.generator.name, manifest.generator.version, manifest.created_at
    );
    println!("信任库：{}", location.path().display());
    if signatures.is_empty() {
        println!("签名：无");
    } else {
        println!("签名：");
        for s in &signatures {
            let state = match (s.trusted, s.valid) {
                (true, Some(true)) => "在信任库中，验签通过",
                (true, _) => "在信任库中，验签失败",
                (false, _) => "不在信任库中",
            };
            println!("  {}：{state}", s.key_id);
        }
    }
    println!("类型（{} 个）：", types.len());
    for t in &types {
        let full = if t.namespace.is_empty() {
            t.name.clone()
        } else {
            format!("{}.{}", t.namespace, t.name)
        };
        println!(
            "  {}  {full}  {} 个字段（{} 个静态）",
            t.key, t.fields, t.static_fields
        );
    }
    println!(
        "静态入口 {} 个，枚举 {} 个，actions.json：{}",
        checked.data.statics.entries.len(),
        checked.data.enums.enums.len(),
        if checked.data.actions.is_some() {
            "有"
        } else {
            "无"
        }
    );
    Ok(())
}

fn signature_summary(checked: &CheckedPackage, trust: &TrustStore) -> Vec<SignatureJson> {
    checked
        .signatures
        .iter()
        .map(|s| {
            let entry = trust.get(&s.key_id);
            SignatureJson {
                key_id: s.key_id.clone(),
                trusted: entry.is_some(),
                valid: entry.map(|k| {
                    k.key().is_ok_and(|key| {
                        key.verify_manifest(&checked.manifest.canonical, &s.signature)
                    })
                }),
            }
        })
        .collect()
}

fn diff_command(a: &str, b: &str, json: bool) -> Result<()> {
    let (_, old) = load_checked(a).with_context(|| format!("读取 {a} 失败"))?;
    let (_, new) = load_checked(b).with_context(|| format!("读取 {b} 失败"))?;
    let result = diff::diff(
        &old.manifest.manifest,
        &old.data,
        &new.manifest.manifest,
        &new.data,
    );
    if json {
        print_json(&result)
    } else {
        print!("{}", diff::render(&result));
        Ok(())
    }
}

fn trust(action: TrustAction) -> Result<()> {
    match action {
        TrustAction::List { trust, json } => {
            let location = TrustLocation::resolve(&trust)?;
            let store = location.load()?;
            let exists = location.path().exists();
            if json {
                return print_json(&json!({
                    "path": location.path(),
                    "exists": exists,
                    "keys": store.keys(),
                }));
            }
            println!("信任库：{}", location.path().display());
            if !exists {
                println!("（文件不存在，使用内置默认信任项）");
            }
            if store.keys().is_empty() {
                println!("没有信任的公钥。");
            }
            for key in store.keys() {
                println!("{}  {}  {}", key.id, key.public_key, key.added_at);
                if !key.label.is_empty() {
                    println!("    {}", key.label);
                }
            }
            Ok(())
        }
        TrustAction::Add {
            trust,
            id,
            public_key,
            label,
            yes,
        } => {
            let key = TrustedKey::new(&id, &label, &public_key, &now_rfc3339())?;
            let location = TrustLocation::resolve(&trust)?;
            if !yes {
                confirm(&key, location.path())?;
            }
            location.update(|store| Ok(store.add(key)?))?;
            println!("已把 {id} 加入信任库 {}", location.path().display());
            Ok(())
        }
        TrustAction::Remove { trust, id, yes } => {
            let location = TrustLocation::resolve(&trust)?;
            if !yes {
                confirm_remove(&id, location.path())?;
            }
            let removed = location.update(|store| Ok(store.remove(&id)?))?;
            println!(
                "已从信任库 {} 移除 {}（{}）",
                location.path().display(),
                removed.id,
                removed.public_key
            );
            Ok(())
        }
    }
}

fn confirm_remove(id: &str, path: &Path) -> Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(
            UsageError("标准输入不是终端，无法交互确认；确认无误后请加 --yes".to_owned()).into(),
        );
    }
    let mut stderr = std::io::stderr();
    writeln!(stderr, "将从信任库 {} 移除公钥：", path.display())?;
    writeln!(stderr, "  id：{id}")?;
    write!(stderr, "确认移除？输入 yes 继续：")?;
    stderr.flush()?;
    let mut answer = String::new();
    stdin.read_line(&mut answer)?;
    if answer.trim() != "yes" {
        return Err(UsageError("已取消移除".to_owned()).into());
    }
    Ok(())
}

fn confirm(key: &TrustedKey, path: &Path) -> Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(
            UsageError("标准输入不是终端，无法交互确认；确认无误后请加 --yes".to_owned()).into(),
        );
    }
    let mut stderr = std::io::stderr();
    writeln!(stderr, "将信任以下公钥签名的适配包：")?;
    writeln!(stderr, "  id：{}", key.id)?;
    if !key.label.is_empty() {
        writeln!(stderr, "  说明：{}", key.label)?;
    }
    writeln!(stderr, "  公钥：{}", key.public_key)?;
    writeln!(stderr, "  信任库：{}", path.display())?;
    write!(stderr, "确认添加？输入 yes 继续：")?;
    stderr.flush()?;
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .map_err(|source| AdaptError::Io {
            path: PathBuf::from("<stdin>"),
            source,
        })?;
    if answer.trim().eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        Err(UsageError("已取消，信任库未修改".to_owned()).into())
    }
}
