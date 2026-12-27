// Steam 页（M9c）：登录状态、Steam 库存与行情、出售预览与确认、挂单与撤单、市场设置。
// 登录只在独立窗口的 Steam 官方页面进行；本页不接触账号、密码或 Cookie。

import { button, confirmDialog, el, field, replace, toast } from "./dom.js";
import { formatTime } from "./logic.js";
import {
  MAX_STEAM_ITEMS,
  filterItems,
  formatMinor,
  itemLabel,
  listingText,
  marketSettingsFromInputs,
  percentText,
  previewLine,
  previewWarnings,
  quoteText,
  saleBody,
  steamActions,
  steamStatus,
  undercutText,
} from "./steam.js";

export function createSteam(ctx, root) {
  const { store, api } = ctx;
  let inventory = null;
  let listings = null;
  let relistPriceText = "";
  let relisting = false;
  let autoRefreshListings = false;
  let autoRefreshTimer = null;
  let quotes = new Map();
  let market = null;
  // assetid → 输入的买家价文本
  const selected = new Map();
  const cancelSelected = new Set();
  let query = "";
  let marketableOnly = true;

  const statusCard = el("section", { class: "card", attrs: { "aria-label": "Steam 账号", "aria-live": "polite" } });
  const inventoryCard = el("section", { class: "card", attrs: { "aria-label": "Steam 库存" } });
  const listingsCard = el("section", { class: "card", attrs: { "aria-label": "我的挂单" } });
  const settingsCard = el("section", { class: "card", attrs: { "aria-label": "市场设置" } });
  replace(
    root,
    el(
      "p",
      { class: "banner" },
      el("span", {
        text: "登录在独立窗口的 Steam 官方页面中进行，助手不接触你的账号与密码；会话只以 Windows 加密的形式保存在本机数据目录。出售与撤单前都会再次确认，上架可能需要在 Steam 手机令牌中确认。",
      }),
    ),
    el("div", { class: "settings-layout" }, el("div", {}, statusCard, inventoryCard), el("div", {}, listingsCard, settingsCard)),
  );

  function state() {
    return store.steam;
  }

  async function loadState(check = false) {
    try {
      store.steam = await api.get(check ? "/steam/state?check=1" : "/steam/state");
      render();
    } catch (err) {
      ctx.reportError(err, "读取 Steam 状态失败：");
    }
  }

  async function loadMarket() {
    try {
      market = await api.get("/market/settings");
      renderSettings();
    } catch (err) {
      ctx.reportError(err, "读取市场设置失败：");
    }
  }

  function steamError(err, prefix) {
    if (err?.info?.code === "steam_rate_limited" && err.info.retry_after) {
      toast(`${prefix}Steam 请求过于频繁，请 ${err.info.retry_after} 秒后再试。`, "error");
    } else if (err?.info) {
      ctx.reportError(err, prefix);
    } else {
      toast(prefix + String(err?.message ?? err), "error");
    }
  }

  async function fetchInventory(node, refresh) {
    if (node) node.disabled = true;
    try {
      inventory = await api.get(refresh ? "/steam/inventory?refresh=1" : "/steam/inventory");
      for (const assetid of [...selected.keys()]) {
        if (!inventory.items.some((i) => i.assetid === assetid)) selected.delete(assetid);
      }
      renderInventory();
    } catch (err) {
      steamError(err, "读取 Steam 库存失败：");
    } finally {
      if (node) node.disabled = false;
    }
  }

  async function fetchQuotes(node) {
    const names = [
      ...new Set(
        [...selected.keys()]
          .map((assetid) => inventory?.items.find((i) => i.assetid === assetid)?.market_hash_name)
          .filter(Boolean),
      ),
    ];
    if (!names.length) {
      toast("请先选择要查询行情的物品。", "error");
      return;
    }
    if (names.length > MAX_STEAM_ITEMS) {
      toast(`一次最多查询 ${MAX_STEAM_ITEMS} 个物品。`, "error");
      return;
    }
    if (node) node.disabled = true;
    try {
      const result = await api.post("/market/quotes", { market_hash_names: names });
      for (const quote of result.quotes) {
        quotes.set(quote.market_hash_name, quote);
      }
      renderInventory();
    } catch (err) {
      steamError(err, "查询行情失败：");
    } finally {
      if (node) node.disabled = false;
    }
  }

  async function sell(node) {
    const selection = [...selected.entries()].map(([assetid, price]) => ({ assetid, price }));
    const { body, errors } = saleBody(selection);
    if (!body) {
      toast(errors.join(" "), "error");
      return;
    }
    node.disabled = true;
    try {
      const preview = await api.post("/auction/preview", body);
      const ok = await confirmDialog({
        title: `上架出售 ${preview.items.length} 件`,
        body: [
          ...previewWarnings(preview).map((text) => el("p", { class: "banner banner-warn small", text })),
          el("ul", { class: "preview-list" }, ...preview.items.map((line) => el("li", { text: previewLine(line) }))),
          `合计：买家支付 ${formatMinor(preview.total_buyer)}，你实得 ${formatMinor(preview.total_seller)}（货币代码 ${preview.currency}）。`,
          "确认后会逐件提交到 Steam 社区市场；任一件失败，其余不再提交。上架后可能需要在 Steam 手机令牌中确认。",
        ],
        confirmText: "确认上架",
        danger: true,
      });
      if (!ok) return;
      await api.post("/auction/start", {
        ...body,
        confirm: true,
        expected_total: preview.total_seller,
        expected_currency: preview.currency,
      });
      selected.clear();
      toast("已开始上架，结果见回执页。", "ok");
      renderInventory();
    } catch (err) {
      steamError(err, "上架失败：");
    } finally {
      node.disabled = false;
    }
  }

  async function fetchListings(node) {
    if (node) node.disabled = true;
    try {
      listings = await api.get("/auction/state");
      for (const id of [...cancelSelected]) {
        if (!listings.listings.some((l) => l.listing_id === id)) cancelSelected.delete(id);
      }
      renderListings();
    } catch (err) {
      steamError(err, "读取挂单失败：");
    } finally {
      if (node) node.disabled = false;
    }
  }

  async function cancel(node) {
    const ids = [...cancelSelected];
    if (!ids.length || ids.length > MAX_STEAM_ITEMS) {
      toast(`请选择 1–${MAX_STEAM_ITEMS} 个挂单。`, "error");
      return;
    }
    const ok = await confirmDialog({
      title: `撤销 ${ids.length} 个挂单`,
      body: [
        el(
          "ul",
          { class: "preview-list" },
          ...ids.map((id) => el("li", { text: listingText(listings.listings.find((l) => l.listing_id === id) ?? { listing_id: id }) })),
        ),
        "撤销后物品回到 Steam 库存。任一项失败，其余不再提交。",
      ],
      confirmText: "确认撤销",
      danger: true,
    });
    if (!ok) return;
    node.disabled = true;
    try {
      await api.post("/auction/cancel", { listing_ids: ids, confirm: true });
      cancelSelected.clear();
      toast("已开始撤销，结果见回执页。", "ok");
    } catch (err) {
      steamError(err, "撤销失败：");
    } finally {
      node.disabled = false;
    }
  }

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  // 改价重挂：撤单 → 轮询库存确认物品回到库存（保留同一 assetid）→ 按新价重新预览并上架。
  async function relist(node, listing) {
    if (relisting) return;
    const { body, errors } = saleBody([{ assetid: listing.assetid, price: relistPriceText }]);
    if (!body) {
      toast(errors.join(" "), "error");
      return;
    }
    const ok = await confirmDialog({
      title: `改价重挂挂单 ${listing.listing_id}`,
      body: [
        el("p", { text: listingText(listing) }),
        "步骤：1) 撤销原挂单并等待物品回到 Steam 库存（最长轮询 60 秒）；2) 以新价格重新预览；3) 确认后按新价上架（可能需手机令牌确认）。",
        "任一步失败都会停止后续步骤，结果以回执与 Steam 页面为准。",
      ],
      confirmText: "撤单并继续改价",
      danger: true,
    });
    if (!ok) return;
    relisting = true;
    node.disabled = true;
    try {
      await api.post("/auction/cancel", { listing_ids: [listing.listing_id], confirm: true });
      cancelSelected.delete(listing.listing_id);
      toast("已提交撤单，正在等待物品回到库存……", "info");
      let item = null;
      for (let i = 0; i < 30; i++) {
        await sleep(2000);
        try {
          const inv = await api.get("/steam/inventory?refresh=1");
          item = (inv?.items ?? []).find((it) => it.assetid === listing.assetid) ?? null;
        } catch {
          item = null;
        }
        if (item) break;
      }
      if (!item) {
        toast("60 秒内未在 Steam 库存看到该物品回到库存，已停止重挂；请稍后刷新库存确认后再手动上架。", "error");
        await fetchListings(null);
        return;
      }
      inventory = { items: (inventory?.items ?? []).filter((it) => it.assetid !== item.assetid).concat(item) };
      const preview = await api.post("/auction/preview", body);
      const ok2 = await confirmDialog({
        title: "按新价重新上架",
        body: [
          ...previewWarnings(preview).map((text) => el("p", { class: "banner banner-warn small", text })),
          el("ul", { class: "preview-list" }, ...preview.items.map((line) => el("li", { text: previewLine(line) }))),
          `合计：买家支付 ${formatMinor(preview.total_buyer)}，你实得 ${formatMinor(preview.total_seller)}（货币代码 ${preview.currency}）。`,
        ],
        confirmText: "确认按新价上架",
        danger: true,
      });
      if (!ok2) {
        toast("已撤单并取回库存，未重新上架。", "info");
        renderInventory();
        return;
      }
      await api.post("/auction/start", {
        ...body,
        confirm: true,
        expected_total: preview.total_seller,
        expected_currency: preview.currency,
      });
      relistPriceText = "";
      toast("已按新价提交上架，结果见回执页。", "ok");
      renderInventory();
    } catch (err) {
      steamError(err, "改价重挂失败：");
    } finally {
      relisting = false;
      node.disabled = false;
    }
  }

  function renderStatus() {
    const s = state();
    const status = steamStatus(s);
    const actions = steamActions(s);
    replace(
      statusCard,
      el("h2", { text: "Steam 账号" }),
      el("p", {}, el("span", { class: "status-pill", data: { status: status.kind }, text: status.text })),
      s?.offline ? el("p", { class: "banner banner-warn small", text: "离线模式或网络已关闭：不会向 Steam 发送任何请求。" }) : null,
      s?.session_error ? el("p", { class: "banner banner-warn small", text: `会话文件无法读取：${s.session_error}` }) : null,
      s?.login_error ? el("p", { class: "banner banner-warn small", text: s.login_error }) : null,
      s?.checked_at ? el("p", { class: "muted small", text: `上次检查：${formatTime(s.checked_at)}` }) : null,
      s?.logged_in
        ? s?.wallet_verified
          ? el("p", {
              class: "small",
              text: `真实钱包币种：${s.wallet_currency_label || `货币 #${s.wallet_currency}`}（Steam 费率 ${(s.wallet_rates?.steam_fee * 100).toFixed(1)}% / 发行商费率 ${(s.wallet_rates?.publisher_fee * 100).toFixed(1)}%）`,
            })
          : el("p", {
              class: "banner banner-warn small",
              text: `钱包币种与费率尚未核验${s?.wallet_error ? `：${s.wallet_error}` : ""}。请先点击“检查会话”后再预览或上架。`,
            })
        : null,
      s?.logged_in && s?.account_match_detail
        ? el("p", {
            class: s.account_match === "mismatch" ? "banner banner-error small" : "muted small",
            text: `账号一致性：${s.account_match_detail}`,
          })
        : null,
      el(
        "div",
        { class: "button-row" },
        s?.logged_in
          ? null
          : button(
              "登录 Steam",
              (e) =>
                ctx.run(e.currentTarget, async () => {
                  store.steam = await api.post("/steam/login");
                  render();
                }),
              { kind: "primary", disabled: !actions.canLogin },
            ),
        button("检查会话", (e) => ctx.run(e.currentTarget, () => loadState(true)), { iconName: "refresh", disabled: !actions.canCheck }),
        button(
          "退出登录",
          async (e) => {
            const node = e.currentTarget;
            const ok = await confirmDialog({
              title: "退出 Steam 登录",
              body: ["删除本机保存的加密会话，并清空登录窗口的浏览数据。"],
              confirmText: "退出登录",
              danger: true,
            });
            if (!ok) return;
            await ctx.run(node, async () => {
              store.steam = await api.post("/steam/logout");
              inventory = null;
              listings = null;
              quotes = new Map();
              selected.clear();
              cancelSelected.clear();
              render();
            });
          },
          { kind: "danger-ghost", disabled: !actions.canLogout },
        ),
      ),
    );
  }

  function renderInventory() {
    const actions = steamActions(state());
    const header = [
      el("h2", { text: "Steam 库存" }),
      el(
        "div",
        { class: "button-row" },
        button("读取库存", (e) => fetchInventory(e.currentTarget, inventory !== null), { iconName: "refresh", disabled: !actions.canFetch }),
      ),
    ];
    if (!inventory) {
      replace(
        inventoryCard,
        ...header,
        el("p", { class: "muted", text: actions.canFetch ? "尚未读取库存。" : "登录 Steam 后可以读取本游戏的 Steam 库存。" }),
      );
      return;
    }
    const focus = store.steamFocus ?? null;
    const listHost = el("div");
    const renderList = () => {
      const items = filterItems(inventory.items, { query, focus, marketableOnly });
      const list = el("ul", { class: "steam-items" });
      for (const item of items) {
        const isSelected = selected.has(item.assetid);
        const quote = item.market_hash_name ? quotes.get(item.market_hash_name) : null;
        const check = el("input", {
          type: "checkbox",
          checked: isSelected,
          disabled: !item.marketable,
          attrs: { "aria-label": `选择 ${itemLabel(item)}` },
          on: {
            change: (e) => {
              if (e.target.checked) selected.set(item.assetid, "");
              else selected.delete(item.assetid);
              renderInventory();
            },
          },
        });
        const price = isSelected
          ? el("input", {
              type: "text",
              inputMode: "decimal",
              class: "price-input",
              value: selected.get(item.assetid),
              placeholder: "买家价",
              attrs: { "aria-label": `${itemLabel(item)} 的买家价` },
              on: { input: (e) => selected.set(item.assetid, e.target.value) },
            })
          : null;
        const undercut = isSelected ? undercutText(quote) : null;
        const fill = undercut
          ? button(
              "最低价减 1",
              () => {
                selected.set(item.assetid, undercut);
                renderInventory();
              },
              { kind: "ghost", title: `填入 ${undercut}` },
            )
          : null;
        list.append(
          el(
            "li",
            { data: { selected: isSelected ? "true" : null } },
            el("label", { class: "steam-item" }, check, el("span", { text: itemLabel(item) })),
            el("span", { class: "muted small", text: item.marketable ? (quote ? quoteText(quote) : "") : "不可在市场出售" }),
            el("span", { class: "steam-price" }, price, fill),
          ),
        );
      }
      replace(listHost, items.length ? list : el("p", { class: "muted", text: "没有符合条件的物品。" }));
    };
    const search = el("input", {
      type: "search",
      value: query,
      placeholder: "按名称或 assetid 筛选",
      on: {
        input: (e) => {
          query = e.target.value;
          renderList();
        },
      },
    });
    const onlyMarketable = el("input", {
      type: "checkbox",
      checked: marketableOnly,
      on: {
        change: (e) => {
          marketableOnly = e.target.checked;
          renderList();
        },
      },
    });
    renderList();
    replace(
      inventoryCard,
      ...header,
      el(
        "p",
        { class: "muted small" },
        `读取于 ${formatTime(inventory.fetched_at)}${inventory.cached ? "（缓存）" : ""}，共 ${inventory.items.length} 件`,
        inventory.truncated ? "；库存过大，只读取了前 10 页" : "",
      ),
      focus
        ? el(
            "p",
            { class: "banner small" },
            el("span", { text: `只显示与背包中“${focus.label}”对应的物品。` }),
            button("显示全部", () => {
              store.steamFocus = null;
              renderInventory();
            }, { kind: "ghost" }),
          )
        : null,
      el("div", { class: "toolbar" }, search, el("label", { class: "check" }, onlyMarketable, el("span", { text: "只看可出售" }))),
      listHost,
      el(
        "div",
        { class: "button-row" },
        button(`查询行情（${selected.size}）`, (e) => fetchQuotes(e.currentTarget), { disabled: !selected.size || !actions.canFetch }),
        button(`预览出售（${selected.size}）`, (e) => sell(e.currentTarget), { kind: "primary", disabled: !selected.size || !actions.canFetch }),
      ),
      el("p", { class: "muted small", text: "买家价是买家支付的金额；预览会按市场设置中的费率算出你的实得金额，确认时以实得金额提交。" }),
    );
  }

  function renderListings() {
    const actions = steamActions(state());
    const rows = listings?.listings ?? [];
    const list = el("ul", { class: "steam-items" });
    for (const listing of rows) {
      const check = el("input", {
        type: "checkbox",
        checked: cancelSelected.has(listing.listing_id),
        attrs: { "aria-label": `选择挂单 ${listing.listing_id}` },
        on: {
          change: (e) => {
            if (e.target.checked) cancelSelected.add(listing.listing_id);
            else cancelSelected.delete(listing.listing_id);
            renderListings();
          },
        },
      });
      list.append(el("li", {}, el("label", { class: "steam-item" }, check, el("span", { text: listingText(listing) }))));
    }
    const selectedOne =
      cancelSelected.size === 1
        ? rows.find((l) => cancelSelected.has(l.listing_id)) ?? null
        : null;
    const relistInput = el("input", {
      type: "text",
      placeholder: "新买家价，如 1.15",
      value: relistPriceText,
    });
    relistInput.addEventListener("input", () => {
      relistPriceText = relistInput.value;
    });
    const autoCb = el("input", { type: "checkbox", checked: autoRefreshListings });
    autoCb.addEventListener("change", () => {
      autoRefreshListings = autoCb.checked;
      if (autoRefreshTimer) {
        clearInterval(autoRefreshTimer);
        autoRefreshTimer = null;
      }
      if (autoRefreshListings) {
        autoRefreshTimer = setInterval(() => {
          if (!root.hidden && steamActions(state()).canFetch && !relisting) {
            fetchListings(null);
          }
        }, 5000);
      }
      renderListings();
    });
    replace(
      listingsCard,
      el("h2", { text: "我的挂单" }),
      el(
        "div",
        { class: "button-row" },
        button("读取挂单", (e) => fetchListings(e.currentTarget), { iconName: "refresh", disabled: !actions.canFetch }),
        button(`撤销所选（${cancelSelected.size}）`, (e) => cancel(e.currentTarget), {
          kind: "danger-ghost",
          disabled: !cancelSelected.size || !actions.canFetch,
        }),
      ),
      el(
        "div",
        { class: "form-row" },
        el("label", { class: "check" }, autoCb, el("span", { text: "自动刷新挂单（每 5 秒，仅在当前页可见时）" })),
      ),
      el("p", {
        class: "muted small",
        text: "追踪节奏参考：挂单约 5 秒、成交/确认约 15 秒、Steam 库存约 30 秒、底价约 1 分钟；成功价缓存 10 分钟（/market/quotes 命中缓存时 cached=true）。",
      }),
      selectedOne && selectedOne.assetid
        ? el(
            "div",
            { class: "form-row" },
            relistInput,
            button("改价重挂所选", (e) => relist(e.currentTarget, selectedOne), {
              kind: "primary",
              disabled: !actions.canFetch || relisting,
            }),
            el("span", { class: "muted small", text: "先撤单，待物品回到 Steam 库存后再按新价重新上架" }),
          )
        : el("p", { class: "muted small", text: "勾选 1 个挂单后可填写新买家价并“改价重挂”。" }),
      listings === null
        ? el("p", { class: "muted", text: "尚未读取挂单。" })
        : rows.length
          ? list
          : el("p", { class: "muted", text: "本游戏没有挂单。" }),
      listings ? el("p", { class: "muted small", text: `读取于 ${formatTime(listings.fetched_at)}` }) : null,
    );
  }

  function renderSettings() {
    if (!market) {
      replace(settingsCard, el("h2", { text: "市场设置" }), el("p", { class: "muted", text: "正在读取……" }));
      return;
    }
    const currency = el("input", { type: "number", min: 1, max: 255, step: 1, value: market.currency });
    const steamFee = el("input", { type: "number", min: 0, max: 50, step: 0.01, value: percentText(market.steam_fee) });
    const publisherFee = el("input", { type: "number", min: 0, max: 50, step: 0.01, value: percentText(market.publisher_fee) });
    const errors = el("div", { attrs: { "aria-live": "polite" } });
    const form = el(
      "form",
      {
        on: {
          submit: async (e) => {
            e.preventDefault();
            const result = marketSettingsFromInputs({
              currency: currency.value,
              steamFee: steamFee.value,
              publisherFee: publisherFee.value,
            });
            replace(errors, ...result.errors.map((text) => el("p", { class: "banner banner-warn small", text })));
            if (!result.body) return;
            const saved = await ctx.run(e.submitter, () => api.post("/market/settings", result.body));
            if (saved) {
              market = saved;
              quotes = new Map();
              toast("市场设置已保存。", "ok");
              renderSettings();
            }
          },
        },
      },
      field("货币代码", currency, "Steam 的货币代码，例如 1 为美元、23 为人民币"),
      field("Steam 手续费（%）", steamFee),
      field("游戏手续费（%）", publisherFee),
      errors,
      el("button", { type: "submit", class: "btn btn-primary", text: "保存" }),
    );
    replace(settingsCard, el("h2", { text: "市场设置" }), form);
  }

  function render() {
    renderStatus();
    renderInventory();
    renderListings();
    renderSettings();
  }

  ctx.onChange((change) => {
    if (change === "steam") {
      if (!store.steam?.logged_in) {
        inventory = null;
        listings = null;
        selected.clear();
        cancelSelected.clear();
      }
      if (!root.hidden) render();
    } else if (change === "steam-focus" && inventory && !root.hidden) {
      renderInventory();
    } else if (change === "operation" && !root.hidden) {
      const op = store.operation;
      if (op?.kind?.startsWith("steam_") && op.status !== "running") {
        inventory = null;
        fetchListings(null);
        renderInventory();
      }
    }
  });
  render();
  return {
    show() {
      loadState();
      loadMarket();
      if (store.steamFocus && !inventory && steamActions(store.steam).canFetch) {
        fetchInventory(null, false);
      }
    },
  };
}
