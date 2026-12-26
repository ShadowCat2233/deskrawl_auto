//! Steam 社区的请求（`docs/steam-spec.md` 第 2–5 节）。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use deskrawl_core::market::MAX_PRICE;
use reqwest::header::{CONTENT_TYPE, COOKIE, HeaderValue, REFERER};
use reqwest::{RequestBuilder, StatusCode, Url};
use serde_json::Value;

use crate::error::SteamError;
use crate::http::{self, BACKOFF, Limiter, MIN_INTERVAL, STEAM_BASE, TlsRoots};
use crate::model::{
    self, Listing, Quote, SellOutcome, SteamInventory, parse_inventory_page, parse_listings,
    parse_quote,
};
use crate::session::SteamSession;
use crate::wallet::{WalletInfo, parse_wallet_info};

/// 库存最多读取的页数。
pub const MAX_INVENTORY_PAGES: u32 = 10;
/// 每页数量。
pub const INVENTORY_PAGE_SIZE: u32 = 1000;
/// 库存响应体上限。
const MAX_INVENTORY_BYTES: usize = 16 * 1024 * 1024;
/// 其他响应体上限。
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// 是否处于离线状态（离线模式或网络已关闭）。每次请求前都会询问。
pub type OfflineProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// 客户端参数。
#[derive(Debug, Clone)]
pub struct SteamConfig {
    /// 基础地址；只能是 `https://steamcommunity.com[:端口]/`（端口只用于测试）。
    pub base: Url,
    /// `User-Agent`。
    pub user_agent: String,
    /// TLS 信任来源。
    pub roots: TlsRoots,
    /// 把主机名解析到固定地址（测试中指向本地服务器）。
    pub resolve: Vec<(String, SocketAddr)>,
    /// 全局最小请求间隔。
    pub min_interval: Duration,
    /// 收到 429 后的退避时长。
    pub backoff: Duration,
    /// 库存请求的语言参数 `l`。
    pub language: String,
}

impl SteamConfig {
    /// 正式参数：`User-Agent` 为 `deskrawl_auto/<版本>`，系统证书，3 秒间隔，60 秒退避。
    pub fn official(version: &str) -> Result<Self, SteamError> {
        Ok(Self {
            base: Url::parse(STEAM_BASE).map_err(|e| SteamError::InvalidInput(e.to_string()))?,
            user_agent: format!("deskrawl_auto/{version}"),
            roots: TlsRoots::Platform,
            resolve: Vec::new(),
            min_interval: MIN_INTERVAL,
            backoff: BACKOFF,
            language: "schinese".to_owned(),
        })
    }
}

/// Steam 社区客户端。可克隆，克隆共享同一个限速器。
#[derive(Clone)]
pub struct SteamClient {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    base: Url,
    language: String,
    limiter: Limiter,
    offline: OfflineProbe,
}

/// 一次请求的会话约束。
#[derive(Clone, Copy)]
enum Auth<'a> {
    None,
    Session(&'a SteamSession),
}

impl SteamClient {
    /// 建立客户端；`offline` 为真时所有方法返回 [`SteamError::Offline`] 且不连接。
    pub fn new(config: SteamConfig, offline: OfflineProbe) -> Result<Self, SteamError> {
        http::check_base(&config.base).map_err(SteamError::InvalidInput)?;
        let client = http::build_client(&config.user_agent, &config.roots, &config.resolve)
            .map_err(SteamError::InvalidInput)?;
        Ok(Self {
            inner: Arc::new(Inner {
                http: client,
                base: config.base,
                language: config.language,
                limiter: Limiter::new(config.min_interval, config.backoff),
                offline,
            }),
        })
    }

    /// 当前是否离线。
    pub fn is_offline(&self) -> bool {
        (self.inner.offline)()
    }

    /// 429 退避的剩余时间。
    pub async fn backoff_remaining(&self) -> Option<Duration> {
        self.inner.limiter.backoff_remaining().await
    }

    fn url(&self, path: &str) -> Result<Url, SteamError> {
        self.inner
            .base
            .join(path)
            .map_err(|e| SteamError::InvalidInput(format!("地址无效：{e}")))
    }

    /// 读取自己的库存：`more_items` 为真时用 `last_assetid` 继续，最多 [`MAX_INVENTORY_PAGES`] 页。
    pub async fn inventory(
        &self,
        session: &SteamSession,
        app_id: u32,
    ) -> Result<SteamInventory, SteamError> {
        let mut items = Vec::new();
        let mut start: Option<String> = None;
        let mut pages = 0;
        let mut total = None;
        loop {
            let value = self
                .inventory_page(session, app_id, INVENTORY_PAGE_SIZE, start.as_deref())
                .await?;
            pages += 1;
            let page = parse_inventory_page(&value).map_err(|reason| SteamError::Parse {
                endpoint: "inventory",
                reason,
            })?;
            total = total.or(page.total);
            items.extend(page.items);
            match (page.more, page.last_assetid) {
                (true, Some(last)) if pages < MAX_INVENTORY_PAGES => start = Some(last),
                (more, _) => {
                    return Ok(SteamInventory {
                        app_id,
                        items,
                        pages,
                        truncated: more,
                        total,
                    });
                }
            }
        }
    }

    /// 检查会话是否有效：请求一页（1 件）库存，401/403 或被重定向到登录页即为失效。
    pub async fn check_session(
        &self,
        session: &SteamSession,
        app_id: u32,
    ) -> Result<bool, SteamError> {
        match self.inventory_page(session, app_id, 1, None).await {
            Ok(_) => Ok(true),
            Err(SteamError::SessionInvalid) => Ok(false),
            Err(other) => Err(other),
        }
    }

    /// 只读请求 `steamcommunity.com/market/` 页面并解析账号真实钱包币种与动态费率（M10c）。
    pub async fn wallet_info(&self, session: &SteamSession) -> Result<WalletInfo, SteamError> {
        let url = self.url("market/")?;
        let request = self.inner.http.get(url);
        let (status, body) = self
            .send(
                "market_wallet",
                request,
                Auth::Session(session),
                MAX_BODY_BYTES,
            )
            .await?;
        if status != StatusCode::OK {
            return Err(SteamError::Http {
                endpoint: "market_wallet",
                status: status.as_u16(),
            });
        }
        let html = std::str::from_utf8(&body).map_err(|_| SteamError::Parse {
            endpoint: "market_wallet",
            reason: "响应不是 UTF-8".to_owned(),
        })?;
        parse_wallet_info(html).map_err(|reason| SteamError::Parse {
            endpoint: "market_wallet",
            reason,
        })
    }

    async fn inventory_page(
        &self,
        session: &SteamSession,
        app_id: u32,
        count: u32,
        start: Option<&str>,
    ) -> Result<Value, SteamError> {
        let path = format!("inventory/{}/{app_id}/2", session.steam_id().digits());
        let mut url = self.url(&path)?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("l", &self.inner.language);
            query.append_pair("count", &count.to_string());
            if let Some(start) = start {
                query.append_pair("start_assetid", start);
            }
        }
        let request = self.inner.http.get(url);
        let (status, body) = self
            .send(
                "inventory",
                request,
                Auth::Session(session),
                MAX_INVENTORY_BYTES,
            )
            .await?;
        if status != StatusCode::OK {
            return Err(SteamError::Http {
                endpoint: "inventory",
                status: status.as_u16(),
            });
        }
        json("inventory", &body)
    }

    /// 查询公开行情（不带 Cookie）。调用方负责只查询库存中出现过的市场名称。
    pub async fn quote(
        &self,
        app_id: u32,
        currency: u32,
        market_hash_name: &str,
    ) -> Result<Quote, SteamError> {
        if market_hash_name.is_empty() || market_hash_name.chars().count() > 256 {
            return Err(SteamError::InvalidInput("市场名称为空或过长".to_owned()));
        }
        let mut url = self.url("market/priceoverview/")?;
        url.query_pairs_mut()
            .append_pair("appid", &app_id.to_string())
            .append_pair("currency", &currency.to_string())
            .append_pair("market_hash_name", market_hash_name);
        let request = self.inner.http.get(url);
        let (status, body) = self
            .send("priceoverview", request, Auth::None, MAX_BODY_BYTES)
            .await?;
        // 没有行情时 Steam 可能返回 500 与 `{"success":false}`。
        if status != StatusCode::OK && status != StatusCode::INTERNAL_SERVER_ERROR {
            return Err(SteamError::Http {
                endpoint: "priceoverview",
                status: status.as_u16(),
            });
        }
        let value = json("priceoverview", &body).map_err(|e| {
            if status == StatusCode::OK {
                e
            } else {
                SteamError::Http {
                    endpoint: "priceoverview",
                    status: status.as_u16(),
                }
            }
        })?;
        parse_quote(market_hash_name, &value).map_err(|reason| SteamError::Parse {
            endpoint: "priceoverview",
            reason,
        })
    }

    /// 上架一件物品：`price` 为卖家实得（最小货币单位）。
    pub async fn sell(
        &self,
        session: &SteamSession,
        app_id: u32,
        contextid: &str,
        assetid: &str,
        price: u64,
    ) -> Result<SellOutcome, SteamError> {
        if !is_id(contextid) || !is_id(assetid) {
            return Err(SteamError::InvalidInput(
                "assetid 或 contextid 不是数字".to_owned(),
            ));
        }
        if price == 0 || price > MAX_PRICE {
            return Err(SteamError::InvalidInput("卖家实得超出范围".to_owned()));
        }
        let url = self.url("market/sellitem/")?;
        let referer = self.url(&format!(
            "profiles/{}/inventory/",
            session.steam_id().digits()
        ))?;
        let body = form(&[
            ("sessionid", session.session_id()),
            ("appid", &app_id.to_string()),
            ("contextid", contextid),
            ("assetid", assetid),
            ("amount", "1"),
            ("price", &price.to_string()),
        ]);
        let request = self.post_form(url, &referer, body)?;
        let (status, body) = self
            .send("sellitem", request, Auth::Session(session), MAX_BODY_BYTES)
            .await?;
        // 失败时 Steam 常以 500/502 返回 `{"success":false,"message":...}`。
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) if value.is_object() => match model::parse_sell(&value) {
                Ok(outcome) if status == StatusCode::OK => Ok(outcome),
                Ok(_) => Err(SteamError::Http {
                    endpoint: "sellitem",
                    status: status.as_u16(),
                }),
                Err(message) => Err(SteamError::Rejected { message }),
            },
            _ if status != StatusCode::OK => Err(SteamError::Http {
                endpoint: "sellitem",
                status: status.as_u16(),
            }),
            _ => Err(SteamError::Parse {
                endpoint: "sellitem",
                reason: "响应不是 JSON 对象".to_owned(),
            }),
        }
    }

    /// 读取挂单（`mylistings?count=100`）。
    pub async fn listings(&self, session: &SteamSession) -> Result<Vec<Listing>, SteamError> {
        let mut url = self.url("market/mylistings")?;
        url.query_pairs_mut().append_pair("count", "100");
        let request = self.inner.http.get(url);
        let (status, body) = self
            .send(
                "mylistings",
                request,
                Auth::Session(session),
                MAX_BODY_BYTES,
            )
            .await?;
        if status != StatusCode::OK {
            return Err(SteamError::Http {
                endpoint: "mylistings",
                status: status.as_u16(),
            });
        }
        let value = json("mylistings", &body)?;
        parse_listings(&value).map_err(|reason| SteamError::Parse {
            endpoint: "mylistings",
            reason,
        })
    }

    /// 撤销一个挂单。
    pub async fn cancel(&self, session: &SteamSession, listing_id: &str) -> Result<(), SteamError> {
        if !is_id(listing_id) {
            return Err(SteamError::InvalidInput("挂单 ID 不是数字".to_owned()));
        }
        let url = self.url(&format!("market/removelisting/{listing_id}"))?;
        let referer = self.url("market/")?;
        let body = form(&[("sessionid", session.session_id())]);
        let request = self.post_form(url, &referer, body)?;
        let (status, body) = self
            .send(
                "removelisting",
                request,
                Auth::Session(session),
                MAX_BODY_BYTES,
            )
            .await?;
        if status == StatusCode::OK {
            // Steam 撤单成功通常返回空数组 `[]` 或 `{"success": true/1}`；
            // 严禁把非 JSON（如错误页/HTML）或 `{"success": false/0}` 误判为成功。
            match serde_json::from_slice::<Value>(&body) {
                Ok(Value::Array(items)) if items.is_empty() => return Ok(()),
                Ok(Value::Object(root)) => {
                    let ok = match root.get("success") {
                        Some(v) => model::flag(Some(v)),
                        None => true,
                    };
                    if !ok {
                        return Err(SteamError::Rejected {
                            message: model::steam_message(&root),
                        });
                    }
                    return Ok(());
                }
                _ => {
                    return Err(SteamError::Parse {
                        endpoint: "removelisting",
                        reason: "撤单接口返回了非预期的非 JSON 响应".to_owned(),
                    });
                }
            }
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(root)) => Err(SteamError::Rejected {
                message: model::steam_message(&root),
            }),
            _ => Err(SteamError::Http {
                endpoint: "removelisting",
                status: status.as_u16(),
            }),
        }
    }

    fn post_form(
        &self,
        url: Url,
        referer: &Url,
        body: String,
    ) -> Result<RequestBuilder, SteamError> {
        let referer = HeaderValue::from_str(referer.as_str())
            .map_err(|_| SteamError::InvalidInput("Referer 无效".to_owned()))?;
        Ok(self
            .inner
            .http
            .post(url)
            .header(REFERER, referer)
            .header(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded; charset=UTF-8"),
            )
            .body(body))
    }

    /// 发送请求：先检查离线与限速；429 开始退避；带会话的请求遇到 401/403 或停在 3xx
    /// （被重定向到登录页）时视为会话失效。返回状态码与响应体（超过 `limit` 时报错）。
    async fn send(
        &self,
        endpoint: &'static str,
        request: RequestBuilder,
        auth: Auth<'_>,
        limit: usize,
    ) -> Result<(StatusCode, Vec<u8>), SteamError> {
        if self.is_offline() {
            return Err(SteamError::Offline);
        }
        self.inner.limiter.acquire().await?;
        // 限速等待期间可能切换到离线。
        if self.is_offline() {
            return Err(SteamError::Offline);
        }
        let request = match auth {
            Auth::None => request,
            Auth::Session(session) => {
                let header = session.cookie_header();
                let mut value = HeaderValue::from_str(&header)
                    .map_err(|_| SteamError::Session("Cookie 含非法字符".to_owned()))?;
                value.set_sensitive(true);
                request.header(COOKIE, value)
            }
        };
        let mut response = request
            .send()
            .await
            .map_err(|e| http::describe(e).into_error(endpoint))?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(self.inner.limiter.throttled().await);
        }
        if matches!(auth, Auth::Session(_))
            && (status.is_redirection()
                || status == StatusCode::UNAUTHORIZED
                || status == StatusCode::FORBIDDEN)
        {
            return Err(SteamError::SessionInvalid);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| http::describe(e).into_error(endpoint))?
        {
            if body.len() + chunk.len() > limit {
                return Err(SteamError::Parse {
                    endpoint,
                    reason: format!("响应超过 {limit} 字节"),
                });
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, body))
    }
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit())
}

fn json(endpoint: &'static str, body: &[u8]) -> Result<Value, SteamError> {
    serde_json::from_slice(body).map_err(|e| SteamError::Parse {
        endpoint,
        reason: format!("JSON 语法错误（第 {} 行第 {} 列）", e.line(), e.column()),
    })
}

/// `application/x-www-form-urlencoded` 编码（WHATWG URL 标准的字节规则）。
fn form(pairs: &[(&str, &str)]) -> String {
    fn encode(out: &mut String, text: &str) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                    out.push(char::from(byte));
                }
                b' ' => out.push('+'),
                _ => {
                    out.push('%');
                    out.push(char::from(HEX[usize::from(byte >> 4)]));
                    out.push(char::from(HEX[usize::from(byte & 0x0f)]));
                }
            }
        }
    }
    let mut out = String::new();
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        encode(&mut out, name);
        out.push('=');
        encode(&mut out, value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_encodes_pairs() {
        assert_eq!(form(&[("a", "1 2"), ("b", "x&y=z")]), "a=1+2&b=x%26y%3Dz");
        assert_eq!(form(&[]), "");
        assert_eq!(form(&[("n", "中%")]), "n=%E4%B8%AD%25");
    }

    #[test]
    fn ids_are_digits_only() {
        assert!(is_id("1234567890"));
        for bad in ["", "1a", "../1", "123456789012345678901", "-1"] {
            assert!(!is_id(bad), "{bad}");
        }
    }
}
