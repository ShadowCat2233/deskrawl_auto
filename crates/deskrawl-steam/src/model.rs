//! 响应解析（纯函数）：库存、行情、上架、挂单。对字段类型宽松（数字或字符串皆可），
//! 对必需字段严格；错误原因不含响应内容。

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::price::{parse_price, parse_volume};

/// Steam 库存中的一件物品（资产与描述合并后）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SteamItem {
    /// 资产 ID。
    pub assetid: String,
    /// 类别 ID。
    pub classid: String,
    /// 实例 ID。
    pub instanceid: String,
    /// 库存上下文 ID（上架时使用）。
    pub contextid: String,
    /// 数量。
    pub amount: u64,
    /// 市场名称（行情与上架的键）；描述缺失时为 `None`。
    pub market_hash_name: Option<String>,
    /// Steam 显示名。
    pub name: Option<String>,
    /// 能否在社区市场出售。
    pub marketable: bool,
    /// 能否交易。
    pub tradable: bool,
    /// 标签。
    pub tags: Vec<SteamTag>,
    /// 游戏物品定义编号：取自描述的 `app_data.def_index` 或 `app_data.itemdefid`，没有则为 `None`。
    pub item_def: Option<u32>,
    /// 描述中携带的明确发行商手续费率（如存在）；非有限或越界值在预览/上架阶段被拒绝。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_fee: Option<f64>,
}

/// 物品标签。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SteamTag {
    /// 类别（`localized_category_name`，缺失时取 `category`）。
    pub category: String,
    /// 名称（`localized_tag_name`，缺失时取 `internal_name`）。
    pub name: String,
}

/// 读取完成的库存。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SteamInventory {
    /// 游戏的 Steam AppID。
    pub app_id: u32,
    /// 物品。
    pub items: Vec<SteamItem>,
    /// 实际请求的页数。
    pub pages: u32,
    /// 达到页数上限时仍有更多物品。
    pub truncated: bool,
    /// 响应中的 `total_inventory_count`。
    pub total: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct InventoryPage {
    pub items: Vec<SteamItem>,
    pub more: bool,
    pub last_assetid: Option<String>,
    pub total: Option<u64>,
}

/// 一个市场名称的行情。金额为最小货币单位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quote {
    /// 市场名称。
    pub market_hash_name: String,
    /// Steam 的 `success`。
    pub success: bool,
    /// 最低售价（买家支付价）。
    pub lowest_price: Option<u64>,
    /// 中位成交价（买家支付价）。
    pub median_price: Option<u64>,
    /// 24 小时成交量。
    pub volume: Option<u64>,
    /// 最低售价原文。
    pub lowest_price_text: Option<String>,
    /// 中位成交价原文。
    pub median_price_text: Option<String>,
}

/// 上架结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SellOutcome {
    /// 已上架。
    Listed,
    /// 需要在 Steam 手机令牌（或邮件）中确认。
    AwaitingMobileConfirmation,
}

/// 一个挂单。金额为最小货币单位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    /// 挂单 ID。
    pub listing_id: String,
    /// 资产 ID。
    pub assetid: Option<String>,
    /// 资产所属 AppID。
    pub app_id: Option<u32>,
    /// 卖家实得（`price`）。
    pub seller_price: Option<u64>,
    /// 手续费合计（`fee`）。
    pub fee: Option<u64>,
    /// 买家支付价（`price + fee`）。
    pub buyer_price: Option<u64>,
    /// 市场名称。
    pub market_hash_name: Option<String>,
    /// 显示名。
    pub name: Option<String>,
    /// 在 `listings_to_confirm` 中（等待手机确认）。
    pub awaiting_confirmation: bool,
}

/// 数字或字符串形式的字段，统一为字符串。
fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn number(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `1`、`"1"`、`true` 为真。
pub(crate) fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(other) => number(Some(other)).is_some_and(|n| n != 0),
        None => false,
    }
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit())
}

fn success(root: &Map<String, Value>) -> Option<bool> {
    root.get("success").map(|v| flag(Some(v)))
}

fn item_def(description: &Map<String, Value>) -> Option<u32> {
    let app_data = description.get("app_data")?.as_object()?;
    ["def_index", "itemdefid"]
        .iter()
        .find_map(|key| number(app_data.get(*key)))
        .and_then(|n| u32::try_from(n).ok())
}

fn publisher_fee_override(description: &Map<String, Value>) -> Option<f64> {
    let raw = description
        .get("publisher_fee")
        .or_else(|| description.get("market_fee_percent"))
        .or_else(|| {
            description
                .get("app_data")
                .and_then(Value::as_object)
                .and_then(|a| a.get("publisher_fee"))
        })?;
    match raw {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn tags(description: &Map<String, Value>) -> Vec<SteamTag> {
    let Some(list) = description.get("tags").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(Value::as_object)
        .filter_map(|tag| {
            let category =
                text(tag.get("localized_category_name")).or_else(|| text(tag.get("category")))?;
            let name =
                text(tag.get("localized_tag_name")).or_else(|| text(tag.get("internal_name")))?;
            Some(SteamTag { category, name })
        })
        .collect()
}

/// 解析一页库存：按 `(classid, instanceid)` 把 `assets` 与 `descriptions` 合并。
pub(crate) fn parse_inventory_page(value: &Value) -> Result<InventoryPage, String> {
    let root = value.as_object().ok_or("顶层不是 JSON 对象")?;
    if success(root) == Some(false) {
        return Err("success 为假".to_owned());
    }
    let mut descriptions: HashMap<(String, String), &Map<String, Value>> = HashMap::new();
    if let Some(list) = root.get("descriptions").and_then(Value::as_array) {
        for description in list.iter().filter_map(Value::as_object) {
            let (Some(classid), instanceid) = (
                text(description.get("classid")),
                text(description.get("instanceid")).unwrap_or_else(|| "0".to_owned()),
            ) else {
                continue;
            };
            descriptions.insert((classid, instanceid), description);
        }
    }
    let mut items = Vec::new();
    if let Some(list) = root.get("assets") {
        let list = list.as_array().ok_or("assets 不是数组")?;
        for (index, asset) in list.iter().enumerate() {
            let asset = asset
                .as_object()
                .ok_or_else(|| format!("assets[{index}] 不是对象"))?;
            let assetid = text(asset.get("assetid"))
                .filter(|id| is_id(id))
                .ok_or_else(|| format!("assets[{index}] 缺少有效的 assetid"))?;
            let classid = text(asset.get("classid"))
                .ok_or_else(|| format!("assets[{index}] 缺少 classid"))?;
            let instanceid = text(asset.get("instanceid")).unwrap_or_else(|| "0".to_owned());
            let contextid = text(asset.get("contextid"))
                .filter(|id| is_id(id))
                .ok_or_else(|| format!("assets[{index}] 缺少有效的 contextid"))?;
            let amount = number(asset.get("amount")).unwrap_or(1);
            let description = descriptions.get(&(classid.clone(), instanceid.clone()));
            let item = match description {
                Some(d) => SteamItem {
                    assetid,
                    classid,
                    instanceid,
                    contextid,
                    amount,
                    market_hash_name: text(d.get("market_hash_name")),
                    name: text(d.get("name")),
                    marketable: flag(d.get("marketable")),
                    tradable: flag(d.get("tradable")),
                    tags: tags(d),
                    item_def: item_def(d),
                    publisher_fee: publisher_fee_override(d),
                },
                None => SteamItem {
                    assetid,
                    classid,
                    instanceid,
                    contextid,
                    amount,
                    market_hash_name: None,
                    name: None,
                    marketable: false,
                    tradable: false,
                    tags: Vec::new(),
                    item_def: None,
                    publisher_fee: None,
                },
            };
            items.push(item);
        }
    }
    let more = flag(root.get("more_items"));
    let last_assetid = text(root.get("last_assetid")).filter(|id| is_id(id));
    if more && last_assetid.is_none() {
        return Err("more_items 为真但缺少 last_assetid".to_owned());
    }
    Ok(InventoryPage {
        items,
        more,
        last_assetid,
        total: number(root.get("total_inventory_count")),
    })
}

/// 解析 `priceoverview`。
pub(crate) fn parse_quote(name: &str, value: &Value) -> Result<Quote, String> {
    let root = value.as_object().ok_or("顶层不是 JSON 对象")?;
    let lowest_price_text = text(root.get("lowest_price"));
    let median_price_text = text(root.get("median_price"));
    Ok(Quote {
        market_hash_name: name.to_owned(),
        success: success(root).unwrap_or(false),
        lowest_price: lowest_price_text.as_deref().and_then(parse_price),
        median_price: median_price_text.as_deref().and_then(parse_price),
        volume: text(root.get("volume")).as_deref().and_then(parse_volume),
        lowest_price_text,
        median_price_text,
    })
}

/// 解析 `sellitem` 的 JSON：成功时区分是否需要确认；失败时返回 Steam 的说明。
pub(crate) fn parse_sell(value: &Value) -> Result<SellOutcome, String> {
    let root = value
        .as_object()
        .ok_or_else(|| "响应不是 JSON 对象".to_owned())?;
    if success(root) == Some(true) {
        let confirm = [
            "requires_confirmation",
            "needs_mobile_confirmation",
            "needs_email_confirmation",
        ]
        .iter()
        .any(|key| flag(root.get(*key)));
        Ok(if confirm {
            SellOutcome::AwaitingMobileConfirmation
        } else {
            SellOutcome::Listed
        })
    } else {
        Err(steam_message(root))
    }
}

/// Steam 给出的说明，最多 200 个字符；没有时给出通用说明。
pub(crate) fn steam_message(root: &Map<String, Value>) -> String {
    let message = text(root.get("message")).unwrap_or_else(|| "未给出原因".to_owned());
    message.chars().take(200).collect()
}

fn listing(item: &Map<String, Value>, names: &AssetNames, to_confirm: bool) -> Option<Listing> {
    let listing_id = text(item.get("listingid")).filter(|id| is_id(id))?;
    let asset = item.get("asset").and_then(Value::as_object);
    let field = |key: &str| asset.and_then(|a| text(a.get(key)));
    let assetid = field("id").filter(|id| is_id(id));
    let app_id = asset
        .and_then(|a| number(a.get("appid")))
        .and_then(|n| u32::try_from(n).ok());
    let contextid = field("contextid");
    let described = match (&app_id, &contextid, &assetid) {
        (Some(app), Some(ctx), Some(id)) => names.get(&(app.to_string(), ctx.clone(), id.clone())),
        _ => None,
    };
    let seller_price = number(item.get("price"));
    let fee = number(item.get("fee"));
    Some(Listing {
        listing_id,
        assetid,
        app_id,
        seller_price,
        fee,
        buyer_price: seller_price.zip(fee).and_then(|(p, f)| p.checked_add(f)),
        market_hash_name: field("market_hash_name").or_else(|| described.and_then(|d| d.0.clone())),
        name: field("name").or_else(|| described.and_then(|d| d.1.clone())),
        awaiting_confirmation: to_confirm,
    })
}

type AssetNames = HashMap<(String, String, String), (Option<String>, Option<String>)>;

/// `assets` 为 `{appid: {contextid: {assetid: {market_hash_name, name, ...}}}}`。
fn asset_names(root: &Map<String, Value>) -> AssetNames {
    let mut names = AssetNames::new();
    let Some(apps) = root.get("assets").and_then(Value::as_object) else {
        return names;
    };
    for (app, contexts) in apps {
        for (ctx, assets) in contexts.as_object().into_iter().flatten() {
            for (id, asset) in assets.as_object().into_iter().flatten() {
                if let Some(asset) = asset.as_object() {
                    names.insert(
                        (app.clone(), ctx.clone(), id.clone()),
                        (text(asset.get("market_hash_name")), text(asset.get("name"))),
                    );
                }
            }
        }
    }
    names
}

/// 解析 `mylistings`：`listings` 与 `listings_to_confirm`；无法识别的条目跳过。
pub(crate) fn parse_listings(value: &Value) -> Result<Vec<Listing>, String> {
    let root = value.as_object().ok_or("顶层不是 JSON 对象")?;
    if success(root) == Some(false) {
        return Err("success 为假".to_owned());
    }
    let names = asset_names(root);
    let mut out = Vec::new();
    for (key, to_confirm) in [("listings", false), ("listings_to_confirm", true)] {
        let Some(list) = root.get(key) else {
            continue;
        };
        let list = list.as_array().ok_or_else(|| format!("{key} 不是数组"))?;
        out.extend(
            list.iter()
                .filter_map(Value::as_object)
                .filter_map(|item| listing(item, &names, to_confirm)),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> Value {
        json!({
            "assets": [
                {"appid": 100, "contextid": "2", "assetid": "11", "classid": "c1", "instanceid": "0", "amount": "1"},
                {"appid": 100, "contextid": "2", "assetid": "12", "classid": "c2", "instanceid": "7", "amount": 3},
                {"appid": 100, "contextid": "2", "assetid": "13", "classid": "c9", "instanceid": "0", "amount": "1"}
            ],
            "descriptions": [
                {"classid": "c1", "instanceid": "0", "market_hash_name": "Test Sword", "name": "测试之剑",
                 "marketable": 1, "tradable": 0, "app_data": {"def_index": "1001"},
                 "tags": [{"category": "Type", "internal_name": "weapon", "localized_category_name": "类型", "localized_tag_name": "武器"}]},
                {"classid": "c2", "instanceid": "7", "market_hash_name": "Test Gem", "name": "测试宝石",
                 "marketable": true, "tradable": true, "app_data": {"itemdefid": 2002},
                 "tags": [{"category": "Rarity", "internal_name": "rare"}]}
            ],
            "more_items": 1,
            "last_assetid": "13",
            "total_inventory_count": 5,
            "success": 1
        })
    }

    #[test]
    fn inventory_page_merges_assets_and_descriptions() {
        let page = parse_inventory_page(&page()).unwrap();
        assert!(page.more);
        assert_eq!(page.last_assetid.as_deref(), Some("13"));
        assert_eq!(page.total, Some(5));
        assert_eq!(page.items.len(), 3);
        let sword = &page.items[0];
        assert_eq!(sword.market_hash_name.as_deref(), Some("Test Sword"));
        assert_eq!(sword.name.as_deref(), Some("测试之剑"));
        assert!(sword.marketable && !sword.tradable);
        assert_eq!(sword.item_def, Some(1001));
        assert_eq!(
            sword.tags,
            [SteamTag {
                category: "类型".into(),
                name: "武器".into()
            }]
        );
        let gem = &page.items[1];
        assert_eq!(
            (gem.amount, gem.item_def, gem.instanceid.as_str()),
            (3, Some(2002), "7")
        );
        assert_eq!(gem.tags[0].category, "Rarity");
        assert_eq!(gem.tags[0].name, "rare");
        let unknown = &page.items[2];
        assert_eq!(unknown.market_hash_name, None);
        assert!(!unknown.marketable);
        assert_eq!(unknown.item_def, None);
    }

    #[test]
    fn inventory_page_edge_cases() {
        let empty =
            parse_inventory_page(&json!({"total_inventory_count": 0, "success": 1})).unwrap();
        assert!(empty.items.is_empty() && !empty.more);
        assert!(parse_inventory_page(&json!({"success": 0})).is_err());
        assert!(parse_inventory_page(&json!([])).is_err());
        assert!(parse_inventory_page(&json!({"more_items": 1, "assets": []})).is_err());
        let bad_id = json!({"assets": [{"assetid": "../x", "classid": "1", "contextid": "2"}]});
        assert!(parse_inventory_page(&bad_id).is_err());
    }

    #[test]
    fn quote_parses_prices_and_volume() {
        let quote = parse_quote(
            "Test Sword",
            &json!({"success": true, "lowest_price": "¥ 1.23", "volume": "1,234", "median_price": "¥ 1.20"}),
        )
        .unwrap();
        assert!(quote.success);
        assert_eq!(
            (quote.lowest_price, quote.median_price, quote.volume),
            (Some(123), Some(120), Some(1234))
        );
        assert_eq!(quote.lowest_price_text.as_deref(), Some("¥ 1.23"));
        let none = parse_quote("x", &json!({"success": false})).unwrap();
        assert!(!none.success && none.lowest_price.is_none());
    }

    #[test]
    fn sell_outcomes() {
        assert_eq!(
            parse_sell(&json!({"success": true})),
            Ok(SellOutcome::Listed)
        );
        assert_eq!(
            parse_sell(
                &json!({"success": true, "requires_confirmation": 1, "needs_mobile_confirmation": true})
            ),
            Ok(SellOutcome::AwaitingMobileConfirmation)
        );
        assert_eq!(
            parse_sell(&json!({"success": false, "message": "物品已不在库存中"})),
            Err("物品已不在库存中".to_owned())
        );
        assert_eq!(
            parse_sell(&json!({"success": false})),
            Err("未给出原因".to_owned())
        );
        let long = "长".repeat(300);
        assert_eq!(
            parse_sell(&json!({"success": false, "message": long}))
                .unwrap_err()
                .chars()
                .count(),
            200
        );
    }

    #[test]
    fn listings_parse_both_lists_and_names() {
        let value = json!({
            "success": true,
            "assets": {"100": {"2": {"11": {"market_hash_name": "Test Sword", "name": "测试之剑"}}}},
            "listings": [
                {"listingid": "900", "price": 100, "fee": 15, "asset": {"appid": 100, "contextid": "2", "id": "11", "amount": "1"}},
                {"listingid": "bad"}
            ],
            "listings_to_confirm": [
                {"listingid": 901, "price": "20", "fee": "3", "asset": {"appid": 100, "contextid": "2", "id": "12", "market_hash_name": "Test Gem"}}
            ]
        });
        let listings = parse_listings(&value).unwrap();
        assert_eq!(listings.len(), 2);
        assert_eq!(listings[0].listing_id, "900");
        assert_eq!(listings[0].buyer_price, Some(115));
        assert_eq!(listings[0].name.as_deref(), Some("测试之剑"));
        assert!(!listings[0].awaiting_confirmation);
        assert_eq!(listings[1].listing_id, "901");
        assert_eq!(listings[1].market_hash_name.as_deref(), Some("Test Gem"));
        assert_eq!(listings[1].app_id, Some(100));
        assert!(listings[1].awaiting_confirmation);
        assert!(parse_listings(&json!({"success": false})).is_err());
        assert!(parse_listings(&json!({"listings": {}})).is_err());
        assert!(parse_listings(&json!({})).unwrap().is_empty());
    }
}
