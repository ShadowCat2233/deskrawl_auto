//! `docs/app-spec.md` 第 3.2 节的接口。由 `deskrawl-http` 挂到 `/api/v1/` 下，
//! 安全检查、请求体规范化（POST 请求体总是 JSON 对象）与通用响应头由其统一处理。

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::{get, post, put};
use deskrawl_adapt::{PackageSource, TrustedKey};
use deskrawl_core::transfer::SlotCategory;
use deskrawl_http::json_value_response;
use deskrawl_managed::{BulkAction, BulkMode, Command};
use serde_json::{Map, Value, json};
use tokio::sync::{Semaphore, broadcast, mpsc};

use crate::HOTKEY_CAPTURE_TIMEOUT;
use crate::affix_combo_ops;
use crate::app::{
    App, FarmQuery, StorageMoveSpec, TransferSpec, WriteMode, WriteRequest, WriteSource,
    parse_direction, parse_items, parse_sale_items, parse_transfer_direction,
    parse_transfer_indices, receipt_entry,
};
use crate::error::AppError;
use crate::hotkey::HotkeyCapture;
use crate::query::{decode_component, parse_log_query};
use crate::rules_ops::{self, ImportMode};
use crate::settings::{MonitorSettings, Settings, check_interval};
use crate::sse::{self, SseBody};

type AppState = State<Arc<App>>;
type ApiResult = Result<Response, AppError>;

const SSE_BUFFER: usize = 16;
const MAX_SSE_CONNECTIONS: usize = 32;
const SSE_SEND_TIMEOUT: Duration = Duration::from_secs(5);

fn sse_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_SSE_CONNECTIONS)))
}

/// 构造全部接口的路由（路径相对 `/api/v1`）。
pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/state", get(state))
        .route("/events", get(events))
        .route("/game/connect", post(game_connect))
        .route("/game/disconnect", post(game_disconnect))
        .route("/game/refresh", post(game_refresh))
        .route("/game/launch", post(game_launch))
        .route("/game/close", post(game_close))
        .route("/game/snapshot", get(game_snapshot))
        .route("/catalog", get(catalog))
        .route("/character", get(character))
        .route("/plan/preview", get(plan_preview))
        .route("/farm/overview", get(farm_overview))
        .route("/farm/session/start", post(farm_session_start))
        .route("/farm/session/stop", post(farm_session_stop))
        .route("/farm/session/reset", post(farm_session_reset))
        .route("/farm/calibration/reset", post(farm_calibration_reset))
        .route("/catalog/icon/{asset}", get(catalog_icon))
        .route("/rules", get(rules))
        .route("/rules/save", post(rules_save))
        .route("/rules/copy", post(rules_copy))
        .route("/rules/delete", post(rules_delete))
        .route("/rules/reorder", post(rules_reorder))
        .route("/rules/import", post(rules_import))
        .route("/rules/capacity", post(rules_capacity))
        .route("/rules/export", get(rules_export))
        .route("/rules/preview", post(rules_preview))
        .route("/affix-combos", get(affix_combos_get))
        .route("/affix-combos/save", post(affix_combos_save))
        .route("/affix-combos/delete", post(affix_combos_delete))
        .route("/affix-combos/copy", post(affix_combos_copy))
        .route("/affix-combos/import", post(affix_combos_import))
        .route("/affix-combos/export", get(affix_combos_export))
        .route("/affix-combos/preview", post(affix_combos_preview))
        .route("/adapt", get(adapt_get).post(adapt_post))
        .route("/adapt/trust", get(trust_get).post(trust_post))
        .route("/monitor", post(monitor))
        .route("/settings", get(settings_get).post(settings_post))
        .route("/settings/reset", post(settings_reset))
        .route("/settings/open-folder", post(open_folder))
        .route("/settings/clear-cache", post(settings_clear_cache))
        .route("/logs", get(logs))
        .route("/window/activate", post(window_activate))
        .route("/window/hotkey-capture", post(window_hotkey_capture))
        .route("/update", get(update_get))
        .route("/update/check", post(update_check))
        .route("/update/install", post(update_install))
        .route("/inventory/lock", post(inventory_lock))
        .route("/inventory/unlock", post(inventory_unlock))
        .route("/inventory/unlock-all", post(inventory_unlock_all))
        .route("/inventory/export", get(inventory_export))
        .route("/ledger", get(ledger))
        .route("/rules/apply", post(rules_apply))
        .route("/receipts", get(receipts))
        .route("/receipts/{id}", get(receipt))
        .route("/managed", get(managed_get).post(managed_post))
        .route("/managed/run", post(managed_run))
        .route("/managed/pause", post(managed_pause))
        .route("/managed/stop", post(managed_stop))
        .route("/managed/reset", post(managed_reset))
        .route("/managed/return-stop", post(managed_return_stop))
        .route("/managed/drag-confirm", post(managed_drag_confirm))
        .route("/managed/executor", post(managed_executor))
        .route("/storage", get(storage_get))
        .route("/storage/zones", put(storage_zones_put))
        .route("/storage/receipts", get(storage_receipts))
        .route("/storage/transfer/preview", post(storage_transfer_preview))
        .route("/storage/transfer/execute", post(storage_transfer_execute))
        .route("/storage/move", post(storage_move))
        .route("/steam/state", get(steam_state))
        .route("/steam/login", post(steam_login))
        .route("/steam/logout", post(steam_logout))
        .route("/steam/inventory", get(steam_inventory))
        .route("/market/quotes", post(market_quotes))
        .route(
            "/market/settings",
            get(market_settings_get).post(market_settings_post),
        )
        .route("/auction/preview", post(auction_preview))
        .route("/auction/start", post(auction_start))
        .route("/auction/state", get(auction_state))
        .route("/auction/cancel", post(auction_cancel))
        .route("/m14/overview", get(m14_overview))
        .route(
            "/m14/settings",
            put(m14_settings_post).post(m14_settings_post),
        )
        .route("/m14/cube/run", post(m14_cube_run))
        .route("/m14/growth/run", post(m14_growth_run))
        .route("/m14/pending/clear", post(m14_pending_clear))
        .route(
            "/m14/merchant/plan",
            get(m14_merchant_plan_get).post(m14_merchant_plan_post),
        )
        .route("/m14/auction/status", get(m14_auction_status))
        .route(
            "/m14/auction/settings",
            get(m14_auction_status)
                .put(m14_settings_post)
                .post(m14_settings_post),
        )
        .route("/m14/auction/run", post(m14_auction_run))
        .route(
            "/m14/manual-auction/preview",
            post(m14_manual_auction_preview),
        )
        .route(
            "/m14/manual-auction/submit",
            post(m14_manual_auction_submit),
        )
        .route(
            "/m14/manual-auction/cancel",
            post(m14_manual_auction_cancel),
        )
        .route("/m16/craft/recipes", get(m16_craft_recipes))
        .route("/m16/craft/run", post(m16_craft_run))
        .route("/m16/craft/pending/clear", post(m16_craft_pending_clear))
        .route("/m16/skills", get(m16_skills))
        .route(
            "/m16/skills/presets",
            get(m16_skills_presets_get).post(m16_skills_presets_post),
        )
        .route("/m16/skills/apply", post(m16_skills_apply))
        .route("/m16/merchant/overview", get(m16_merchant_overview))
        .route("/m16/merchant/run", post(m16_merchant_run))
        .route(
            "/m16/merchant/pending/clear",
            post(m16_merchant_pending_clear),
        )
        .with_state(app)
}

fn optional_query_str(uri: &Uri, name: &str) -> Result<Option<String>, AppError> {
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        if decode_component(raw_key)? == name {
            let v = decode_component(raw_value)?;
            return if v.is_empty() { Ok(None) } else { Ok(Some(v)) };
        }
    }
    Ok(None)
}

async fn m16_craft_recipes(State(app): AppState, uri: Uri) -> ApiResult {
    let target = optional_query_str(&uri, "output_asset")?;
    let max_times = match optional_query_str(&uri, "max_times")? {
        None => 5,
        Some(raw) => match raw.parse::<u32>() {
            Ok(n) if (1..=10).contains(&n) => n,
            _ => {
                return Err(AppError::InvalidRequest(
                    "max_times 必须为 1–10 之间的整数".to_owned(),
                ));
            }
        },
    };
    let reserve_gold = match optional_query_str(&uri, "reserve_gold")? {
        None => 0,
        Some(raw) => match raw.parse::<i64>() {
            Ok(n) if n >= 0 => n,
            _ => {
                return Err(AppError::InvalidRequest(
                    "reserve_gold 必须为非负整数".to_owned(),
                ));
            }
        },
    };
    let v = tokio::task::spawn_blocking(move || {
        app.m16_craft_overview(target.as_deref(), max_times, reserve_gold)
    })
    .await
    .map_err(|e| AppError::Internal(format!("M16 配方查询任务异常：{e}")))??;
    ok(&v)
}

async fn m16_craft_run(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let output_asset = string(&map, "output_asset")?.to_owned();
    let times = optional_u32(&map, "times")?.unwrap_or(1);
    let reserve_gold = map.get("reserve_gold").and_then(Value::as_i64).unwrap_or(0);
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let expected_revision = optional_string(&map, "expected_revision")?.map(str::to_owned);
    let v = tokio::task::spawn_blocking(move || {
        app.m16_craft_run(
            &output_asset,
            times,
            reserve_gold,
            confirm_risk,
            expected_revision.as_deref(),
        )
    })
    .await
    .map_err(|e| AppError::Internal(format!("M16 制作任务异常：{e}")))??;
    ok(&v)
}

async fn m16_craft_pending_clear(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let intent_id = string(&map, "intent_id")?.to_owned();
    let v =
        tokio::task::spawn_blocking(move || app.m16_clear_craft_pending(confirm_risk, &intent_id))
            .await
            .map_err(|e| AppError::Internal(format!("M16 清除制作 pending 任务异常：{e}")))??;
    ok(&v)
}

async fn m16_skills(State(app): AppState) -> ApiResult {
    let v = tokio::task::spawn_blocking(move || app.m16_skills_overview())
        .await
        .map_err(|e| AppError::Internal(format!("M16 技能查询任务异常：{e}")))??;
    ok(&v)
}

async fn m16_skills_presets_get(State(app): AppState) -> ApiResult {
    ok(&app.m16_skill_presets_json()?)
}

async fn m16_skills_presets_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let expected_revision = optional_string(&map, "expected_revision")?.map(str::to_owned);
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let patch = match map.get("settings") {
        Some(Value::Object(o)) => Value::Object(o.clone()),
        Some(_) => {
            return Err(AppError::InvalidRequest(
                "settings 应为 JSON 对象".to_owned(),
            ));
        }
        None => {
            let mut m = map.clone();
            m.remove("confirm_risk");
            m.remove("expected_revision");
            Value::Object(m)
        }
    };
    let v =
        app.m16_update_skill_preset_settings(&patch, expected_revision.as_deref(), confirm_risk)?;
    ok(&v)
}

async fn m16_skills_apply(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let preset_name = optional_string(&map, "preset_name")?.map(str::to_owned);
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let v =
        tokio::task::spawn_blocking(move || app.m16_skills_apply(preset_name, confirm_risk, false))
            .await
            .map_err(|e| AppError::Internal(format!("M16 技能切换任务异常：{e}")))??;
    ok(&v)
}

async fn m16_merchant_overview(State(app): AppState, uri: Uri) -> ApiResult {
    let currency_asset = optional_query_str(&uri, "currency_asset")?;
    let v =
        tokio::task::spawn_blocking(move || app.m16_merchant_overview(currency_asset.as_deref()))
            .await
            .map_err(|e| AppError::Internal(format!("M16 商人报价查询任务异常：{e}")))??;
    ok(&v)
}

async fn m16_merchant_run(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let currency_asset = optional_string(&map, "currency_asset")?.map(str::to_owned);
    let reserve_amount = map
        .get("reserve_amount")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let max_count = optional_u32(&map, "max_count")?.unwrap_or(1);
    let max_unit_price = map
        .get("max_unit_price")
        .and_then(Value::as_i64)
        .unwrap_or(1_000_000);
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let expected_revision = optional_string(&map, "expected_revision")?.map(str::to_owned);
    let explicit_quotes = match map.get("quotes") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for q in arr {
                let base_item_id = q
                    .get("base_item_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if base_item_id.is_empty() || base_item_id.len() > 96 {
                    return Err(AppError::InvalidRequest(
                        "quotes[].base_item_id 非法".to_owned(),
                    ));
                }
                let price = q.get("price").and_then(Value::as_i64).unwrap_or(0);
                out.push(deskrawl_core::m16_plan::MerchantBuyQuote {
                    base_item_id,
                    slot: q
                        .get("slot")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    price,
                });
            }
            Some(out)
        }
        Some(_) => return Err(AppError::InvalidRequest("quotes 应为数组".to_owned())),
    };
    let v = tokio::task::spawn_blocking(move || {
        app.m16_merchant_run(crate::MerchantBuyRunParams {
            currency_asset,
            reserve_amount,
            max_count,
            max_unit_price,
            explicit_quotes,
            confirm_risk,
            expected_revision,
        })
    })
    .await
    .map_err(|e| AppError::Internal(format!("M16 商人购买任务异常：{e}")))??;
    ok(&v)
}

async fn m16_merchant_pending_clear(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let intent_id = string(&map, "intent_id")?.to_owned();
    let v = tokio::task::spawn_blocking(move || {
        app.m16_clear_merchant_pending(confirm_risk, &intent_id)
    })
    .await
    .map_err(|e| AppError::Internal(format!("M16 清除商人 pending 任务异常：{e}")))??;
    ok(&v)
}

fn ok(value: &Value) -> ApiResult {
    Ok(json_value_response(StatusCode::OK, value))
}

fn accepted(operation_id: &str) -> ApiResult {
    Ok(json_value_response(
        StatusCode::ACCEPTED,
        &json!({ "operation_id": operation_id }),
    ))
}

fn object(body: &[u8]) -> Result<Map<String, Value>, AppError> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(AppError::InvalidRequest("请求体应为 JSON 对象".to_owned())),
    }
}

fn required<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a Value, AppError> {
    map.get(key)
        .ok_or_else(|| AppError::InvalidRequest(format!("缺少字段 {key}")))
}

fn string<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a str, AppError> {
    required(map, key)?
        .as_str()
        .ok_or_else(|| AppError::InvalidRequest(format!("{key} 应为字符串")))
}

fn optional_string<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, AppError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(AppError::InvalidRequest(format!("{key} 应为字符串"))),
    }
}

fn boolean(map: &Map<String, Value>, key: &str) -> Result<bool, AppError> {
    required(map, key)?
        .as_bool()
        .ok_or_else(|| AppError::InvalidRequest(format!("{key} 应为布尔值")))
}

fn optional_u32(map: &Map<String, Value>, key: &str) -> Result<Option<u32>, AppError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| AppError::InvalidRequest(format!("{key} 应为非负整数"))),
    }
}

fn required_u32(map: &Map<String, Value>, key: &str) -> Result<u32, AppError> {
    let value = required(map, key)?;
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| AppError::InvalidRequest(format!("{key} 应为非负整数")))
}

fn require_object<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a Value, AppError> {
    let value = required(map, key)?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(AppError::InvalidRequest(format!("{key} 应为 JSON 对象")))
    }
}

// ---- 状态与事件 ----

async fn state(State(app): AppState) -> ApiResult {
    ok(&app.state_json())
}

async fn send_sse_frame(
    sender: &mpsc::Sender<Bytes>,
    shutdown: &deskrawl_http::ShutdownHandle,
    frame: Bytes,
) -> bool {
    tokio::select! {
        () = shutdown.triggered() => false,
        res = tokio::time::timeout(SSE_SEND_TIMEOUT, sender.send(frame)) => {
            matches!(res, Ok(Ok(())))
        }
    }
}

async fn events(State(app): AppState) -> Response {
    let Ok(permit) = Arc::clone(sse_semaphore()).try_acquire_owned() else {
        return json_value_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({
                "error": {
                    "code": "too_many_connections",
                    "message": "事件流连接数已达上限，请稍后再试",
                }
            }),
        );
    };
    let mut receiver = app.subscribe();
    let (sender, body) = mpsc::channel(SSE_BUFFER);
    let initial = sse::frame("state", &app.state_json().to_string());
    let shutdown = app.shutdown_handle();
    tokio::spawn(async move {
        let _permit = permit;
        if !send_sse_frame(&sender, &shutdown, initial).await {
            return;
        }
        let start = tokio::time::Instant::now() + sse::HEARTBEAT;
        let mut heartbeat = tokio::time::interval_at(start, sse::HEARTBEAT);
        loop {
            let frame = tokio::select! {
                () = shutdown.triggered() => break,
                _ = heartbeat.tick() => Bytes::from_static(sse::PING_FRAME),
                event = receiver.recv() => match event {
                    Ok(event) => sse::frame(event.name, &event.data),
                    // 订阅者落后时丢失的中间事件以一次完整 state 补齐。
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        sse::frame("state", &app.state_json().to_string())
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            };
            if !send_sse_frame(&sender, &shutdown, frame).await {
                break;
            }
        }
    });
    let mut response = Response::new(Body::new(SseBody::new(body)));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    response
}

// ---- 游戏 ----

async fn game_connect(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let pid = optional_u32(&map, "pid")?;
    if pid == Some(0) {
        return Err(AppError::InvalidRequest("pid 应为正整数".to_owned()));
    }
    accepted(&app.start_connect(pid)?)
}

async fn game_disconnect(State(app): AppState) -> ApiResult {
    app.disconnect()?;
    ok(&json!({ "ok": true }))
}

async fn game_refresh(State(app): AppState) -> ApiResult {
    accepted(&app.start_refresh()?)
}

async fn game_launch(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    if !boolean(&map, "confirm")? {
        return Err(AppError::InvalidRequest("必须传 confirm: true".to_owned()));
    }
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.launch_game())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn game_close(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    if !boolean(&map, "confirm")? {
        return Err(AppError::InvalidRequest("必须传 confirm: true".to_owned()));
    }
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.close_game())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn game_snapshot(State(app): AppState) -> ApiResult {
    ok(&app.snapshot_with_preview()?)
}

async fn character(State(app): AppState) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.character_json())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn plan_preview(State(app): AppState) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.plan_preview_json())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn farm_overview(State(app): AppState, uri: Uri) -> ApiResult {
    let query = FarmQuery::parse(uri.query())?;
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.farm_overview_json(query))
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn farm_session_start(State(app): AppState, _body: Bytes) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.farm_session_start())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn farm_session_stop(State(app): AppState, _body: Bytes) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.farm_session_stop())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn farm_session_reset(State(app): AppState, _body: Bytes) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.farm_session_reset())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn farm_calibration_reset(State(app): AppState, _body: Bytes) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.farm_calibration_reset())
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))??;
    ok(&value)
}

async fn rules_copy(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let source_id = string(&map, "rule_id")?;
    let equip_slot = string(&map, "equip_slot")?;
    let name = optional_string(&map, "name")?;
    let expected = string(&map, "expected_revision")?;
    let value = app.copy_rule(expected, source_id, equip_slot, name)?;
    ok(&value)
}

async fn catalog(State(app): AppState) -> ApiResult {
    ok(&app.catalog_json()?)
}

async fn catalog_icon(
    State(app): AppState,
    axum::extract::Path(asset): axum::extract::Path<String>,
) -> ApiResult {
    let bytes = app.item_icon(&asset)?;
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    Ok(response)
}

// ---- 规则 ----

async fn rules(State(app): AppState) -> ApiResult {
    ok(&app.rules_json()?)
}

async fn rules_save(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let rule = require_object(&map, "rule")?;
    let expected = string(&map, "expected_revision")?;
    let (revision, saved) = app.update_rules(expected, |current, catalog| {
        let (next, index) = rules_ops::upsert(current, rule)?;
        if let Some(catalog) = catalog {
            let compiled = next.compile(catalog).map_err(AppError::RuleInvalid)?;
            rules_ops::require_resolved(&compiled, index, "rule")?;
        }
        let saved = next.rules.get(index).cloned();
        Ok((next, saved))
    })?;
    let id = saved.as_ref().map(|r| r.id.clone()).unwrap_or_default();
    app.log(
        "rules",
        "rule_saved",
        format!("保存规则 {id}"),
        json!({ "id": id, "revision": revision }),
    );
    ok(&json!({ "rule": saved, "revision": revision }))
}

async fn rules_delete(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let ids = rules_ops::parse_ids(map.get("ids"))?;
    let expected = string(&map, "expected_revision")?;
    let (revision, ()) = app.update_rules(expected, |current, _| {
        Ok((rules_ops::delete(current, &ids)?, ()))
    })?;
    app.log(
        "rules",
        "rules_deleted",
        format!("删除规则 {}", ids.join("、")),
        json!({ "ids": ids, "revision": revision }),
    );
    ok(&json!({ "deleted": ids.len(), "revision": revision }))
}

async fn rules_reorder(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let ids = rules_ops::parse_ids(map.get("ids"))?;
    let expected = string(&map, "expected_revision")?;
    let (revision, ()) = app.update_rules(expected, |current, _| {
        Ok((rules_ops::reorder(current, &ids)?, ()))
    })?;
    app.log(
        "rules",
        "rules_reordered",
        "调整规则顺序".to_owned(),
        json!({ "ids": ids, "revision": revision }),
    );
    ok(&json!({ "revision": revision }))
}

async fn rules_import(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let document = required(&map, "document")?;
    let mode = match string(&map, "mode")? {
        "append" => ImportMode::Append,
        "replace" => ImportMode::Replace,
        other => {
            return Err(AppError::InvalidRequest(format!(
                "mode 应为 append 或 replace，实际为 {other}"
            )));
        }
    };
    let expected = string(&map, "expected_revision")?;
    let (revision, (imported, renamed)) = app.update_rules(expected, |current, _| {
        let result = rules_ops::import(current, document, mode)?;
        Ok((result.rules, (result.imported, result.renamed)))
    })?;
    let renamed: Vec<Value> = renamed
        .iter()
        .map(|(from, to)| json!({ "from": from, "to": to }))
        .collect();
    app.log(
        "rules",
        "rules_imported",
        format!(
            "导入 {imported} 条规则（{}）",
            if mode == ImportMode::Append {
                "追加"
            } else {
                "替换"
            }
        ),
        json!({ "imported": imported, "renamed": renamed, "revision": revision }),
    );
    ok(&json!({ "imported": imported, "renamed": renamed, "revision": revision }))
}

async fn rules_capacity(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let capacity = require_object(&map, "affix_capacity")?;
    let expected = string(&map, "expected_revision")?;
    let (revision, saved) = app.update_rules(expected, |current, _| {
        let next = rules_ops::set_capacity(current, capacity)?;
        let saved = next.affix_capacity.clone();
        Ok((next, saved))
    })?;
    app.log(
        "rules",
        "capacity_saved",
        "修改词条容量".to_owned(),
        json!({ "affix_capacity": saved, "revision": revision }),
    );
    ok(&json!({ "affix_capacity": saved, "revision": revision }))
}

async fn rules_export(State(app): AppState) -> ApiResult {
    let mut text = serde_json::to_string_pretty(&app.rules())
        .map_err(|e| AppError::Internal(format!("规则文档序列化失败：{e}")))?;
    text.push('\n');
    let mut response = Response::new(Body::from(text));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"rules.json\""),
    );
    Ok(response)
}

async fn rules_preview(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let rule = require_object(&map, "rule")?;
    let draft = rules_ops::draft(&app.rules(), rule)?;
    let catalog = app.enum_catalog().ok_or(AppError::NotConnected)?;
    let compiled = draft.compile(&catalog).map_err(AppError::RuleInvalid)?;
    rules_ops::require_resolved(&compiled, 0, "rule")?;
    ok(&app.preview_rules(&draft)?)
}

// ---- 词条组合（affix-combo-spec.md） ----

fn parse_import_mode(value: &str) -> Result<ImportMode, AppError> {
    match value {
        "append" => Ok(ImportMode::Append),
        "replace" => Ok(ImportMode::Replace),
        other => Err(AppError::InvalidRequest(format!(
            "mode 应为 append 或 replace，实际为 {other}"
        ))),
    }
}

async fn affix_combos_get(State(app): AppState) -> ApiResult {
    ok(&app.affix_combos_json()?)
}

async fn affix_combos_save(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let group_key = affix_combo_ops::parse_group_key(required(&map, "group")?, "group")?;
    let combo_val = required(&map, "combo")?;
    let expected = string(&map, "expected_revision")?;
    let (revision, (combo_id, created)) = app.update_affix_combos(expected, |doc, catalog| {
        let (next, id, created) = affix_combo_ops::save_combo(doc, &group_key, combo_val, catalog)?;
        Ok((next, (id, created)))
    })?;
    app.log(
        "affix_combos",
        "affix_combo_saved",
        format!("保存词条组合 {combo_id}"),
        json!({ "combo_id": combo_id, "created": created, "revision": revision }),
    );
    let document = serde_json::to_value(app.affix_combos())
        .map_err(|e| AppError::Internal(format!("序列化失败：{e}")))?;
    ok(
        &json!({ "combo_id": combo_id, "created": created, "document": document, "revision": revision }),
    )
}

async fn affix_combos_delete(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let ids = affix_combo_ops::parse_optional_ids(map.get("ids"), "ids")?;
    let groups = affix_combo_ops::parse_group_keys(map.get("groups"), "groups")?;
    let expected = string(&map, "expected_revision")?;
    let (revision, deleted) = app.update_affix_combos(expected, |doc, _| {
        let (next, deleted) = affix_combo_ops::delete_combos(doc, ids.as_deref(), &groups)?;
        Ok((next, deleted))
    })?;
    app.log(
        "affix_combos",
        "affix_combos_deleted",
        format!("删除 {deleted} 个词条组合"),
        json!({ "deleted": deleted, "revision": revision }),
    );
    let document = serde_json::to_value(app.affix_combos())
        .map_err(|e| AppError::Internal(format!("序列化失败：{e}")))?;
    ok(&json!({ "deleted": deleted, "document": document, "revision": revision }))
}

async fn affix_combos_copy(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let source_ids = affix_combo_ops::parse_optional_ids(map.get("source_ids"), "source_ids")?
        .unwrap_or_default();
    let source_group = match map.get("source_group") {
        None | Some(Value::Null) => None,
        Some(v) => Some(affix_combo_ops::parse_group_key(v, "source_group")?),
    };
    let targets = affix_combo_ops::parse_group_keys(map.get("targets"), "targets")?;
    let mode = parse_import_mode(string(&map, "mode")?)?;
    let expected = string(&map, "expected_revision")?;
    let snapshot = app.cached_snapshot();
    let (revision, (copied, created_groups)) =
        app.update_affix_combos(expected, |doc, catalog| {
            let outcome = affix_combo_ops::copy_combos(
                doc,
                &source_ids,
                source_group.as_ref(),
                &targets,
                mode,
                catalog,
                snapshot.as_ref(),
            )?;
            Ok((outcome.doc, (outcome.copied, outcome.created_groups)))
        })?;
    app.log(
        "affix_combos",
        "affix_combos_copied",
        format!("复制生成 {copied} 个词条组合副本"),
        json!({ "copied": copied, "created_groups": created_groups, "mode": if mode == ImportMode::Append { "append" } else { "replace" }, "revision": revision }),
    );
    let document = serde_json::to_value(app.affix_combos())
        .map_err(|e| AppError::Internal(format!("序列化失败：{e}")))?;
    ok(
        &json!({ "copied": copied, "created_groups": created_groups, "document": document, "revision": revision }),
    )
}

async fn affix_combos_import(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let document = required(&map, "document")?;
    let mode = parse_import_mode(string(&map, "mode")?)?;
    let expected = string(&map, "expected_revision")?;
    let (revision, (imported, renamed)) = app.update_affix_combos(expected, |doc, _| {
        let result = affix_combo_ops::import_combos(doc, document, mode)?;
        Ok((result.doc, (result.imported, result.renamed)))
    })?;
    let renamed_json: Vec<Value> = renamed
        .iter()
        .map(|(from, to)| json!({ "from": from, "to": to }))
        .collect();
    app.log(
        "affix_combos",
        "affix_combos_imported",
        format!("导入 {imported} 个词条组合"),
        json!({ "imported": imported, "renamed": renamed_json.len(), "revision": revision }),
    );
    ok(&json!({ "imported": imported, "renamed": renamed_json, "revision": revision }))
}

async fn affix_combos_export(State(app): AppState) -> ApiResult {
    let doc = app.affix_combos();
    let mut text = serde_json::to_string_pretty(&doc)
        .map_err(|e| AppError::Internal(format!("词条组合文档序列化失败：{e}")))?;
    text.push('\n');
    let mut response = Response::new(Body::from(text));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"affix-combos.json\""),
    );
    Ok(response)
}

async fn affix_combos_preview(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let ids = affix_combo_ops::parse_optional_ids(map.get("ids"), "ids")?;
    let draft = match map.get("draft") {
        None | Some(Value::Null) => None,
        Some(Value::Object(d)) => {
            let group = d
                .get("group")
                .cloned()
                .ok_or_else(|| AppError::InvalidRequest("draft 缺少 group".to_owned()))?;
            let combo = d
                .get("combo")
                .cloned()
                .ok_or_else(|| AppError::InvalidRequest("draft 缺少 combo".to_owned()))?;
            Some((group, combo))
        }
        Some(_) => return Err(AppError::InvalidRequest("draft 应为对象".to_owned())),
    };
    ok(&app.preview_affix_combos(ids, draft)?)
}

// ---- 适配 ----

async fn adapt_get(State(app): AppState) -> ApiResult {
    ok(&app.adapt_json())
}

async fn adapt_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let action = string(&map, "action")?;
    let source = || -> Result<PackageSource, AppError> {
        let text = optional_string(&map, "source")?
            .ok_or_else(|| AppError::InvalidRequest(format!("{action} 需要 source")))?;
        PackageSource::parse(text).map_err(|e| AppError::InvalidRequest(e.to_string()))
    };
    match action {
        "load" => accepted(&app.start_adapt(source()?, true)?),
        "verify" => accepted(&app.start_adapt(source()?, false)?),
        "unload" => ok(&app.unload_package()?),
        "rollback" => ok(&app.rollback_adapt()?),
        other => Err(AppError::InvalidRequest(format!(
            "action 应为 load、verify、unload 或 rollback，实际为 {other}"
        ))),
    }
}

fn trust_json(trust: &deskrawl_adapt::TrustStore) -> Value {
    json!({ "keys": trust.keys() })
}

async fn trust_get(State(app): AppState) -> ApiResult {
    ok(&trust_json(&app.load_trust()?))
}

async fn trust_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    if map.get("confirm") != Some(&Value::Bool(true)) {
        return Err(AppError::InvalidRequest(
            "修改信任库需要 confirm: true".to_owned(),
        ));
    }
    let action = string(&map, "action")?;
    let id = string(&map, "id")?;
    match action {
        "add" => {
            let public_key = string(&map, "public_key")?;
            let label = optional_string(&map, "label")?.unwrap_or("");
            let key = TrustedKey::new(id, label, public_key, &deskrawl_adapt::time::now_rfc3339())
                .map_err(|e| AppError::InvalidRequest(e.to_string()))?;
            let (trust, ()) = app.update_trust(|trust| {
                trust
                    .add(key)
                    .map_err(|e| AppError::InvalidRequest(e.to_string()))
            })?;
            app.log(
                "adapt",
                "trust_added",
                format!("信任库加入公钥 {id}"),
                json!({ "id": id, "label": label }),
            );
            ok(&trust_json(&trust))
        }
        "remove" => {
            let (trust, removed) = app.update_trust(|trust| {
                if trust.get(id).is_none() {
                    return Err(AppError::NotFound(format!("信任库中没有 id {id}")));
                }
                trust
                    .remove(id)
                    .map_err(|e| AppError::InvalidRequest(e.to_string()))
            })?;
            app.log(
                "adapt",
                "trust_removed",
                format!("信任库删除公钥 {}", removed.id),
                json!({ "id": removed.id }),
            );
            ok(&trust_json(&trust))
        }
        other => Err(AppError::InvalidRequest(format!(
            "action 应为 add 或 remove，实际为 {other}"
        ))),
    }
}

// ---- 监控与设置 ----

async fn monitor(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let enabled = boolean(&map, "enabled")?;
    let current = app.settings().monitor;
    let interval_secs = optional_u32(&map, "interval_secs")?.unwrap_or(current.interval_secs);
    let auto_lock_new = map
        .get("auto_lock_new")
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| AppError::InvalidRequest("auto_lock_new 应为布尔值".to_owned()))
        })
        .transpose()?
        .unwrap_or(current.auto_lock_new);
    check_interval(interval_secs).map_err(AppError::InvalidRequest)?;
    let monitor = app.set_monitor(MonitorSettings {
        enabled,
        interval_secs,
        auto_lock_new,
    })?;
    ok(&json!({ "monitor": monitor }))
}

async fn settings_get(State(app): AppState) -> ApiResult {
    ok(&app.settings_json()?)
}

async fn settings_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let next =
        Settings::from_value(required(&map, "settings")?).map_err(AppError::InvalidRequest)?;
    let expected = string(&map, "expected_revision")?;
    let confirmed = map.get("confirm_allow_online") == Some(&Value::Bool(true));
    let mut enabled_online = false;
    let (settings, revision) = app.update_settings(Some(expected), true, |settings| {
        if next.writes.allow_online && !settings.writes.allow_online {
            if !confirmed {
                return Err(AppError::InvalidRequest(
                    "允许对在线角色写入需要 confirm_allow_online: true".to_owned(),
                ));
            }
            enabled_online = true;
        }
        *settings = next;
        Ok(())
    })?;
    app.log(
        "settings",
        "settings_saved",
        "保存设置".to_owned(),
        json!({ "revision": revision }),
    );
    if enabled_online {
        app.log(
            "settings",
            "allow_online_enabled",
            "已允许对在线角色写入（在线存档由服务器保存，本地备份无法回滚）".to_owned(),
            json!({ "revision": revision }),
        );
    }
    ok(&json!({ "settings": settings, "revision": revision }))
}

async fn settings_reset(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let section = string(&map, "section")?.to_owned();
    let (settings, revision) = app.update_settings(None, true, |settings| {
        settings
            .reset_section(&section)
            .map_err(AppError::InvalidRequest)
    })?;
    app.log(
        "settings",
        "settings_reset",
        format!("重置设置区块 {section}"),
        json!({ "section": section, "revision": revision }),
    );
    ok(&json!({ "settings": settings, "revision": revision }))
}

async fn open_folder(State(app): AppState) -> ApiResult {
    let root = app.store().data_dir().root().to_path_buf();
    app.desktop()
        .open_folder(&root)
        .map_err(AppError::Internal)?;
    ok(&json!({ "ok": true }))
}

async fn settings_clear_cache(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    if !boolean(&map, "confirm")? {
        return Err(AppError::InvalidRequest("必须传 confirm: true".to_owned()));
    }
    ok(&app.clear_cache()?)
}

// ---- 日志与窗口 ----

async fn logs(State(app): AppState, uri: Uri) -> ApiResult {
    let query = parse_log_query(uri.query())?;
    let result = app.action_log().query(&query)?;
    ok(&json!({ "entries": result.entries, "skipped_lines": result.skipped_lines }))
}

// ---- 写操作 ----

fn write_accepted(ids: &(String, String)) -> ApiResult {
    Ok(json_value_response(
        StatusCode::ACCEPTED,
        &json!({ "operation_id": ids.0, "receipt_id": ids.1 }),
    ))
}

async fn inventory_write(app: &Arc<App>, body: &[u8], target: bool) -> ApiResult {
    let map = object(body)?;
    let request = WriteRequest {
        mode: WriteMode::parse(string(&map, "mode")?)?,
        source: WriteSource::Manual,
        target,
        items: parse_items(map.get("items"))?,
        truncated: 0,
    };
    write_accepted(&app.start_write(request).await?)
}

async fn inventory_lock(State(app): AppState, body: Bytes) -> ApiResult {
    inventory_write(&app, &body, true).await
}

async fn inventory_unlock(State(app): AppState, body: Bytes) -> ApiResult {
    inventory_write(&app, &body, false).await
}

async fn rules_apply(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let mode = WriteMode::parse(string(&map, "mode")?)?;
    let expected = string(&map, "expected_snapshot")?;
    let scope = crate::app::parity::Scope::parse(map.get("scope").and_then(Value::as_str))?;
    let mut request = app.lock_plan_scoped(expected, scope)?;
    request.mode = mode;
    write_accepted(&app.start_write(request).await?)
}

async fn inventory_unlock_all(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let mode = WriteMode::parse(string(&map, "mode")?)?;
    let expected = string(&map, "expected_snapshot")?;
    let scope = crate::app::parity::Scope::parse(map.get("scope").and_then(Value::as_str))?;
    let mut request = app.unlock_all_plan(expected, scope)?;
    request.mode = mode;
    write_accepted(&app.start_write(request).await?)
}

async fn inventory_export(State(app): AppState, uri: Uri) -> ApiResult {
    let mut scope = crate::app::parity::Scope::All;
    let mut format = "json".to_owned();
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        match decode_component(raw_key)?.as_str() {
            "scope" => {
                scope = crate::app::parity::Scope::parse(Some(&decode_component(raw_value)?))?
            }
            "format" => format = decode_component(raw_value)?,
            _ => {}
        }
    }
    let (content_type, body) = app.export_items(scope, &format)?;
    let filename = if format == "csv" {
        "items.csv"
    } else {
        "items.json"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&content_type).map_err(|e| AppError::Internal(e.to_string()))?,
        )
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .body(Body::from(body))
        .map_err(|e| AppError::Internal(e.to_string()))
}

async fn ledger(State(app): AppState, uri: Uri) -> ApiResult {
    let mut kind: Option<String> = None;
    let mut limit = 200usize;
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        match decode_component(raw_key)?.as_str() {
            "kind" => kind = Some(decode_component(raw_value)?),
            "limit" => {
                limit = decode_component(raw_value)?
                    .parse()
                    .map_err(|_| AppError::InvalidRequest("limit 应为正整数".to_owned()))?;
            }
            _ => {}
        }
    }
    ok(&app.ledger_query(kind.as_deref(), limit))
}

async fn receipts(State(app): AppState, uri: Uri) -> ApiResult {
    let mut limit = 50usize;
    let mut before = None;
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(raw_key)?;
        let value = decode_component(raw_value)?;
        match key.as_str() {
            "limit" if !value.is_empty() => {
                limit = value.parse().map_err(|_| {
                    AppError::InvalidRequest(format!("limit 应为正整数，实际为 {value}"))
                })?;
            }
            "limit" => {}
            "before" if !value.is_empty() => before = Some(value),
            "before" => {}
            other => {
                return Err(AppError::InvalidRequest(format!("未知参数 {other}")));
            }
        }
    }
    let files = app.store().list_receipts(limit, before.as_deref())?;
    let entries: Vec<Value> = files.iter().map(receipt_entry).collect();
    ok(&json!({ "receipts": entries }))
}

async fn receipt(
    State(app): AppState,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult {
    match app.store().read_receipt(&id)? {
        Some(value) => ok(&value),
        None => Err(AppError::NotFound(format!("回执 {id} 不存在"))),
    }
}

// ---- 托管 ----

async fn managed_get(State(app): AppState) -> ApiResult {
    ok(&app.managed_json().await?)
}

async fn managed_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let settings = require_object(&map, "settings")?.clone();
    let confirm_risk = match map.get("confirm_risk") {
        None | Some(Value::Null) => false,
        Some(_) => boolean(&map, "confirm_risk")?,
    };
    ok(&app.managed_set_settings(settings, confirm_risk).await?)
}

async fn managed_run(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    ok(&app.managed_command(Command::Run).await?)
}

async fn managed_pause(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    ok(&app.managed_command(Command::Pause).await?)
}

async fn managed_stop(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let rollback = match map.get("rollback") {
        None | Some(Value::Null) => false,
        Some(_) => boolean(&map, "rollback")?,
    };
    ok(&app.managed_command(Command::Stop { rollback }).await?)
}

async fn managed_reset(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    ok(&app.managed_command(Command::Reset).await?)
}

async fn managed_return_stop(State(app): AppState, body: Bytes) -> ApiResult {
    if !body.is_empty() {
        object(&body)?;
    }
    ok(&app.managed_command(Command::ReturnTownAndStop).await?)
}

async fn managed_drag_confirm(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let confirmed = boolean(&map, "confirmed")?;
    ok(&app.set_drag_confirmed(confirmed).await?)
}

async fn managed_executor(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let action = match map.get("action").and_then(Value::as_str) {
        Some("deposit") => BulkAction::Deposit,
        Some("salvage") => BulkAction::Salvage,
        Some("sell") => BulkAction::Sell,
        _ => {
            return Err(AppError::InvalidRequest(
                "action 应为 deposit、salvage 或 sell".to_owned(),
            ));
        }
    };
    let rarity = match map.get("rarity") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => {
            return Err(AppError::InvalidRequest(
                "rarity 应为非空字符串或 null".to_owned(),
            ));
        }
    };
    let mode = match map.get("mode").and_then(Value::as_str) {
        Some("dry_run") => BulkMode::DryRun,
        Some("test") => BulkMode::Test,
        Some("apply") => {
            return Err(AppError::InvalidRequest(
                "此接口仅允许 dry_run 或 test 模式".to_owned(),
            ));
        }
        _ => {
            return Err(AppError::InvalidRequest(
                "mode 应为 dry_run 或 test".to_owned(),
            ));
        }
    };
    ok(&app.run_executor_action(action, rarity, mode).await?)
}

async fn storage_get(State(app): AppState) -> ApiResult {
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.storage_json())
        .await
        .map_err(|err| AppError::Internal(format!("后台任务异常结束：{err}")))??;
    ok(&value)
}

async fn storage_zones_put(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let zones_value = required(&map, "zones")?;
    let zones_map = zones_value
        .as_object()
        .ok_or_else(|| AppError::InvalidRequest("zones 应为对象".to_owned()))?;
    if zones_map.is_empty() {
        return Err(AppError::InvalidRequest("zones 不能为空".to_owned()));
    }
    let mut zones = std::collections::BTreeMap::new();
    for (key, value) in zones_map {
        let category = SlotCategory::parse(key).ok_or_else(|| {
            AppError::InvalidRequest(format!(
                "未知物品类别 {key}，可选 material、consumable、equipment、rune、gem、commodity"
            ))
        })?;
        let page = value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| AppError::InvalidRequest(format!("zones.{key} 应为非负整数页号")))?;
        zones.insert(category, page);
    }
    let expected = optional_string(&map, "expected_revision")?.map(str::to_owned);
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || {
        worker.update_storage_zones(zones, expected.as_deref())
    })
    .await
    .map_err(|err| AppError::Internal(format!("后台任务异常结束：{err}")))??;
    ok(&value)
}

async fn storage_receipts(State(app): AppState, uri: Uri) -> ApiResult {
    let mut limit = 20usize;
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair
            .split_once('=')
            .ok_or_else(|| AppError::InvalidRequest("查询参数应为 key=value".to_owned()))?;
        let key = decode_component(raw_key)?;
        let value = decode_component(raw_value)?;
        if key != "limit" {
            return Err(AppError::InvalidRequest(format!("未知参数 {key}")));
        }
        if value.is_empty() {
            continue;
        }
        limit = value
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| AppError::InvalidRequest("limit 必须在 1–100 之间".to_owned()))?;
    }
    let worker = Arc::clone(&app);
    let receipts = tokio::task::spawn_blocking(move || worker.storage_transfer_receipts(limit))
        .await
        .map_err(|err| AppError::Internal(format!("后台任务异常结束：{err}")))??;
    ok(&json!({ "receipts": receipts }))
}

fn parse_transfer_spec(map: &Map<String, Value>) -> Result<TransferSpec, AppError> {
    let direction = parse_transfer_direction(string(map, "direction")?).ok_or_else(|| {
        AppError::InvalidRequest("direction 应为 deposit、withdraw 或 reshelve".to_owned())
    })?;
    let indices = parse_transfer_indices(required(map, "indices")?)?;
    let include_locked = match map.get("include_locked") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(AppError::InvalidRequest(
                "include_locked 应为布尔值".to_owned(),
            ));
        }
    };
    Ok(TransferSpec {
        direction,
        indices,
        include_locked,
    })
}

async fn storage_transfer_preview(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let spec = parse_transfer_spec(&map)?;
    let worker = Arc::clone(&app);
    let value = tokio::task::spawn_blocking(move || worker.storage_transfer_preview(&spec))
        .await
        .map_err(|err| AppError::Internal(format!("后台任务异常结束：{err}")))??;
    ok(&value)
}

async fn storage_transfer_execute(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let spec = parse_transfer_spec(&map)?;
    let plan_hash = string(&map, "plan_hash")?.to_owned();
    let confirm = boolean(&map, "confirm")?;
    ok(&app
        .storage_transfer_execute(spec, plan_hash, confirm)
        .await?)
}

/// `POST /api/v1/storage/move`：单步搬运（宿主接入 `MoveSlot`，强制要求确认、备份存档并写回执）。
async fn storage_move(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    require_confirm(&map, "单步搬运")?;
    let direction = parse_direction(string(&map, "direction")?).ok_or_else(|| {
        AppError::InvalidRequest(
            "direction 应为 inventory-to-storage、storage-to-inventory 或 storage-to-storage"
                .to_owned(),
        )
    })?;
    let spec = StorageMoveSpec {
        direction,
        from: required_u32(&map, "from")?,
        to: required_u32(&map, "to")?,
        count: required_u32(&map, "count")?,
    };
    spec.validate().map_err(AppError::InvalidRequest)?;
    ok(&app.storage_move(spec).await?)
}

async fn window_activate(State(app): AppState) -> ApiResult {
    if app.desktop().activate_window() {
        ok(&json!({ "ok": true }))
    } else {
        Err(AppError::Disabled(
            "无窗口模式下没有可激活的窗口".to_owned(),
        ))
    }
}

async fn window_hotkey_capture(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    let worker = Arc::clone(&app);
    let result = tokio::task::spawn_blocking(move || {
        worker.desktop().capture_hotkey(HOTKEY_CAPTURE_TIMEOUT)
    })
    .await
    .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))?;
    match result {
        HotkeyCapture::Pressed(hotkey) => ok(&json!({ "hotkey": hotkey.to_string() })),
        HotkeyCapture::Cancelled => ok(&json!({ "hotkey": null, "reason": "cancelled" })),
        HotkeyCapture::TimedOut => ok(&json!({ "hotkey": null, "reason": "timeout" })),
        HotkeyCapture::Rejected(reason) => Err(AppError::InvalidRequest(reason)),
        HotkeyCapture::Busy => Err(AppError::Busy),
        HotkeyCapture::NoWindow => Err(AppError::Disabled(
            "无窗口模式下不注册热键，也不能捕获组合键".to_owned(),
        )),
    }
}

// ---- Steam（`docs/steam-spec.md`） ----

/// 只接受 `name=1` 形式的布尔参数，其他参数报错。
fn flag_query(uri: &Uri, name: &str) -> Result<bool, AppError> {
    let mut value = false;
    for pair in uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(raw_key)?;
        let val = decode_component(raw_value)?;
        match (key.as_str(), val.as_str()) {
            (k, "1") if k == name => value = true,
            (k, "0") if k == name => value = false,
            (k, other) if k == name => {
                return Err(AppError::InvalidRequest(format!(
                    "{name} 应为 0 或 1，实际为 {other}"
                )));
            }
            (k, _) => return Err(AppError::InvalidRequest(format!("未知参数 {k}"))),
        }
    }
    Ok(value)
}

fn require_confirm(map: &Map<String, Value>, what: &str) -> Result<(), AppError> {
    if map.get("confirm") == Some(&Value::Bool(true)) {
        Ok(())
    } else {
        Err(AppError::InvalidRequest(format!(
            "{what}需要 confirm: true"
        )))
    }
}

fn string_list(map: &Map<String, Value>, key: &str) -> Result<Vec<String>, AppError> {
    let invalid = || AppError::InvalidRequest(format!("{key} 应为字符串数组"));
    required(map, key)?
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
        .collect()
}

async fn steam_state(State(app): AppState, uri: Uri) -> ApiResult {
    if flag_query(&uri, "check")? {
        ok(&app.steam_check().await?)
    } else {
        ok(&app.steam_state_json())
    }
}

async fn steam_login(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    ok(&app.start_steam_login()?)
}

async fn steam_logout(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    ok(&app.steam_logout()?)
}

async fn steam_inventory(State(app): AppState, uri: Uri) -> ApiResult {
    let refresh = flag_query(&uri, "refresh")?;
    ok(&app.steam_inventory(refresh).await?)
}

async fn market_quotes(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let names = string_list(&map, "market_hash_names")?;
    ok(&app.market_quotes(names).await?)
}

async fn market_settings_get(State(app): AppState) -> ApiResult {
    ok(&app.market_settings_json())
}

async fn market_settings_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    for key in map.keys() {
        if !["currency", "steam_fee", "publisher_fee"].contains(&key.as_str()) {
            return Err(AppError::InvalidRequest(format!("未知字段 {key}")));
        }
    }
    let currency = optional_u32(&map, "currency")?;
    let fee = |key: &str| -> Result<Option<f64>, AppError> {
        match map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .map(Some)
                .ok_or_else(|| AppError::InvalidRequest(format!("{key} 应为数字"))),
        }
    };
    let (steam_fee, publisher_fee) = (fee("steam_fee")?, fee("publisher_fee")?);
    let (settings, revision) = app.update_settings(None, true, |settings| {
        if let Some(currency) = currency {
            settings.market.currency = currency;
        }
        if let Some(rate) = steam_fee {
            settings.market.steam_fee = rate;
        }
        if let Some(rate) = publisher_fee {
            settings.market.publisher_fee = rate;
        }
        Ok(())
    })?;
    app.log(
        "settings",
        "market_saved",
        format!(
            "保存市场设置：货币 {}，Steam 手续费 {}，游戏手续费 {}",
            settings.market.currency, settings.market.steam_fee, settings.market.publisher_fee
        ),
        json!({ "market": settings.market, "revision": revision }),
    );
    ok(&json!(settings.market))
}

async fn auction_preview(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let items = parse_sale_items(&map)?;
    ok(&app.auction_preview(&items)?)
}

async fn auction_start(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    require_confirm(&map, "上架出售")?;
    let items = parse_sale_items(&map)?;
    let expected_total = required(&map, "expected_total")?
        .as_u64()
        .ok_or_else(|| AppError::InvalidRequest("expected_total 应为非负整数".to_owned()))?;
    let expected_currency = required(&map, "expected_currency")?
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| AppError::InvalidRequest("expected_currency 应为非负整数".to_owned()))?;
    write_accepted(
        &app.start_auction_checked(&items, expected_total, Some(expected_currency))
            .await?,
    )
}

async fn auction_state(State(app): AppState) -> ApiResult {
    ok(&app.auction_state().await?)
}

async fn auction_cancel(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    require_confirm(&map, "撤销挂单")?;
    let ids = string_list(&map, "listing_ids")?;
    write_accepted(&app.start_cancel(ids).await?)
}

// ---- 更新 ----

async fn update_get(State(app): AppState) -> ApiResult {
    ok(&app.update_json())
}

async fn update_check(State(app): AppState, body: Bytes) -> ApiResult {
    object(&body)?;
    let value = app.start_update_check()?;
    Ok(json_value_response(StatusCode::ACCEPTED, &value))
}

async fn update_install(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    if map.get("saved") != Some(&Value::Bool(true)) {
        return Err(AppError::InvalidRequest(
            "安装更新需要 saved: true，确认已保存手头的工作".to_owned(),
        ));
    }
    accepted(&app.start_update_install()?)
}

// ---- M14（合成 / 成长预设 / 神秘商人规划 / 拍卖上传） ----

async fn m14_overview(State(app): AppState, uri: Uri) -> ApiResult {
    let refresh = flag_query(&uri, "refresh")?;
    let value = tokio::task::spawn_blocking(move || app.m14_overview(refresh))
        .await
        .map_err(|e| AppError::Internal(format!("M14 overview 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_settings_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let confirm_risk = match map.get("confirm_risk") {
        None | Some(Value::Null) => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| AppError::InvalidRequest("confirm_risk 应为布尔值".to_owned()))?,
    };
    let patch = match map.get("settings") {
        Some(Value::Object(obj)) => Value::Object(obj.clone()),
        Some(_) => {
            return Err(AppError::InvalidRequest(
                "settings 应为 JSON 对象".to_owned(),
            ));
        }
        None => {
            let mut m = map.clone();
            m.remove("confirm_risk");
            Value::Object(m)
        }
    };
    ok(&app.m14_update_settings(&patch, confirm_risk).await?)
}

async fn m14_cube_run(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let kind_str = string(&map, "kind")?;
    let kind = match kind_str {
        "gem" => deskrawl_core::cube_plan::CubeKind::Gem,
        "rune" => deskrawl_core::cube_plan::CubeKind::Rune,
        "equip" => deskrawl_core::cube_plan::CubeKind::Equip,
        _ => {
            return Err(AppError::InvalidRequest(
                "kind 只能为 gem / rune / equip".to_owned(),
            ));
        }
    };
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_batches = optional_u32(&map, "max_batches")?.unwrap_or(1);
    let target_from = optional_string(&map, "target_from")?.map(str::to_owned);
    let extra_keep_uids = match map.get("force_keep_uids") {
        None | Some(Value::Null) => Vec::new(),
        Some(_) => string_list(&map, "force_keep_uids")?,
    };
    let verify_window_ms = map
        .get("verify_window_ms")
        .and_then(Value::as_u64)
        .unwrap_or(crate::M14_DEFAULT_CUBE_VERIFY_MS);
    let value = tokio::task::spawn_blocking(move || {
        app.m14_cube_run(
            kind,
            max_batches,
            confirm_risk,
            target_from,
            extra_keep_uids,
            verify_window_ms,
        )
    })
    .await
    .map_err(|e| AppError::Internal(format!("M14 cube run 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_growth_run(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let scope = string(&map, "scope")?.to_owned();
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let class_key = optional_string(&map, "class_key")?.map(str::to_owned);
    let value =
        tokio::task::spawn_blocking(move || app.m14_growth_run(&scope, confirm_risk, class_key))
            .await
            .map_err(|e| AppError::Internal(format!("M14 growth run 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_pending_clear(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let kind = optional_string(&map, "kind")?.unwrap_or("cube").to_owned();
    let confirm_risk = map
        .get("confirm_risk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let value = tokio::task::spawn_blocking(move || app.m14_pending_clear(&kind, confirm_risk))
        .await
        .map_err(|e| AppError::Internal(format!("M14 pending clear 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_merchant_plan_get(State(app): AppState) -> ApiResult {
    let value = tokio::task::spawn_blocking(move || app.m14_merchant_plan(&json!({})))
        .await
        .map_err(|e| AppError::Internal(format!("M14 merchant plan 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_merchant_plan_post(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    let body_val = Value::Object(map);
    let value = tokio::task::spawn_blocking(move || app.m14_merchant_plan(&body_val))
        .await
        .map_err(|e| AppError::Internal(format!("M14 merchant plan 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_auction_status(State(app): AppState) -> ApiResult {
    let value = tokio::task::spawn_blocking(move || app.m14_auction_status())
        .await
        .map_err(|e| AppError::Internal(format!("M14 auction status 任务异常：{e}")))??;
    ok(&value)
}

async fn m14_auction_run(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    ok(&app.m14_auction_run(&Value::Object(map)).await?)
}

async fn m14_manual_auction_preview(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    ok(&app.m14_manual_auction_preview(&Value::Object(map)).await?)
}

async fn m14_manual_auction_submit(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    ok(&app.m14_manual_auction_submit(&Value::Object(map)).await?)
}

async fn m14_manual_auction_cancel(State(app): AppState, body: Bytes) -> ApiResult {
    let map = object(&body)?;
    ok(&app.m14_manual_auction_cancel(&Value::Object(map))?)
}
