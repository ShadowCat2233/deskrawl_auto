use std::borrow::Cow;

use rust_embed::Embed;

#[derive(Embed)]
#[folder = "web/"]
struct WebAssets;

const INDEX_FILE: &str = "index.html";
const TOKEN_PLACEHOLDER: &str = "{{ASSISTANT_TOKEN}}";
const VERSION_PLACEHOLDER: &str = "{{APP_VERSION}}";

const ALLOWED_TYPES: [(&str, &str); 6] = [
    (".js", "text/javascript; charset=utf-8"),
    (".css", "text/css; charset=utf-8"),
    (".svg", "image/svg+xml"),
    (".png", "image/png"),
    (".ico", "image/x-icon"),
    (".woff2", "font/woff2"),
];

const FORBIDDEN_ENCODINGS: [&str; 3] = ["%2e", "%2f", "%5c"];

/// 允许下发的静态资源内容与类型。
pub(crate) struct Asset {
    pub(crate) content_type: &'static str,
    pub(crate) data: Cow<'static, [u8]>,
}

/// 渲染首页：替换令牌与版本占位符。版本号来自调用方，必须做 HTML 转义。
pub(crate) fn render_index(token: &str, version: &str) -> Option<String> {
    let file = WebAssets::get(INDEX_FILE)?;
    let template = std::str::from_utf8(&file.data).ok()?;
    Some(
        template
            .replace(TOKEN_PLACEHOLDER, &escape_html(token))
            .replace(VERSION_PLACEHOLDER, &escape_html(version)),
    )
}

/// 按 `/assets/` 之后的原始（未解码）文件名查找资源；任何不合规的名称返回 `None`。
pub(crate) fn lookup(name: &str) -> Option<Asset> {
    if name.is_empty() || name.contains("..") || name.contains('\\') || name.contains('/') {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if FORBIDDEN_ENCODINGS.iter().any(|enc| lower.contains(enc)) {
        return None;
    }
    let content_type = ALLOWED_TYPES
        .iter()
        .find(|(ext, _)| name.ends_with(ext))
        .map(|(_, content_type)| *content_type)?;
    let file = WebAssets::get(&format!("assets/{name}"))?;
    Some(Asset {
        content_type,
        data: file.data,
    })
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_placeholders_are_replaced() {
        let html = render_index("abc123", "1.2.3").unwrap();
        assert!(html.contains(r#"<meta name="assistant-token" content="abc123">"#));
        assert!(html.contains("1.2.3"));
        assert!(!html.contains("{{"));
    }

    #[test]
    fn version_is_html_escaped() {
        let html = render_index("t", r#"<b>"&'"#).unwrap();
        assert!(html.contains("&lt;b&gt;&quot;&amp;&#39;"));
        assert!(!html.contains("<b>"));
    }

    #[test]
    fn known_assets_resolve_with_contract_types() {
        let js = lookup("app.js").unwrap();
        assert_eq!(js.content_type, "text/javascript; charset=utf-8");
        let css = lookup("app.css").unwrap();
        assert_eq!(css.content_type, "text/css; charset=utf-8");
    }

    #[test]
    fn rejected_names() {
        for name in [
            "",
            "..",
            "../index.html",
            "..\\app.js",
            "sub\\app.js",
            "sub/app.js",
            "%2e%2e/app.js",
            "%2E%2Eapp.js",
            "a%2Fapp.js",
            "a%5Capp.js",
            "a%5capp.js",
            "app.js.map",
            "index.html",
            "missing.js",
            "APP.JS",
        ] {
            assert!(lookup(name).is_none(), "{name:?} 应被拒绝");
        }
    }

    #[test]
    fn index_is_not_served_as_asset() {
        assert!(lookup("index.html").is_none());
    }
}
