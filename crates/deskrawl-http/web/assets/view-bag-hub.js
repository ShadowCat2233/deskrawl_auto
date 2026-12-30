// 背包与仓库一体化工作台：
// 顶部 4 指标卡 + 可折叠「角色穿戴与战力」+ 可折叠「自动整理与仓库分区」+ 统一批量操作条 + 左表右详情。

import { download, fetchIconDataUrl } from "./api.js";
import { enableOnlineWrites, ensureDragReady, ensureQuickConsent } from "./consent.js";
import { button, el, field, icon, replace, select, toast } from "./dom.js";
import {
  ITEM_CATEGORIES,
  SORT_OPTIONS,
  STORAGE_ZONE_CATEGORIES,
  actionText,
  buildRarityThemeCss,
  filterSlots,
  formatValue,
  iconFallbackText,
  isValidIconAsset,
  lockPlan,
  namedText,
  outcomeText,
  rarityTiers,
  slotLocked,
  slotName,
  slotRarity,
  sortSlots,
  transferPlanSummary,
  verdictText,
  writeItem,
  zoneSelectOptions,
} from "./logic.js";
import { steamFocusFor } from "./steam.js";
import { previewThenApply } from "./writes.js";
import { createCharacter } from "./view-character.js";
import { createM14 } from "./view-m14.js";

const CONTAINER_TEXT = { inventory: "背包", storage: "仓库" };

export function createBagHub(ctx, root) {
  const { store, api } = ctx;
  let visible = false;
  let themeSheet = null;
  let scope = "all";
  let selectedSlotKey = null; // "inventory:3"
  const checkedBag = new Set();
  const checkedStorage = new Set();
  const filter = {
    outcome: "all",
    rarity: "",
    category: "",
    text: "",
    locked: "all",
    minLevel: "",
    maxLevel: "",
    minUpgrade: "",
  };
  let sortKey = "";
  let draftZones = null;
  let zonesDirty = false;

  const kpiHost = el("div", { class: "kpi-grid" });
  const blockerHost = el("div", { attrs: { "aria-live": "polite" } });
  const charFold = el("details", { class: "advanced-fold" });
  const characterHost = el("div", { class: "stack" });
  const characterView = createCharacter(ctx, characterHost);
  const orgFold = el("details", { class: "advanced-fold" });
  const tradeFold = el("details", { class: "advanced-fold" });
  const pendingFold = el("details", { class: "advanced-fold" });
  const m14 = createM14(ctx);
  const actionCard = el("section", { class: "card stack" });
  const tableCard = el("section", { class: "card" });
  const detailCard = el("aside", { class: "card bag-detail", attrs: { "aria-live": "polite" } });
  let pendingStatus = null;
  let pendingError = null;

  replace(
    root,
    kpiHost,
    blockerHost,
    charFold,
    orgFold,
    tradeFold,
    pendingFold,
    actionCard,
    el("div", { class: "bag-split" }, tableCard, detailCard),
  );

  function applyRarityTheme() {
    if (typeof CSSStyleSheet !== "function" || !("adoptedStyleSheets" in document)) return;
    const css = buildRarityThemeCss(store.catalog);
    try {
      if (!css) {
        if (themeSheet) {
          document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== themeSheet);
          themeSheet = null;
        }
        return;
      }
      if (!themeSheet) {
        themeSheet = new CSSStyleSheet();
        document.adoptedStyleSheets = [...document.adoptedStyleSheets, themeSheet];
      }
      themeSheet.replaceSync(css);
    } catch {
      // 回退到内置暗底配色。
    }
  }

  function makeIcon(slot, large = false) {
    const box = el(
      "span",
      { class: large ? "item-icon-box is-lg" : "item-icon-box", attrs: { "aria-hidden": "true" } },
      el("span", { class: "item-icon-fallback", text: iconFallbackText(slot) }),
    );
    if (isValidIconAsset(slot?.asset)) {
      fetchIconDataUrl(slot.asset).then((url) => {
        if (!url || !box.isConnected) return;
        replace(box, el("img", { class: "item-icon", attrs: { src: url, alt: "" } }));
      });
    }
    return box;
  }

  function allPreviewSlots() {
    return store.snapshot?.preview?.slots ?? [];
  }

  function renderKpis() {
    const slots = allPreviewSlots();
    const invCount = slots.filter((s) => s.container === "inventory").length;
    const stCount = slots.filter((s) => s.container === "storage").length;
    const lockedCount = slots.filter((s) => slotLocked(s)).length;
    const toLockCount = lockPlan(slots).length;
    const dash = !ctx.connected() ? "—" : null;

    const kpi = (label, val, extra = "") =>
      el("div", { class: "card kpi-card" }, el("span", { class: "kpi-label", text: label }), el("span", { class: `kpi-value ${extra}`, text: dash ?? String(val) }));

    replace(
      kpiHost,
      kpi("背包物品", invCount),
      kpi("仓库物品", stCount),
      kpi("已锁定保护", lockedCount, "is-ok"),
      kpi("符合规则 · 待锁定", toLockCount, toLockCount > 0 ? "is-accent" : ""),
    );
  }

  function renderBlockers() {
    const list = store.state?.write_blockers ?? [];
    if (!ctx.connected() || list.length === 0) {
      replace(blockerHost);
      return;
    }
    const onlineReadOnly = store.state?.writes?.online === true && store.state?.write_allowed !== true;
    replace(
      blockerHost,
      el(
        "div",
        { class: "banner banner-warn" },
        icon("warn"),
        el("span", { text: onlineReadOnly ? "当前为在线角色（默认只读），开启权限后可锁定与搬运物品。" : list.join("；") }),
        onlineReadOnly
          ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
          : null,
      ),
    );
  }

  // ---- 折叠条 1：角色属性、已穿戴详情与候选换装对比 ----
  function renderCharFold() {
    const ch = store.character;
    const hero = ch?.hero;
    const slots = ch?.slots ?? [];
    const worn = slots.filter((s) => s.asset);
    const summaryText = hero
      ? `角色属性与已穿戴装备 · ${hero.class?.label || hero.class?.name || "角色"} Lv ${hero.level ?? "?"} · 已穿戴 ${worn.length} 件`
      : "角色属性与已穿戴装备（连接游戏后查看）";
    replace(charFold, el("summary", { text: summaryText }), characterHost);
    characterView.show();
  }

  async function refreshPendingTrades() {
    pendingError = null;
    try {
      pendingStatus = await api.get("/m14/auction/status");
    } catch (err) {
      pendingStatus = null;
      pendingError = err?.info?.message || err?.message || "读取待交易状态失败";
    }
    renderPendingFold();
  }

  function renderTradeFold() {
    replace(
      tradeFold,
      el("summary", { text: "上架交易所" }),
      el("div", { class: "stack" }, m14.cards.manualAuctionCard),
    );
  }

  function renderPendingFold() {
    const st = pendingStatus || {};
    const counts = st.open_counts || {};
    const candidates = Array.isArray(st.candidates) ? st.candidates.filter((c) => c && !c.error) : [];
    const summary = pendingStatus
      ? `待交易物品 · 处理中 ${counts.upload_pending ?? 0} · 待挂 Steam ${counts.awaiting_steam_intents ?? 0} · 活跃卖单 ${counts.active_steam_orders ?? 0}`
      : "待交易物品";
    const body = pendingError
      ? el("p", { class: "banner banner-warn small", text: pendingError })
      : el(
          "div",
          { class: "stack" },
          el("p", {
            class: "muted small",
            text: `当前可上架候选 ${candidates.length} 件。完整成交核验与改价将在后续批次补齐。`,
          }),
          candidates.length
            ? el(
                "ul",
                { class: "flow-list" },
                ...candidates.slice(0, 20).map((c) =>
                  el("li", { class: "flow-item" }, el("span", { text: `格${(c.slot_index ?? 0) + 1} · ${c.base_item_key || c.uid || "物品"}` })),
                ),
              )
            : el("p", { class: "muted small", text: ctx.connected() ? "当前没有待交易候选。" : "连接游戏后显示待交易物品。" }),
          button("刷新待交易", (e) => ctx.run(e.currentTarget, refreshPendingTrades), { iconName: "refresh" }),
        );
    replace(pendingFold, el("summary", { text: summary }), body);
  }

  // ---- 折叠条 2：仓库页与自动整理分区 ----
  function renderOrgFold() {
    const data = store.storage;
    const pages = data?.layout?.pages ?? [];
    const st = store.settings?.settings?.storage ?? {};
    const freeTotal = pages.filter((p) => p.unlocked).reduce((s, p) => s + (p.free ?? 0), 0);
    const autoOn = st.auto_organize === true;
    const summaryText = `自动整理与仓库分区 · ${autoOn ? "后台自动整理已开启" : "后台自动整理未开启"}${
      pages.length ? ` · 已解锁仓库空余 ${freeTotal} 格` : ""
    }`;

    if (!data || !pages.length) {
      replace(orgFold, el("summary", { text: summaryText }), el("p", { class: "muted small", text: "连接游戏后显示仓库页容量与分类目标页设置。" }));
      return;
    }
    if (!draftZones || !zonesDirty) draftZones = { ...(data.zones ?? {}) };

    const autoCb = el("input", {
      type: "checkbox",
      checked: autoOn,
      on: {
        change: async (e) => {
          const checked = e.currentTarget.checked;
          if (checked) {
            const ok = await ensureQuickConsent({ actionName: "开启后台自动整理仓库" });
            if (!ok) { e.currentTarget.checked = false; return; }
            await ensureDragReady(api);
          }
          await ctx.run(e.currentTarget, async () => {
            const doc = store.settings ?? (await api.get("/settings"));
            await api.post("/settings", {
              settings: { ...doc.settings, storage: { ...doc.settings.storage, auto_organize: checked } },
              expected_revision: doc.revision,
            });
            await ctx.loadSettings();
            toast(checked ? "已开启后台自动整理。" : "已关闭后台自动整理。", "ok");
          });
        },
      },
    });

    const pageCards = pages.map((p) =>
      el(
        "div",
        { class: ["storage-page-card", !p.unlocked && "is-locked"] },
        el("div", { class: "storage-page-head" }, el("strong", { text: `第 ${p.index + 1} 页` }), el("span", { class: "badge", text: p.unlocked ? `空 ${p.free}` : "未解锁" })),
        el("span", { class: "muted small", text: `已用 ${p.used} 格` }),
      ),
    );

    const options = zoneSelectOptions(pages);
    const zoneFields = STORAGE_ZONE_CATEGORIES.map((cat) => {
      const sel = el(
        "select",
        {
          on: {
            change: (e) => {
              draftZones = { ...(draftZones ?? data.zones ?? {}), [cat.key]: Number(e.target.value) };
              zonesDirty = true;
            },
          },
        },
        ...options.map((o) => el("option", { value: o.value, text: o.label, disabled: o.disabled })),
      );
      sel.value = String(draftZones[cat.key] ?? 0);
      return field(cat.label, sel);
    });

    replace(
      orgFold,
      el("summary", { text: summaryText }),
      el(
        "div",
        { class: "stack" },
        el(
          "div",
          { class: "button-row" },
          el("label", { class: "check" }, autoCb, el("span", { text: "开启后台自动整理（定时存入宝石/符文及富余装备）" })),
          button("一键智能分区并保存", (e) =>
            ctx.run(e.currentTarget, async () => {
              const unlocked = pages.filter((p) => p.unlocked).map((p) => p.index).sort((a, b) => a - b);
              if (!unlocked.length) return;
              const pick = (i) => unlocked[Math.min(i, unlocked.length - 1)];
              const next = { material: pick(0), consumable: pick(0), equipment: pick(0), rune: pick(3), gem: pick(4), commodity: pick(4) };
              await api.put("/storage/zones", { zones: next, expected_revision: store.storage.revision });
              zonesDirty = false;
              toast("已按物品分类自动分配仓库页并保存！", "ok");
              await ctx.loadStorage();
            }),
          ),
          button(
            "保存分区设置",
            (e) =>
              ctx.run(e.currentTarget, async () => {
                await api.put("/storage/zones", { zones: draftZones, expected_revision: store.storage.revision });
                zonesDirty = false;
                toast("仓库分区已保存。", "ok");
                await ctx.loadStorage();
              }),
            { kind: "primary" },
          ),
        ),
        el("div", { class: "storage-pages" }, ...pageCards),
        el("div", { class: "dash-inline-fields" }, ...zoneFields),
      ),
    );
  }

  async function lockChecked(btnNode) {
    const items = [];
    for (const index of checkedBag) {
      const target = writeItem(store.snapshot?.snapshot, "inventory", index);
      if (target) items.push(target);
    }
    for (const index of checkedStorage) {
      const target = writeItem(store.snapshot?.snapshot, "storage", index);
      if (target) items.push(target);
    }
    if (!items.length) {
      toast("请先勾选要锁定的物品。", "info");
      return;
    }
    await ctx.run(btnNode, () =>
      previewThenApply(ctx, {
        path: "/inventory/lock",
        body: { items },
        title: `锁定所选（${items.length}）`,
      }),
    );
  }

  async function moveChecked(btnNode, direction) {
    const indices = direction === "deposit" ? [...checkedBag] : [...checkedStorage];
    if (!indices.length) {
      toast(direction === "deposit" ? "请先在下方列表勾选要存入的背包物品。" : "请先在下方列表勾选要取出的仓库物品。", "info");
      return;
    }
    const ok = await ensureQuickConsent({
      actionName: `${direction === "deposit" ? "移入仓库" : "取回背包"}（已选 ${indices.length} 格）`,
    });
    if (!ok) return;
    await ctx.run(btnNode, async () => {
      await ensureDragReady(api);
      const preview = await api.post("/storage/transfer/preview", { direction, indices, include_locked: true });
      const summary = transferPlanSummary(preview?.plan ?? {});
      if (summary.steps === 0) {
        toast("目标空间不足或无需搬运。", "info");
        return;
      }
      const receipt = await api.post("/storage/transfer/execute", {
        direction,
        indices,
        include_locked: true,
        confirm: true,
        plan_hash: preview.plan_hash,
      });
      checkedBag.clear();
      checkedStorage.clear();
      toast(receipt.outcome === "ok" ? `已搬运 ${receipt.moved_count ?? summary.movedCount} 件物品！` : "搬运已部分完成，请在记录中查看明细。", "ok");
      await Promise.all([ctx.loadSnapshot(), ctx.loadStorage()]);
    });
  }

  // ---- 操作栏与筛选栏 ----
  function renderActionCard() {
    const allowed = store.state?.write_allowed === true;
    const busy = store.state?.operation?.status === "running";
    const planCount = lockPlan(allPreviewSlots()).length;
    const mon = store.state?.monitor || {};

    const scopeSel = select(
      [
        { value: "all", label: "背包 + 仓库" },
        { value: "inventory", label: "仅背包" },
        { value: "storage", label: "仅仓库" },
      ],
      scope,
      (v) => {
        scope = v;
        renderTable();
      },
    );

    const autoRefreshCb = el("input", {
      type: "checkbox",
      checked: Boolean(mon.enabled),
      on: {
        change: (e) =>
          ctx.run(e.target, () =>
            api.post("/monitor", { enabled: e.target.checked, interval_secs: mon.interval_secs ?? 5, auto_lock_new: Boolean(mon.auto_lock_new) }),
          ),
      },
    });
    const autoLockCb = el("input", {
      type: "checkbox",
      checked: Boolean(mon.auto_lock_new),
      on: {
        change: (e) =>
          ctx.run(e.target, () =>
            api.post("/monitor", { enabled: true, interval_secs: mon.interval_secs ?? 5, auto_lock_new: e.target.checked }),
          ),
      },
    });

    const catOptions = [{ value: "", label: "全部品类" }, ...(store.catalog?.categories?.length ? store.catalog.categories : ITEM_CATEGORIES).map((c) => ({ value: c.name, label: c.label || c.name }))];
    const rarOptions = [{ value: "", label: "全部品质" }, ...(store.catalog?.enums?.rarity ?? []).map((r) => ({ value: r.name, label: r.label || r.name }))];

    const searchInput = el("input", {
      type: "search",
      value: filter.text,
      placeholder: "搜索物品名称…",
      on: { input: (e) => { filter.text = e.target.value; renderTable(); } },
    });

    replace(
      actionCard,
      el(
        "div",
        { class: "dash-card-head" },
        el(
          "div",
          { class: "button-row" },
          scopeSel,
          button(
            planCount ? `一键按规则锁定（${planCount}）` : "一键按规则锁定",
            (e) =>
              ctx.run(e.currentTarget, () =>
                previewThenApply(ctx, {
                  path: "/rules/apply",
                  body: { expected_snapshot: store.snapshot?.snapshot?.captured_at },
                  title: "按规则批量锁定",
                }),
              ),
            { iconName: "lock", kind: "primary", disabled: !allowed || busy || planCount === 0 },
          ),
          button(
            "一键全部解锁",
            (e) =>
              ctx.run(e.currentTarget, () =>
                previewThenApply(ctx, {
                  path: "/inventory/unlock-all",
                  body: { expected_snapshot: store.snapshot?.snapshot?.captured_at, scope },
                  title: "一键全部解锁",
                  forceConfirm: true,
                }),
              ),
            { kind: "danger-ghost", disabled: !allowed || busy },
          ),
          button(
            `锁定所选 (${checkedBag.size + checkedStorage.size})`,
            (e) => lockChecked(e.currentTarget),
            { iconName: "lock", disabled: !allowed || busy || checkedBag.size + checkedStorage.size === 0 },
          ),
          button(`移入仓库 (${checkedBag.size})`, (e) => moveChecked(e.currentTarget, "deposit"), { disabled: !allowed || busy || checkedBag.size === 0 }),
          button(`取回背包 (${checkedStorage.size})`, (e) => moveChecked(e.currentTarget, "withdraw"), { disabled: !allowed || busy || checkedStorage.size === 0 }),
          button("导出 CSV", (e) =>
            ctx.run(e.currentTarget, async () => {
              const blob = await download(`/inventory/export?scope=${encodeURIComponent(scope)}&format=csv`);
              const url = URL.createObjectURL(blob);
              const link = el("a", { href: url, download: "items.csv" });
              document.body.append(link);
              link.click();
              link.remove();
              setTimeout(() => URL.revokeObjectURL(url), 10000);
              toast("已导出 items.csv。", "ok");
            }),
            { kind: "ghost", disabled: !ctx.connected() },
          ),
        ),
        el(
          "div",
          { class: "button-row" },
          el("label", { class: "check small" }, autoLockCb, el("span", { text: "持续监控：新装备命中规则自动锁定" })),
          el("label", { class: "check small" }, autoRefreshCb, el("span", { text: "自动刷新" })),
        ),
      ),
      el(
        "div",
        { class: "dash-inline-fields" },
        searchInput,
        select(catOptions, filter.category, (v) => { filter.category = v; renderTable(); }),
        select(rarOptions, filter.rarity, (v) => { filter.rarity = v; renderTable(); }),
        select(
          [
            { value: "all", label: "全部锁状态" },
            { value: "locked", label: "已锁定" },
            { value: "unlocked", label: "未锁定" },
          ],
          filter.locked,
          (v) => { filter.locked = v; renderTable(); },
        ),
        select(
          [
            { value: "all", label: "全部规则状态" },
            { value: "match", label: "仅命中规则" },
            { value: "unknown", label: "仅待确认" },
          ],
          filter.outcome,
          (v) => { filter.outcome = v; renderTable(); },
        ),
        select(SORT_OPTIONS, sortKey, (v) => { sortKey = v; renderTable(); }),
      ),
    );
  }

  // ---- 左表：统一物品表格 ----
  function renderTable() {
    if (!ctx.connected()) {
      replace(tableCard, el("p", { class: "muted", text: "连接游戏后自动展示背包与仓库中的全部物品。" }));
      return;
    }
    const tiers = rarityTiers(store.catalog?.enums?.rarity ?? []);
    const base = allPreviewSlots().filter((s) => scope === "all" || s.container === scope);
    const filtered = sortSlots(filterSlots(base, filter), sortKey);
    const allowed = store.state?.write_allowed === true;

    if (filtered.length === 0) {
      replace(tableCard, el("p", { class: "muted", text: base.length ? "当前筛选条件下没有匹配的物品。" : "背包与仓库为空或正在读取中…" }));
      return;
    }

    const rows = filtered.map((slot) => {
      const key = `${slot.container}:${slot.index}`;
      const rarity = slotRarity(slot);
      const tier = rarity?.name !== undefined && tiers.has(rarity.name) ? tiers.get(rarity.name) : "x";
      const locked = slotLocked(slot);
      const checked = slot.container === "inventory" ? checkedBag.has(slot.index) : checkedStorage.has(slot.index);
      const level = slot.item?.instance?.item_level;
      const count = slot.item?.count ?? 1;

      const cb = el("input", {
        type: "checkbox",
        checked,
        on: {
          click: (e) => e.stopPropagation(),
          change: (e) => {
            const set = slot.container === "inventory" ? checkedBag : checkedStorage;
            if (e.target.checked) set.add(slot.index);
            else set.delete(slot.index);
            renderActionCard();
          },
        },
      });

      const lockBtn = button(
        locked ? "已锁" : "未锁",
        (e) => {
          e.stopPropagation();
          const target = writeItem(store.snapshot?.snapshot, slot.container, slot.index);
          if (!target) return;
          ctx.run(e.currentTarget, () =>
            previewThenApply(ctx, {
              path: locked ? "/inventory/unlock" : "/inventory/lock",
              body: { items: [target] },
              title: `${locked ? "解锁" : "锁定"} ${slotName(slot)}`,
            }),
          );
        },
        { iconName: locked ? "lock" : "unlock", kind: locked ? "primary" : "ghost", disabled: !allowed },
      );

      const outcomeBadge =
        slot.outcome === "match"
          ? el("span", { class: "badge-pill badge-pill-ok", text: `命中 · ${actionText(slot.action)}` })
          : slot.outcome === "unknown"
            ? el("span", { class: "badge-pill badge-pill-warn", text: "待确认" })
            : el("span", { class: "muted small", text: "—" });

      return el(
        "tr",
        {
          class: selectedSlotKey === key ? "is-selected" : "",
          on: {
            click: () => {
              selectedSlotKey = key;
              renderTable();
              renderDetail();
            },
          },
        },
        el("td", {}, cb),
        el(
          "td",
          {},
          el(
            "div",
            { class: "item-cell-flex", data: { tier } },
            makeIcon(slot),
            el(
              "div",
              {},
              el("div", { class: "rarity-text", text: slotName(slot) }),
              el("div", { class: "muted", attrs: { style: "font-size:0.74rem" }, text: namedText(rarity) }),
            ),
          ),
        ),
        el("td", { text: `${CONTAINER_TEXT[slot.container] || slot.container} #${slot.index + 1}` }),
        el("td", { text: level != null ? `Lv ${level}` : `×${count}` }),
        el("td", {}, lockBtn),
        el("td", {}, outcomeBadge),
      );
    });

    replace(
      tableCard,
      el(
        "div",
        { class: "table-wrap" },
        el(
          "table",
          { class: "table" },
          el(
            "thead",
            {},
            el("tr", {}, el("th", { text: "选" }), el("th", { text: "物品" }), el("th", { text: "位置" }), el("th", { text: "等级/数量" }), el("th", { text: "锁状态" }), el("th", { text: "规则结果" })),
          ),
          el("tbody", {}, ...rows),
        ),
      ),
    );
  }

  // ---- 右侧详情抽屉 ----
  function renderDetail() {
    const slot = allPreviewSlots().find((s) => `${s.container}:${s.index}` === selectedSlotKey) || null;
    if (!slot) {
      replace(detailCard, el("h2", { text: "物品详情" }), el("p", { class: "muted small", text: "点击左侧任意一件物品查看详细词条、规则命中解释，并一键锁定或查价。" }));
      return;
    }
    const rarity = slotRarity(slot);
    const locked = slotLocked(slot);
    const allowed = store.state?.write_allowed === true;
    const affixes = slot.item?.instance?.affixes ?? [];
    const explanations = slot.explanations ?? [];
    const steamFocus = steamFocusFor(slot, store.catalog);

    replace(
      detailCard,
      el(
        "div",
        { class: "item-cell-flex" },
        makeIcon(slot, true),
        el(
          "div",
          {},
          el("h2", { text: slotName(slot) }),
          el("p", { class: "muted small", text: `${CONTAINER_TEXT[slot.container]} 第 ${slot.index + 1} 格 · ${namedText(rarity)} · ${outcomeText(slot.outcome)}` }),
        ),
      ),
      el(
        "div",
        { class: "button-row", attrs: { style: "margin:10px 0" } },
        button(
          locked ? "立即解锁" : "立即锁定",
          (e) => {
            const target = writeItem(store.snapshot?.snapshot, slot.container, slot.index);
            if (!target) return;
            ctx.run(e.currentTarget, () =>
              previewThenApply(ctx, {
                path: locked ? "/inventory/unlock" : "/inventory/lock",
                body: { items: [target] },
                title: `${locked ? "解锁" : "锁定"} ${slotName(slot)}`,
              }),
            );
          },
          { iconName: locked ? "unlock" : "lock", kind: "primary", disabled: !allowed },
        ),
        steamFocus
          ? button("查 Steam 行情", () => ctx.openSteam(steamFocus), { iconName: "store" })
          : null,
      ),
      el("h3", { text: `装备词条（${affixes.length}）` }),
      affixes.length
        ? el(
            "ul",
            { class: "flow-list" },
            ...affixes.map((a) =>
              el("li", { class: "flow-item" }, el("span", { text: namedText(a.stat) }), el("strong", { text: formatValue(a.value) })),
            ),
          )
        : el("p", { class: "muted small", text: "该物品没有词条。" }),
      explanations.length
        ? el(
            "div",
            {},
            el("h3", { text: "规则判定解释" }),
            el(
              "ul",
              { class: "flow-list" },
              ...explanations.map((ex) =>
                el("li", { class: "flow-item" }, el("span", { text: ex.rule_name || ex.rule_id }), el("span", { class: "muted", text: verdictText(ex.verdict) })),
              ),
            ),
          )
        : null,
    );
  }

  function renderAll() {
    applyRarityTheme();
    renderKpis();
    renderBlockers();
    renderCharFold();
    renderOrgFold();
    renderTradeFold();
    renderPendingFold();
    renderActionCard();
    renderTable();
    renderDetail();
  }

  ctx.onChange((change) => {
    if (!visible) return;
    if (["snapshot", "state", "catalog", "storage", "character", "settings", "rules"].includes(change)) {
      renderAll();
    }
  });

  renderAll();
  return {
    show() {
      visible = true;
      if (ctx.connected()) {
        ctx.loadStorage();
        ctx.loadCharacter();
        m14.refreshOverview().catch(() => {});
        refreshPendingTrades();
      }
      renderAll();
    },
    hide() {
      visible = false;
    },
  };
}
