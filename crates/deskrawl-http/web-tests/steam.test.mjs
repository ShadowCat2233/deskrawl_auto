// Steam 页纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据；SteamID 只出现打码形式。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { formatMinor, receiptItemText, receiptTitle } from "../web/assets/logic.js";
import {
  MAX_STEAM_ITEMS,
  filterItems,
  itemLabel,
  listingText,
  marketSettingsFromInputs,
  parsePrice,
  percentText,
  previewLine,
  previewWarnings,
  quoteText,
  saleBody,
  steamActions,
  steamFocusFor,
  steamStatus,
  undercutText,
} from "../web/assets/steam.js";

const MASKED = "*************1234";

describe("steamStatus / steamActions", () => {
  it("describes logged out, login window, valid and invalid sessions", () => {
    assert.equal(steamStatus(null).kind, "muted");
    assert.equal(steamStatus({ logged_in: false }).text, "未登录 Steam");
    assert.ok(steamStatus({ logged_in: false, login_window_open: true }).text.includes("官方页面"));
    assert.deepEqual(steamStatus({ logged_in: true, steam_id_masked: MASKED, session_valid: true }), {
      kind: "ok",
      text: `已登录 Steam 账号 ${MASKED}`,
    });
    assert.equal(steamStatus({ logged_in: true, steam_id_masked: MASKED, session_valid: false }).kind, "warn");
  });

  it("disables network actions offline but keeps logout", () => {
    const loggedOut = steamActions({ logged_in: false, offline: false });
    assert.equal(loggedOut.canLogin, true);
    assert.equal(loggedOut.canFetch, false);
    assert.equal(loggedOut.canLogout, false);
    const offline = steamActions({ logged_in: true, offline: true });
    assert.equal(offline.canLogin, false);
    assert.equal(offline.canFetch, false);
    assert.equal(offline.canCheck, false);
    assert.equal(offline.canLogout, true);
    assert.equal(steamActions({ logged_in: true, offline: false, session_valid: false }).canFetch, false);
    assert.equal(steamActions({ logged_in: false, offline: false, login_window_open: true }).canLogin, false);
    assert.equal(steamActions(null).canLogin, false);
  });
});

describe("prices", () => {
  it("parses buyer prices into minor units", () => {
    assert.equal(parsePrice("1.15"), 115);
    assert.equal(parsePrice("1,5"), 150);
    assert.equal(parsePrice(" 12 "), 1200);
    assert.equal(parsePrice("0.01"), 1);
    for (const bad of ["", "0", "0.00", "-1", "1.155", "abc", "1e3", "1.", null, undefined]) {
      assert.equal(parsePrice(bad), null, String(bad));
    }
  });

  it("formats minor units", () => {
    assert.equal(formatMinor(115), "1.15");
    assert.equal(formatMinor(5), "0.05");
    assert.equal(formatMinor(120000), "1200.00");
    assert.equal(formatMinor(null), "—");
    assert.equal(formatMinor(-1), "—");
  });

  it("builds sale bodies and reports errors", () => {
    assert.deepEqual(saleBody([{ assetid: "1", price: "1.15" }]), {
      body: { items: [{ assetid: "1", buyer_price: 115 }] },
      errors: [],
    });
    assert.equal(saleBody([]).body, null);
    const bad = saleBody([{ assetid: "1", price: "" }, { assetid: "2", price: "x" }]);
    assert.equal(bad.body, null);
    assert.equal(bad.errors.length, 2);
    const many = Array.from({ length: MAX_STEAM_ITEMS + 1 }, (_, i) => ({ assetid: String(i + 1), price: "1" }));
    assert.equal(saleBody(many).body, null);
  });
});

describe("inventory", () => {
  const items = [
    { assetid: "1", game_asset: "sword_a", game_black_mist: false, game_name: "阿尔法之刃", market_hash_name: "Alpha", marketable: true },
    { assetid: "2", game_asset: "sword_a", game_black_mist: true, name: "Alpha (Mist)", market_hash_name: "Alpha Mist", marketable: true },
    { assetid: "3", game_asset: null, market_hash_name: "Beta", marketable: false },
  ];

  it("labels and filters items", () => {
    assert.equal(itemLabel(items[0]), "阿尔法之刃");
    assert.equal(itemLabel(items[1]), "Alpha (Mist)");
    assert.equal(itemLabel({ assetid: "9" }), "assetid 9");
    assert.deepEqual(filterItems(items, { query: "beta" }).map((i) => i.assetid), ["3"]);
    assert.deepEqual(filterItems(items, { marketableOnly: true }).map((i) => i.assetid), ["1", "2"]);
    assert.deepEqual(filterItems(items, { query: "2" }).map((i) => i.assetid), ["2"]);
  });

  it("matches inventory slots to Steam items", () => {
    const slot = { item: { definition: { asset: "sword_a" }, instance: { is_black_mist: true } } };
    const focus = steamFocusFor(slot, "阿尔法之刃");
    assert.deepEqual(focus, { asset: "sword_a", blackMist: true, label: "阿尔法之刃" });
    assert.deepEqual(filterItems(items, { focus }).map((i) => i.assetid), ["2"]);
    const anyMist = steamFocusFor({ item: { definition: { asset: "sword_a" } } }, "x");
    assert.deepEqual(filterItems(items, { focus: anyMist }).map((i) => i.assetid), ["1", "2"]);
    assert.equal(steamFocusFor({ item: { definition: {} } }, "x"), null);
  });
});

describe("preview, quotes and listings", () => {
  it("explains preview lines and warnings", () => {
    const line = {
      market_hash_name: "Alpha",
      name: "Alpha",
      requested_buyer_price: 116,
      buyer_price: 115,
      seller_price: 100,
      steam_fee: 5,
      publisher_fee: 10,
      median_price: 300,
      warning: "far_below_median",
    };
    const text = previewLine(line);
    assert.ok(text.startsWith("Alpha：买家支付 1.15，实得 1.00"));
    assert.ok(text.includes("输入为 1.16"));
    assert.ok(text.includes("中位价 3.00"));
    const warnings = previewWarnings({ first_sale: true, items: [line] });
    assert.equal(warnings.length, 2);
    const mismatch = previewWarnings({
      currency: 1,
      currency_label: "美元 (USD)",
      reference_currency: 23,
      currency_mismatch: true,
      account_match: "mismatch",
      account_match_detail: "游戏账号与 Steam 登录账号不一致",
      items: [],
    });
    assert.equal(mismatch.length, 2);
    assert.match(mismatch[0], /美元 \(USD\)/);
    assert.match(mismatch[1], /不一致/);
    assert.deepEqual(previewWarnings({ first_sale: false, items: [{ ...line, warning: null }] }), []);
  });

  it("formats quotes and listings", () => {
    assert.equal(quoteText({ success: true, lowest_price: 110, median_price: 120, volume: 12 }), "最低 1.10，中位 1.20，24 小时成交 12");
    assert.equal(quoteText({ success: false }), "暂无行情");
    assert.equal(quoteText({ error: "限速" }), "查询失败：限速");
    assert.equal(
      listingText({ listing_id: "5001", name: "Alpha", buyer_price: 115, awaiting_confirmation: true }),
      "Alpha · 买家支付 1.15 · 等待手机确认",
    );
    assert.equal(listingText({ listing_id: "5002", assetid: "7", buyer_price: null }), "assetid 7 · 价格未知");
    assert.equal(undercutText({ success: true, lowest_price: 115 }), "1.14");
    assert.equal(undercutText({ success: true, lowest_price: 1 }), null);
    assert.equal(undercutText({ success: false, lowest_price: 115 }), null);
    assert.equal(undercutText(null), null);
  });
});

describe("market settings", () => {
  it("converts percentages and validates ranges", () => {
    assert.deepEqual(marketSettingsFromInputs({ currency: "23", steamFee: "5", publisherFee: "10" }), {
      body: { currency: 23, steam_fee: 0.05, publisher_fee: 0.1 },
      errors: [],
    });
    assert.equal(marketSettingsFromInputs({ currency: "0", steamFee: "60", publisherFee: "" }).errors.length, 3);
    assert.equal(percentText(0.05), "5");
    assert.equal(percentText(0.125), "12.5");
  });
});

describe("Steam receipts", () => {
  it("titles sell and cancel receipts", () => {
    const sell = {
      source: "steam",
      action: "sell",
      mode: "apply",
      outcome: "failed",
      items: [
        { action: { kind: "sell", assetid: "1", buyer_price: 115, seller_price: 100 }, outcome: "listed" },
        { action: { kind: "sell", assetid: "2", buyer_price: 115, seller_price: 100 }, outcome: "failed", error: "已不在库存中" },
        { action: { kind: "sell", assetid: "3", buyer_price: 115, seller_price: 100 }, outcome: "skipped" },
      ],
    };
    assert.equal(receiptTitle(sell), "Steam 上架出售 3 项 · 失败");
    assert.equal(receiptItemText(sell.items[0]), "assetid 1 · 买家支付 1.15（实得 1.00）：已上架");
    assert.equal(receiptItemText(sell.items[1]), "assetid 2 · 买家支付 1.15（实得 1.00）：失败（已不在库存中）");
    const cancel = {
      source: "steam",
      action: "cancel_listing",
      outcome: "ok",
      items: [{ action: { kind: "cancel_listing", listing_id: "5001" }, outcome: "ok" }],
    };
    assert.equal(receiptTitle(cancel), "Steam 撤销挂单 1 项 · 成功");
    assert.equal(receiptItemText(cancel.items[0]), "挂单 5001：已完成");
    assert.equal(
      receiptItemText({ action: { kind: "sell", assetid: "4", buyer_price: 115, seller_price: 100 }, outcome: "awaiting_mobile_confirmation" }),
      "assetid 4 · 买家支付 1.15（实得 1.00）：已提交，等待手机确认",
    );
  });
});
