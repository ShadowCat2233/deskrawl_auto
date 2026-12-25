// Steam 页（M9c）的纯函数：状态文字、价格解析、库存筛选与出售请求体。不访问 DOM 与网络。

import { formatMinor } from "./logic.js";

export { formatMinor };

// 每次行情查询、出售或撤单最多的项数（与服务端一致）。
export const MAX_STEAM_ITEMS = 20;
// 价格上限（最小货币单位，与服务端一致）。
export const MAX_PRICE = 1e12;

// 状态行：{kind, text}，kind 为 ok / warn / muted。
export function steamStatus(state) {
  if (!state) {
    return { kind: "muted", text: "正在读取 Steam 状态……" };
  }
  if (!state.logged_in) {
    if (state.login_window_open) {
      return { kind: "muted", text: "登录窗口已打开，请在其中的 Steam 官方页面完成登录。" };
    }
    return { kind: "muted", text: "未登录 Steam" };
  }
  if (state.session_valid === false) {
    return { kind: "warn", text: `账号 ${state.steam_id_masked} 的会话已失效，请重新登录。` };
  }
  return { kind: "ok", text: `已登录 Steam 账号 ${state.steam_id_masked}` };
}

// 各按钮是否可用。离线时只能退出登录与修改市场设置。
export function steamActions(state) {
  const online = Boolean(state) && !state.offline;
  const loggedIn = Boolean(state?.logged_in);
  return {
    canLogin: online && !state?.login_window_open,
    canCheck: online && loggedIn,
    canLogout: loggedIn || Boolean(state?.login_window_open),
    canFetch: online && loggedIn && state?.session_valid !== false,
  };
}

// 用户输入的买家价（例如 "1.15"、"1,15"、"12"）→ 最小货币单位；无效时为 null。
export function parsePrice(text) {
  const trimmed = String(text ?? "").trim().replace(",", ".");
  const match = /^(\d{1,10})(?:\.(\d{1,2}))?$/.exec(trimmed);
  if (!match) {
    return null;
  }
  const cents = Number(match[1]) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
  return cents > 0 && cents <= MAX_PRICE ? cents : null;
}

// 物品显示名：游戏内名称优先，其次 Steam 名称与市场名称。
export function itemLabel(item) {
  return item?.game_name || item?.name || item?.market_hash_name || `assetid ${item?.assetid ?? "?"}`;
}

// Steam 物品是否对应背包中的某件游戏物品（同一资源名与黑雾状态）。
export function matchesGameItem(item, focus) {
  if (!focus?.asset || item?.game_asset !== focus.asset) {
    return false;
  }
  return focus.blackMist === null || focus.blackMist === undefined || Boolean(item.game_black_mist) === focus.blackMist;
}

// 背包格子 → Steam 库存的筛选条件 {asset, blackMist, label}；没有资源名时为 null。
export function steamFocusFor(slot, label) {
  const asset = slot?.item?.definition?.asset;
  if (!asset) {
    return null;
  }
  const blackMist = slot.item.instance?.is_black_mist;
  return { asset, blackMist: typeof blackMist === "boolean" ? blackMist : null, label };
}

// 按关键字、对应的游戏物品与“只看可出售”筛选。
export function filterItems(items, { query = "", focus = null, marketableOnly = false } = {}) {
  const needle = query.trim().toLowerCase();
  return (items ?? []).filter((item) => {
    if (marketableOnly && !item.marketable) return false;
    if (focus && !matchesGameItem(item, focus)) return false;
    if (!needle) return true;
    return [item.game_name, item.name, item.market_hash_name, item.assetid]
      .filter(Boolean)
      .some((text) => String(text).toLowerCase().includes(needle));
  });
}

// 所选物品与价格输入 → 预览/出售请求体；有错误时 body 为 null。
// `selection` 为 [{assetid, price: 输入文本}]。
export function saleBody(selection) {
  const errors = [];
  if (!selection.length) {
    errors.push("请先选择要出售的物品。");
  }
  if (selection.length > MAX_STEAM_ITEMS) {
    errors.push(`一次最多出售 ${MAX_STEAM_ITEMS} 件。`);
  }
  const items = [];
  for (const entry of selection) {
    const price = parsePrice(entry.price);
    if (price === null) {
      errors.push(`assetid ${entry.assetid} 的买家价无效（例如 1.15）。`);
    } else {
      items.push({ assetid: entry.assetid, buyer_price: price });
    }
  }
  return errors.length ? { body: null, errors } : { body: { items }, errors };
}

// 预览中的一行说明。
export function previewLine(line) {
  const parts = [
    `买家支付 ${formatMinor(line.buyer_price)}`,
    `实得 ${formatMinor(line.seller_price)}`,
    `Steam 手续费 ${formatMinor(line.steam_fee)}`,
    `游戏手续费 ${formatMinor(line.publisher_fee)}`,
  ];
  if (line.buyer_price !== line.requested_buyer_price) {
    parts.push(`（按费率取整，输入为 ${formatMinor(line.requested_buyer_price)}）`);
  }
  if (line.median_price !== null && line.median_price !== undefined) {
    parts.push(`中位价 ${formatMinor(line.median_price)}`);
  }
  return `${line.name || line.market_hash_name}：${parts.join("，")}`;
}

// 预览的提醒（币种不一致、账号不一致、首次出售、远低于中位价）。
export function previewWarnings(preview) {
  const out = [];
  if (preview?.currency_mismatch) {
    out.push(
      `注意：账号真实钱包币种为 ${preview.currency_label || `货币 #${preview.currency}`}，与参考设置（货币 #${preview.reference_currency}）不同！上架将按真实钱包币种计价。`,
    );
  }
  if (preview?.account_match === "mismatch") {
    out.push(preview.account_match_detail || "游戏账号与 Steam 登录账号不一致，已阻止出售。");
  }
  if (preview?.first_sale) {
    out.push("这是本数据目录中的第一次出售，只允许 1 件；成功上架后才允许批量。");
  }
  for (const line of preview?.items ?? []) {
    if (line.warning === "far_below_median") {
      out.push(`${line.name || line.market_hash_name} 的买家价不到中位价的一半，请确认没有输错。`);
    }
  }
  return out;
}

// 挂单的一行说明。
export function listingText(listing) {
  const name = listing.name || listing.market_hash_name || `assetid ${listing.assetid ?? "?"}`;
  const price = listing.buyer_price === null || listing.buyer_price === undefined ? "价格未知" : `买家支付 ${formatMinor(listing.buyer_price)}`;
  return `${name} · ${price}${listing.awaiting_confirmation ? " · 等待手机确认" : ""}`;
}

// 行情的一行说明。
export function quoteText(quote) {
  if (quote.error) {
    return `查询失败：${quote.error}`;
  }
  if (!quote.success) {
    return "暂无行情";
  }
  const parts = [];
  if (quote.lowest_price !== null && quote.lowest_price !== undefined) parts.push(`最低 ${formatMinor(quote.lowest_price)}`);
  if (quote.median_price !== null && quote.median_price !== undefined) parts.push(`中位 ${formatMinor(quote.median_price)}`);
  if (quote.volume !== null && quote.volume !== undefined) parts.push(`24 小时成交 ${quote.volume}`);
  return parts.length ? parts.join("，") : "暂无行情";
}

// “最低价减 1”的买家价输入文本；没有可用的最低价时为 null。
export function undercutText(quote) {
  const lowest = quote?.lowest_price;
  if (!quote?.success || !Number.isSafeInteger(lowest) || lowest < 2) {
    return null;
  }
  return formatMinor(lowest - 1);
}

// 市场设置表单 → 请求体（费率按百分比输入）。
export function marketSettingsFromInputs({ currency, steamFee, publisherFee }) {
  const errors = [];
  const cur = Number(currency);
  if (!Number.isInteger(cur) || cur < 1 || cur > 255) {
    errors.push("货币代码应为 1–255 的整数。");
  }
  const rate = (text, label) => {
    const value = Number(String(text).trim());
    if (String(text).trim() === "" || !Number.isFinite(value) || value < 0 || value > 50) {
      errors.push(`${label}应为 0–50 之间的百分比。`);
      return null;
    }
    return Math.round(value * 10000) / 1000000;
  };
  const steam_fee = rate(steamFee, "Steam 手续费");
  const publisher_fee = rate(publisherFee, "游戏手续费");
  return errors.length ? { body: null, errors } : { body: { currency: cur, steam_fee, publisher_fee }, errors };
}

// 小数费率 → 百分比文本，例如 0.05 → "5"。
export function percentText(rate) {
  return String(Math.round(Number(rate) * 1000000) / 10000);
}
