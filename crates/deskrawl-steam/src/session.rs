//! Steam 会话：Cookie、SteamID 与加密的会话文件（`docs/steam-spec.md` 第 2 节）。

use std::fmt;

use deskrawl_store::{SecretDocument, Store, UtcTime};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::SteamError;

/// 登录 Cookie 名。
pub const LOGIN_COOKIE: &str = "steamLoginSecure";
/// 会话 Cookie 名，也是表单字段 `sessionid` 的值来源。
pub const SESSION_COOKIE: &str = "sessionid";
/// 会话文件内容的 schema。
pub const SESSION_SCHEMA: u32 = 1;

const MAX_COOKIE_LEN: usize = 4096;

/// SteamID64。没有实现 `Display`，避免被无意写进日志；需要全文时用 [`SteamId::digits`]。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SteamId(u64);

impl SteamId {
    /// 解析 17 位十进制数字。
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() == 17 && text.bytes().all(|b| b.is_ascii_digit()) {
            text.parse().ok().map(Self)
        } else {
            None
        }
    }

    /// 从 `steamLoginSecure` 的值中取出：`%7C%7C`（不区分大小写）或 `||` 之前的部分。
    pub fn from_login_cookie(value: &str) -> Option<Self> {
        let lower = value.to_ascii_lowercase();
        let end = [lower.find("%7c%7c"), lower.find("||")]
            .into_iter()
            .flatten()
            .min()?;
        Self::parse(&value[..end])
    }

    /// 17 位数字全文。只用于请求地址，不得写入日志或回执。
    pub fn digits(self) -> String {
        format!("{:017}", self.0)
    }

    /// 只显示末 4 位，例如 `*************1234`。
    pub fn masked(self) -> String {
        let digits = self.digits();
        format!("{}{}", "*".repeat(13), &digits[13..])
    }
}

impl fmt::Debug for SteamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SteamId({})", self.masked())
    }
}

/// 已登录的 Steam 会话。`Debug` 只显示打码的 SteamID；Cookie 在丢弃时清零。
#[derive(Clone)]
pub struct SteamSession {
    steam_id: SteamId,
    login_secure: Zeroizing<String>,
    session_id: Zeroizing<String>,
    created_at: String,
}

impl fmt::Debug for SteamSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SteamSession")
            .field("steam_id", &self.steam_id)
            .field("cookies", &"***")
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionFile {
    schema: u32,
    steam_id: String,
    cookies: SessionCookies,
    created_at: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionCookies {
    #[serde(rename = "steamLoginSecure")]
    login_secure: String,
    #[serde(rename = "sessionid")]
    session_id: String,
}

impl Drop for SessionFile {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.cookies.login_secure.zeroize();
        self.cookies.session_id.zeroize();
    }
}

impl SteamSession {
    /// 由两个 Cookie 建立会话；SteamID 从 `steamLoginSecure` 解析。
    pub fn new(
        login_secure: &str,
        session_id: &str,
        created_at: UtcTime,
    ) -> Result<Self, SteamError> {
        check_cookie(LOGIN_COOKIE, login_secure)?;
        check_cookie(SESSION_COOKIE, session_id)?;
        let steam_id = SteamId::from_login_cookie(login_secure).ok_or_else(|| {
            SteamError::Session("无法从 steamLoginSecure 解析出 17 位 SteamID".to_owned())
        })?;
        Ok(Self {
            steam_id,
            login_secure: Zeroizing::new(login_secure.to_owned()),
            session_id: Zeroizing::new(session_id.to_owned()),
            created_at: created_at.to_rfc3339(),
        })
    }

    /// 从登录窗口读到的 Cookie 中建立会话。两个 Cookie 尚未都出现时返回 `Ok(None)`；
    /// 同名 Cookie 取最后一个非空值。
    pub fn from_cookies<'a, I>(cookies: I, now: UtcTime) -> Result<Option<Self>, SteamError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut login = None;
        let mut session = None;
        for (name, value) in cookies {
            if value.is_empty() {
                continue;
            }
            if name == LOGIN_COOKIE {
                login = Some(value);
            } else if name == SESSION_COOKIE {
                session = Some(value);
            }
        }
        match (login, session) {
            (Some(login), Some(session)) => Self::new(login, session, now).map(Some),
            _ => Ok(None),
        }
    }

    /// SteamID。
    pub fn steam_id(&self) -> SteamId {
        self.steam_id
    }

    /// 建立时间（RFC 3339）。
    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(crate) fn cookie_header(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "{LOGIN_COOKIE}={}; {SESSION_COOKIE}={}",
            self.login_secure.as_str(),
            self.session_id.as_str()
        ))
    }

    /// 会话文件明文：`{schema:1, steam_id, cookies:{steamLoginSecure, sessionid}, created_at}`。
    pub fn to_json(&self) -> Result<Zeroizing<Vec<u8>>, SteamError> {
        let file = SessionFile {
            schema: SESSION_SCHEMA,
            steam_id: self.steam_id.digits(),
            cookies: SessionCookies {
                login_secure: self.login_secure.as_str().to_owned(),
                session_id: self.session_id.as_str().to_owned(),
            },
            created_at: self.created_at.clone(),
        };
        serde_json::to_vec(&file)
            .map(Zeroizing::new)
            .map_err(|e| SteamError::Session(format!("无法序列化会话：{e}")))
    }

    /// 解析会话文件明文；字段、schema 或 SteamID 不一致时报错（原因不含内容）。
    pub fn from_json(bytes: &[u8]) -> Result<Self, SteamError> {
        let file: SessionFile = serde_json::from_slice(bytes).map_err(|e| {
            SteamError::Session(format!(
                "会话文件格式不符（第 {} 行第 {} 列）",
                e.line(),
                e.column()
            ))
        })?;
        if file.schema != SESSION_SCHEMA {
            return Err(SteamError::Session(format!(
                "会话文件 schema {} 不受支持",
                file.schema
            )));
        }
        let created_at = UtcTime::parse_rfc3339(&file.created_at)
            .ok_or_else(|| SteamError::Session("created_at 不是有效时间".to_owned()))?;
        let session = Self::new(
            &file.cookies.login_secure,
            &file.cookies.session_id,
            created_at,
        )?;
        if SteamId::parse(&file.steam_id) != Some(session.steam_id) {
            return Err(SteamError::Session(
                "steam_id 与 steamLoginSecure 不一致".to_owned(),
            ));
        }
        Ok(session)
    }

    /// 读取加密的会话文件；不存在时返回 `None`。
    pub fn load(store: &Store) -> Result<Option<Self>, SteamError> {
        match store.load_secret(SecretDocument::SteamSession)? {
            None => Ok(None),
            Some(bytes) => Self::from_json(&bytes).map(Some),
        }
    }

    /// 加密后原子写入会话文件。
    pub fn save(&self, store: &Store) -> Result<(), SteamError> {
        let bytes = self.to_json()?;
        store.save_secret(SecretDocument::SteamSession, &bytes)?;
        Ok(())
    }

    /// 删除会话文件；返回文件原先是否存在。
    pub fn delete(store: &Store) -> Result<bool, SteamError> {
        Ok(store.delete_secret(SecretDocument::SteamSession)?)
    }
}

/// Cookie 值只允许 RFC 6265 的 cookie-octet，长度 1–4096。
fn check_cookie(name: &str, value: &str) -> Result<(), SteamError> {
    let ok = !value.is_empty()
        && value.len() <= MAX_COOKIE_LEN
        && value
            .bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E));
    if ok {
        Ok(())
    } else {
        Err(SteamError::Session(format!(
            "Cookie {name} 为空、过长或含非法字符"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 虚构的 SteamID 与 Cookie，只用于测试。
    const ID: &str = "76561190000001234";
    const LOGIN: &str = "76561190000001234%7C%7CeyJmYWtlIjoidGVzdCJ9.fake.signature";
    const SESSION: &str = "0123456789abcdef01234567";

    fn now() -> UtcTime {
        UtcTime::parse_rfc3339("2026-12-25T08:00:00.000Z").unwrap()
    }

    #[test]
    fn steam_id_must_be_17_digits() {
        assert!(SteamId::parse(ID).is_some());
        for bad in [
            "",
            "7656119000000123",
            "765611900000012345",
            "7656119000000123x",
            "+6561190000001234",
        ] {
            assert!(SteamId::parse(bad).is_none(), "{bad}");
        }
        assert_eq!(
            SteamId::parse("00000000000000001").unwrap().digits(),
            "00000000000000001"
        );
    }

    #[test]
    fn steam_id_from_login_cookie() {
        let id = SteamId::parse(ID).unwrap();
        assert_eq!(SteamId::from_login_cookie(LOGIN), Some(id));
        assert_eq!(
            SteamId::from_login_cookie(&format!("{ID}%7c%7cabc")),
            Some(id)
        );
        assert_eq!(SteamId::from_login_cookie(&format!("{ID}||abc")), Some(id));
        assert_eq!(SteamId::from_login_cookie(ID), None);
        assert_eq!(SteamId::from_login_cookie("1234%7C%7Cabc"), None);
        assert_eq!(SteamId::from_login_cookie("%7C%7Cabc"), None);
    }

    #[test]
    fn masked_shows_only_last_four_digits() {
        let id = SteamId::parse(ID).unwrap();
        assert_eq!(id.masked(), "*************1234");
        assert_eq!(format!("{id:?}"), "SteamId(*************1234)");
    }

    #[test]
    fn from_cookies_waits_for_both() {
        let none =
            SteamSession::from_cookies([("sessionid", SESSION), ("other", "x")], now()).unwrap();
        assert!(none.is_none());
        let empty =
            SteamSession::from_cookies([(LOGIN_COOKIE, ""), (SESSION_COOKIE, SESSION)], now())
                .unwrap();
        assert!(empty.is_none());
        let session = SteamSession::from_cookies(
            [
                ("browserid", "1"),
                (LOGIN_COOKIE, LOGIN),
                (SESSION_COOKIE, SESSION),
            ],
            now(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(session.steam_id().digits(), ID);
        assert_eq!(session.created_at(), "2026-12-25T08:00:00.000Z");
        let bad =
            SteamSession::from_cookies([(LOGIN_COOKIE, "abc"), (SESSION_COOKIE, SESSION)], now());
        assert!(matches!(bad, Err(SteamError::Session(_))));
    }

    #[test]
    fn cookie_values_are_validated() {
        for bad in ["", "a b", "a;b", "a,b", "a\"b", "a\\b", "中"] {
            assert!(SteamSession::new(LOGIN, bad, now()).is_err(), "{bad:?}");
        }
        assert!(SteamSession::new(LOGIN, &"a".repeat(4097), now()).is_err());
    }

    #[test]
    fn debug_and_errors_do_not_leak_secrets() {
        let session = SteamSession::new(LOGIN, SESSION, now()).unwrap();
        let text = format!("{session:?}");
        assert!(!text.contains(SESSION) && !text.contains("fake.signature") && !text.contains(ID));
        assert!(text.contains("1234"));
        let err = SteamSession::new("bad%7C%7Csecret-value", SESSION, now()).unwrap_err();
        assert!(!err.to_string().contains("secret-value"));
    }

    #[test]
    fn json_round_trip_and_validation() {
        let session = SteamSession::new(LOGIN, SESSION, now()).unwrap();
        let bytes = session.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "schema": 1,
                "steam_id": ID,
                "cookies": {"steamLoginSecure": LOGIN, "sessionid": SESSION},
                "created_at": "2026-12-25T08:00:00.000Z",
            })
        );
        let back = SteamSession::from_json(&bytes).unwrap();
        assert_eq!(back.steam_id(), session.steam_id());
        assert_eq!(
            back.cookie_header().as_str(),
            session.cookie_header().as_str()
        );

        let mut wrong = value.clone();
        wrong["steam_id"] = serde_json::json!("76561190000009999");
        assert!(SteamSession::from_json(&serde_json::to_vec(&wrong).unwrap()).is_err());
        let mut wrong = value.clone();
        wrong["schema"] = serde_json::json!(2);
        assert!(SteamSession::from_json(&serde_json::to_vec(&wrong).unwrap()).is_err());
        let mut wrong = value;
        wrong["extra"] = serde_json::json!(1);
        let err = SteamSession::from_json(&serde_json::to_vec(&wrong).unwrap()).unwrap_err();
        assert!(!err.to_string().contains(SESSION));
        assert!(SteamSession::from_json(b"not json").is_err());
    }

    #[test]
    fn cookie_header_has_both_cookies() {
        let session = SteamSession::new(LOGIN, SESSION, now()).unwrap();
        assert_eq!(
            session.cookie_header().as_str(),
            format!("steamLoginSecure={LOGIN}; sessionid={SESSION}")
        );
        assert_eq!(session.session_id(), SESSION);
    }
}
