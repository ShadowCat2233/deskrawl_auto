//! 游戏安装定位（`docs/game-spec.md` 第 1 节）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{GameError, io_error};
use crate::sys;

/// 游戏可执行文件名。
pub const GAME_EXE: &str = "Deskrawl.exe";
/// IL2CPP 代码文件名。
pub const GAME_ASSEMBLY: &str = "GameAssembly.dll";
/// Unity 运行时文件名。
pub const UNITY_PLAYER: &str = "UnityPlayer.dll";
/// metadata 相对游戏目录的路径。
pub const GLOBAL_METADATA: &str = "Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat";

const STEAM_KEY: &str = "Software\\Valve\\Steam";
const STEAM_PATH_VALUE: &str = "SteamPath";
const MAX_VDF_DEPTH: u32 = 16;
const MAX_VDF_BYTES: u64 = 4 * 1024 * 1024;

/// 已确认的游戏安装目录与关键文件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInstall {
    /// 游戏目录。
    pub root: PathBuf,
    /// `GameAssembly.dll`。
    pub game_assembly: PathBuf,
    /// `UnityPlayer.dll`。
    pub unity_player: PathBuf,
    /// `global-metadata.dat`。
    pub global_metadata: PathBuf,
}

impl GameInstall {
    /// 校验给定目录包含全部关键文件。
    pub fn from_dir(dir: &Path) -> Result<Self, GameError> {
        let install = Self {
            root: dir.to_path_buf(),
            game_assembly: dir.join(GAME_ASSEMBLY),
            unity_player: dir.join(UNITY_PLAYER),
            global_metadata: dir.join(GLOBAL_METADATA),
        };
        for (name, path) in [
            (GAME_ASSEMBLY, &install.game_assembly),
            (UNITY_PLAYER, &install.unity_player),
            (GLOBAL_METADATA, &install.global_metadata),
        ] {
            if !path.is_file() {
                return Err(GameError::InvalidGameDir {
                    path: dir.to_path_buf(),
                    missing: name.to_owned(),
                });
            }
        }
        Ok(install)
    }

    /// 使用调用方给出的目录；未给出时通过 Steam 库自动查找。
    pub fn locate(explicit: Option<&Path>) -> Result<Self, GameError> {
        match explicit {
            Some(dir) => Self::from_dir(dir),
            None => Self::discover(),
        }
    }

    /// 从注册表 `HKCU\Software\Valve\Steam\SteamPath` 出发，在所有 Steam 库中查找游戏。
    pub fn discover() -> Result<Self, GameError> {
        let steam = sys::read_current_user_string(STEAM_KEY, STEAM_PATH_VALUE)
            .map_err(|code| GameError::SteamNotFound {
                reason: format!("读取注册表失败（错误码 {code}）"),
            })?
            .filter(|p| !p.is_empty())
            .ok_or_else(|| GameError::SteamNotFound {
                reason: "注册表中没有 SteamPath".to_owned(),
            })?;
        let libraries = steam_libraries(Path::new(&steam))?;
        let dir = find_game_dir(&libraries)?;
        Self::from_dir(&dir)
    }
}

/// Steam 安装目录本身以及 `steamapps/libraryfolders.vdf` 列出的全部库（去重）。
pub fn steam_libraries(steam: &Path) -> Result<Vec<PathBuf>, GameError> {
    let mut libraries = vec![steam.to_path_buf()];
    let vdf = steam.join("steamapps").join("libraryfolders.vdf");
    if vdf.is_file() {
        let size = fs::metadata(&vdf).map_err(io_error(&vdf))?.len();
        if size > MAX_VDF_BYTES {
            return Err(GameError::LibraryFolders {
                path: vdf,
                reason: format!("文件大小 {size} 超过上限"),
            });
        }
        let text = fs::read_to_string(&vdf).map_err(io_error(&vdf))?;
        let paths = parse_library_folders(&text).map_err(|reason| GameError::LibraryFolders {
            path: vdf.clone(),
            reason,
        })?;
        libraries.extend(paths);
    }
    let mut seen = HashSet::new();
    libraries.retain(|p| seen.insert(normalize(p)));
    Ok(libraries)
}

/// 在各库的 `steamapps/common/` 下查找同时包含 `Deskrawl.exe` 与 `GameAssembly.dll` 的目录；
/// 恰好找到一个才返回。
pub fn find_game_dir(libraries: &[PathBuf]) -> Result<PathBuf, GameError> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for library in libraries {
        let common = library.join("steamapps").join("common");
        let Ok(entries) = fs::read_dir(&common) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.join(GAME_EXE).is_file()
                && dir.join(GAME_ASSEMBLY).is_file()
                && seen.insert(normalize(&dir))
            {
                found.push(dir);
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(GameError::GameNotFound {
            searched: libraries.to_vec(),
        }),
        _ => Err(GameError::GameAmbiguous { candidates: found }),
    }
}

fn normalize(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

#[derive(Debug)]
enum Vdf {
    Text(String),
    Object(Vec<(String, Vdf)>),
}

/// 从 Steam 应用清单读取游戏的 build ID。
///
/// 游戏目录必须形如 `<库>/steamapps/common/<目录名>`。在 `<库>/steamapps` 下的全部
/// `appmanifest_*.acf` 中，取 `installdir` 与目录名相同（不区分大小写）的清单的 `buildid`。
/// 没有或多于一个匹配的清单、`buildid` 不是 1–20 位十进制数字时返回 `None`。
pub fn steam_build_id(game_dir: &Path) -> Option<String> {
    match matching_manifests(game_dir)?.as_slice() {
        [manifest] => manifest.build.clone().filter(|b| is_decimal(b, 20)),
        _ => None,
    }
}

/// 从 Steam 应用清单读取游戏的 AppID。
///
/// 清单的查找方式与 [`steam_build_id`] 相同。`appid` 必须是 1–10 位十进制数字、不超过
/// `u32`，并且与文件名 `appmanifest_<AppID>.acf` 中的数字一致；没有或多于一个匹配的清单、
/// 任何一项不符时返回 `None`，不猜测。
pub fn steam_app_id(game_dir: &Path) -> Option<u32> {
    match matching_manifests(game_dir)?.as_slice() {
        [manifest] => {
            let app_id = manifest.app_id.as_deref().filter(|a| is_decimal(a, 10))?;
            (app_id == manifest.file_app_id)
                .then(|| app_id.parse().ok())
                .flatten()
        }
        _ => None,
    }
}

/// `<库>/steamapps` 下 `installdir` 与游戏目录名相同的全部清单。
fn matching_manifests(game_dir: &Path) -> Option<Vec<AppManifest>> {
    let dir_name = game_dir.file_name()?.to_str()?;
    let common = game_dir.parent()?;
    if !common.file_name()?.to_str()?.eq_ignore_ascii_case("common") {
        return None;
    }
    let steamapps = common.parent()?;
    let mut found = Vec::new();
    for entry in fs::read_dir(steamapps).ok()?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let Some(file_app_id) = lower
            .strip_prefix("appmanifest_")
            .and_then(|rest| rest.strip_suffix(".acf"))
        else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_VDF_BYTES {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(mut manifest) = parse_app_manifest(&text)
            && manifest.install_dir.eq_ignore_ascii_case(dir_name)
        {
            manifest.file_app_id = file_app_id.to_owned();
            found.push(manifest);
        }
    }
    Some(found)
}

fn is_decimal(text: &str, max_len: usize) -> bool {
    (1..=max_len).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// `appmanifest_*.acf` 中用到的字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AppManifest {
    /// `installdir`。
    pub install_dir: String,
    /// `buildid`。
    pub build: Option<String>,
    /// `appid`。
    pub app_id: Option<String>,
    /// 文件名中的 AppID（由调用方填写）。
    pub file_app_id: String,
}

/// 解析 `appmanifest_*.acf`。`installdir` 是必需字段。
pub(crate) fn parse_app_manifest(text: &str) -> Result<AppManifest, String> {
    let entries = parse_vdf_root(text, "AppState")?;
    let field = |name: &str| {
        entries.iter().find_map(|(k, v)| match v {
            Vdf::Text(value) if k.eq_ignore_ascii_case(name) => Some(value.clone()),
            _ => None,
        })
    };
    Ok(AppManifest {
        install_dir: field("installdir").ok_or("缺少 installdir")?,
        build: field("buildid"),
        app_id: field("appid"),
        file_app_id: String::new(),
    })
}

/// 解析根键为 `root`（不区分大小写）的 VDF 文本，返回根对象的条目。
fn parse_vdf_root(text: &str, root: &str) -> Result<Vec<(String, Vdf)>, String> {
    let mut tokens = Tokenizer {
        chars: text.trim_start_matches('\u{feff}').chars().peekable(),
    };
    let key = match tokens.next()? {
        Some(Token::Text(key)) => key,
        _ => return Err("缺少根键".to_owned()),
    };
    if !key.eq_ignore_ascii_case(root) {
        return Err(format!("根键 {key} 不是 {root}"));
    }
    let Some(Token::Open) = tokens.next()? else {
        return Err("根键后缺少 {".to_owned());
    };
    let Vdf::Object(entries) = parse_object(&mut tokens, 1)? else {
        return Err("根值不是对象".to_owned());
    };
    Ok(entries)
}

/// 解析 `libraryfolders.vdf`，返回其中的库路径。兼容新格式（`"0" { "path" "..." }`）
/// 与旧格式（`"1" "D:\\SteamLibrary"`）。
pub(crate) fn parse_library_folders(text: &str) -> Result<Vec<PathBuf>, String> {
    let entries = parse_vdf_root(text, "libraryfolders")?;
    let mut paths = Vec::new();
    for (key, value) in entries {
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        match value {
            Vdf::Text(path) if !path.is_empty() => paths.push(PathBuf::from(path)),
            Vdf::Object(fields) => {
                if let Some((_, Vdf::Text(path))) =
                    fields.iter().find(|(k, _)| k.eq_ignore_ascii_case("path"))
                    && !path.is_empty()
                {
                    paths.push(PathBuf::from(path));
                }
            }
            Vdf::Text(_) => {}
        }
    }
    Ok(paths)
}

fn parse_object(tokens: &mut Tokenizer<'_>, depth: u32) -> Result<Vdf, String> {
    if depth > MAX_VDF_DEPTH {
        return Err("嵌套过深".to_owned());
    }
    let mut entries = Vec::new();
    loop {
        match tokens.next()? {
            Some(Token::Close) => return Ok(Vdf::Object(entries)),
            Some(Token::Text(key)) => {
                let value = match tokens.next()? {
                    Some(Token::Text(value)) => Vdf::Text(value),
                    Some(Token::Open) => parse_object(tokens, depth + 1)?,
                    _ => return Err(format!("键 {key} 缺少值")),
                };
                entries.push((key, value));
            }
            Some(Token::Open) => return Err("意外的 {".to_owned()),
            None => return Err("对象未闭合".to_owned()),
        }
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

struct Tokenizer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl Tokenizer<'_> {
    fn next(&mut self) -> Result<Option<Token>, String> {
        loop {
            match self.chars.next() {
                None => return Ok(None),
                Some(c) if c.is_whitespace() => {}
                Some('/') if self.chars.peek() == Some(&'/') => {
                    for c in self.chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                Some('{') => return Ok(Some(Token::Open)),
                Some('}') => return Ok(Some(Token::Close)),
                Some('"') => {
                    let mut text = String::new();
                    loop {
                        match self.chars.next() {
                            None => return Err("字符串未闭合".to_owned()),
                            Some('"') => break,
                            Some('\\') => match self.chars.next() {
                                Some('n') => text.push('\n'),
                                Some('t') => text.push('\t'),
                                Some(c) => text.push(c),
                                None => return Err("转义序列不完整".to_owned()),
                            },
                            Some(c) => text.push(c),
                        }
                    }
                    return Ok(Some(Token::Text(text)));
                }
                Some(c) => return Err(format!("意外的字符 {c:?}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("deskrawl-game-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_game(dir: &Path) {
        fs::create_dir_all(dir.join("Deskrawl_Data/il2cpp_data/Metadata")).unwrap();
        for file in [GAME_EXE, GAME_ASSEMBLY, UNITY_PLAYER, GLOBAL_METADATA] {
            fs::write(dir.join(file), b"x").unwrap();
        }
    }

    #[test]
    fn parses_new_and_old_library_formats() {
        let new = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
		"apps" { "1" "2" }
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
	}
}"#;
        assert_eq!(
            parse_library_folders(new).unwrap(),
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
        let old = "\u{feff}\"LibraryFolders\" { \"TimeNextStatsReport\" \"123\" // 注释\n \"1\" \"E:\\\\Games\" }";
        assert_eq!(
            parse_library_folders(old).unwrap(),
            vec![PathBuf::from(r"E:\Games")]
        );
    }

    #[test]
    fn rejects_malformed_library_files() {
        for bad in [
            "",
            "\"other\" { }",
            "\"libraryfolders\" { \"0\" ",
            "\"libraryfolders\" { \"0\" { \"path\" \"x }",
            "\"libraryfolders\" x",
            "\"libraryfolders\" { { } }",
        ] {
            assert!(parse_library_folders(bad).is_err(), "{bad:?} 应失败");
        }
        let deep = format!(
            "\"libraryfolders\" {}{}",
            "{ \"a\" ".repeat(40),
            "}".repeat(41)
        );
        assert!(parse_library_folders(&deep).is_err());
    }

    #[test]
    fn finds_exactly_one_game_across_libraries() {
        let tmp = TempDir::new();
        let steam = tmp.0.join("Steam");
        let lib = tmp.0.join("Lib2");
        fs::create_dir_all(steam.join("steamapps/common/Other")).unwrap();
        make_game(&lib.join("steamapps/common/Deskrawl"));
        let vdf = format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
            steam.display().to_string().replace('\\', "\\\\"),
            lib.display().to_string().replace('\\', "\\\\"),
        );
        fs::write(steam.join("steamapps/libraryfolders.vdf"), vdf).unwrap();

        let libraries = steam_libraries(&steam).unwrap();
        assert_eq!(libraries.len(), 2, "Steam 目录与 vdf 中的同一路径应去重");
        let dir = find_game_dir(&libraries).unwrap();
        assert_eq!(dir, lib.join("steamapps/common/Deskrawl"));
        let install = GameInstall::from_dir(&dir).unwrap();
        assert!(install.global_metadata.ends_with("global-metadata.dat"));

        make_game(&steam.join("steamapps/common/DeskrawlCopy"));
        assert!(matches!(
            find_game_dir(&libraries),
            Err(GameError::GameAmbiguous { candidates }) if candidates.len() == 2
        ));
        assert!(matches!(
            find_game_dir(&[tmp.0.join("nowhere")]),
            Err(GameError::GameNotFound { .. })
        ));
    }

    #[test]
    fn parses_app_manifest_fields() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"1\"\n\t\"installdir\"\t\t\"Deskrawl\"\n\t\"buildid\"\t\t\"123456\"\n\t\"UserConfig\" { \"language\" \"x\" }\n}\n";
        let manifest = parse_app_manifest(text).unwrap();
        assert_eq!(manifest.install_dir, "Deskrawl");
        assert_eq!(manifest.build.as_deref(), Some("123456"));
        assert_eq!(manifest.app_id.as_deref(), Some("1"));
        let bare = parse_app_manifest("\"AppState\" { \"installdir\" \"D\" }").unwrap();
        assert_eq!((bare.build, bare.app_id), (None, None));
        assert!(parse_app_manifest("\"AppState\" { \"buildid\" \"1\" }").is_err());
        assert!(parse_app_manifest("\"Other\" { }").is_err());
    }

    #[test]
    fn reads_app_id_from_matching_manifest_only() {
        let tmp = TempDir::new();
        let steamapps = tmp.0.join("steamapps");
        let game = steamapps.join("common").join("Deskrawl");
        make_game(&game);
        let manifest = |app: &str, dir: &str| {
            format!("\"AppState\" {{ \"appid\" \"{app}\" \"installdir\" \"{dir}\" }}")
        };
        assert_eq!(steam_app_id(&game), None);
        fs::write(steamapps.join("appmanifest_7.acf"), manifest("7", "Other")).unwrap();
        assert_eq!(steam_app_id(&game), None);
        fs::write(
            steamapps.join("appmanifest_4242.acf"),
            manifest("4242", "deskrawl"),
        )
        .unwrap();
        assert_eq!(steam_app_id(&game), Some(4242));
        assert_eq!(steam_build_id(&game), None, "没有 buildid");
        fs::write(
            steamapps.join("appmanifest_4242.acf"),
            manifest("4243", "Deskrawl"),
        )
        .unwrap();
        assert_eq!(steam_app_id(&game), None, "与文件名不一致");
        for bad in ["", "x1", "99999999999", "4294967296"] {
            fs::write(
                steamapps.join("appmanifest_4242.acf"),
                manifest(bad, "Deskrawl"),
            )
            .unwrap();
            assert_eq!(steam_app_id(&game), None, "{bad:?}");
        }
        fs::write(
            steamapps.join("appmanifest_4242.acf"),
            manifest("4242", "Deskrawl"),
        )
        .unwrap();
        fs::write(
            steamapps.join("appmanifest_5.acf"),
            manifest("5", "Deskrawl"),
        )
        .unwrap();
        assert_eq!(steam_app_id(&game), None, "多个匹配时不猜测");
        assert_eq!(steam_app_id(&tmp.0), None);
    }

    #[test]
    fn reads_build_id_from_matching_manifest_only() {
        let tmp = TempDir::new();
        let steamapps = tmp.0.join("steamapps");
        let game = steamapps.join("common").join("Deskrawl");
        make_game(&game);
        let manifest = |dir: &str, build: &str| {
            format!("\"AppState\" {{ \"installdir\" \"{dir}\" \"buildid\" \"{build}\" }}")
        };
        assert_eq!(steam_build_id(&game), None);
        fs::write(steamapps.join("appmanifest_2.acf"), manifest("Other", "9")).unwrap();
        assert_eq!(steam_build_id(&game), None);
        fs::write(
            steamapps.join("appmanifest_1.acf"),
            manifest("deskrawl", "42"),
        )
        .unwrap();
        assert_eq!(steam_build_id(&game).as_deref(), Some("42"));
        fs::write(
            steamapps.join("appmanifest_3.acf"),
            manifest("Deskrawl", "43"),
        )
        .unwrap();
        assert_eq!(steam_build_id(&game), None, "多个匹配时不猜测");
        fs::remove_file(steamapps.join("appmanifest_3.acf")).unwrap();
        fs::write(
            steamapps.join("appmanifest_1.acf"),
            manifest("Deskrawl", "4x"),
        )
        .unwrap();
        assert_eq!(steam_build_id(&game), None);
        assert_eq!(steam_build_id(&tmp.0), None);
    }

    #[test]
    fn explicit_dir_must_contain_key_files() {
        let tmp = TempDir::new();
        make_game(&tmp.0);
        assert_eq!(GameInstall::locate(Some(&tmp.0)).unwrap().root, tmp.0);
        fs::remove_file(tmp.0.join(GLOBAL_METADATA)).unwrap();
        assert!(matches!(
            GameInstall::from_dir(&tmp.0),
            Err(GameError::InvalidGameDir { missing, .. }) if missing == GLOBAL_METADATA
        ));
    }
}
