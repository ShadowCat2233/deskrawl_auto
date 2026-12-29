// 装备筛选规则工作台（图鉴式选装备 + 标签式点选词条 + 通用保护模板）：
// 左栏：带真实图标的装备/部位图鉴网格（搜索、按部位筛选、仅看已配置）；
// 右栏：点击式主/副词条标签池 + 至少命中几类 + 人话总结 + 一键保存并锁定背包。

import { fetchIconDataUrl } from "./api.js";
import { enableOnlineWrites } from "./consent.js";
import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import { isValidIconAsset, lockPlan } from "./logic.js";
import { lockTargetsFromPreview } from "./combos-logic.js";
import { previewThenApply } from "./writes.js";
import { createRules } from "./view-rules.js";

function makeTileIcon(asset, name) {
  const box = el(
    "span",
    { class: "item-icon-box is-lg", attrs: { "aria-hidden": "true" } },
    el("span", { class: "item-icon-fallback", text: (name || "装").slice(0, 1) }),
  );
  if (isValidIconAsset(asset)) {
    fetchIconDataUrl(asset).then((url) => {
      if (!url || !box.isConnected) return;
      replace(box, el("img", { class: "item-icon", attrs: { src: url, alt: "" } }));
    });
  }
  return box;
}

export function createRulesStudio(ctx, root) {
  const { store, api } = ctx;
  let visible = false;
  let mode = "gallery"; // "gallery" | "general"
  let comboDoc = null;
  let searchQuery = "";
  let filterSlot = "";
  let onlyConfigured = false;
  let selectedTarget = null; // { equip_slot: string, asset: string|null, name: string }
  let selectedComboId = "";
  let draft = null;
  let mainSearch = "";
  let subSearch = "";
  let busy = false;

  const topBar = el("div", { class: "card dash-card-head" });
  const galleryHost = el("div", { class: "rules-studio" });
  const generalHost = el("div", { class: "stack", hidden: true });
  const generalView = createRules(ctx, generalHost);

  const leftCol = el("section", { class: "card gallery-card" });
  const rightCol = el("section", { class: "card stack" });
  replace(galleryHost, leftCol, rightCol);
  replace(root, topBar, galleryHost, generalHost);

  function slotEnums() {
    return store.catalog?.enums?.EquipSlot ?? store.catalog?.enums?.equip_slot ?? [];
  }

  function statEnums() {
    return store.catalog?.enums?.Stat ?? store.catalog?.enums?.stat ?? [];
  }

  function slotLabel(slotName) {
    const found = slotEnums().find((e) => e.name === slotName);
    return found?.label || slotName || "部位";
  }

  function statLabel(statName) {
    const found = statEnums().find((e) => e.name === statName);
    return found?.label || statName;
  }

  async function loadCombos() {
    try {
      comboDoc = await api.get("/affix-combos");
    } catch (err) {
      if (!(err?.info?.code === "not_connected")) {
        ctx.reportError(err, "读取词条组合失败：");
      }
    }
    ensureSelection();
    renderAll();
  }

  function groupsList() {
    return comboDoc?.document?.groups ?? [];
  }

  function findGroup(equipSlot, asset) {
    return groupsList().find((g) => g.equip_slot === equipSlot && (g.asset ?? null) === (asset ?? null)) || null;
  }

  // 构建图鉴条目：部位通用卡 + 目录装备 + 当前背包/仓库出现过的装备
  function buildCatalogEntries() {
    const entries = [];
    const seen = new Set();
    const slots = slotEnums();
    for (const s of slots) {
      const key = `${s.name}::`;
      seen.add(key);
      entries.push({
        equip_slot: s.name,
        asset: null,
        name: `${s.label || s.name}（部位通用）`,
        isGeneric: true,
      });
    }
    // 已有组合的分组（确保离线未连游戏时也能看到和编辑自己配过的装备！）
    for (const g of groupsList()) {
      const key = `${g.equip_slot}::${g.asset ?? ""}`;
      if (seen.has(key)) continue;
      seen.add(key);
      const itemMeta = (store.catalog?.items || []).find((i) => i.asset === g.asset);
      entries.push({
        equip_slot: g.equip_slot,
        asset: g.asset ?? null,
        name: itemMeta?.name || g.asset || `${slotLabel(g.equip_slot)}（通用）`,
        isGeneric: !g.asset,
      });
    }
    // 从快照提取带精确部位的装备
    const slotByVal = new Map(slots.map((e) => [Number(e.value), e.name]));
    for (const c of store.snapshot?.snapshot?.containers ?? []) {
      for (const s of c.slots ?? []) {
        const it = s?.item;
        if (!it?.asset) continue;
        const slotName = slotByVal.get(Number(it.equip_slot));
        if (!slotName) continue;
        const key = `${slotName}::${it.asset}`;
        if (seen.has(key)) continue;
        seen.add(key);
        const itemMeta = (store.catalog?.items || []).find((i) => i.asset === it.asset);
        entries.push({
          equip_slot: slotName,
          asset: it.asset,
          name: itemMeta?.name || it.asset,
          isGeneric: false,
        });
      }
    }
    // 物品目录里的全部装备（默认归入 Weapon 或第一个部位，用户可在右侧切换部位）
    const defaultSlot = slots[0]?.name || "Weapon";
    for (const it of store.catalog?.items || []) {
      if (it.category !== "equipment") continue;
      if (entries.some((e) => e.asset === it.asset)) continue;
      entries.push({
        equip_slot: defaultSlot,
        asset: it.asset,
        name: it.name || it.asset,
        isGeneric: false,
      });
    }
    return entries;
  }

  function comboToVisualDraft(combo) {
    if (!combo) {
      return {
        id: "",
        name: "默认保留组合",
        enabled: true,
        rarities: [],
        mainStats: [],
        mainMinHits: 1,
        subEnabled: false,
        subStats: [],
        subMinHits: 1,
      };
    }
    const mainList = [...(combo.main || []), ...(combo.sub || [])];
    const mainStats = [...new Set(mainList.map((c) => c.stat).filter(Boolean))];
    const mainMinHits =
      (combo.sub || []).length > 0
        ? Math.max(1, (combo.main || []).length + (Number.isInteger(combo.sub_min_hits) ? combo.sub_min_hits : combo.sub.length))
        : Math.max(1, mainStats.length || 1);
    const subStats = [...new Set((combo.pool || []).map((c) => c.stat).filter(Boolean))];
    const subMinHits = Math.max(1, Number.isInteger(combo.pool_min_hits) && combo.pool_min_hits > 0 ? combo.pool_min_hits : 1);
    return {
      id: combo.id || "",
      name: combo.name || "保留组合",
      enabled: combo.enabled !== false,
      rarities: Array.isArray(combo.rarities) ? [...combo.rarities] : [],
      mainStats,
      mainMinHits: Math.min(Math.max(1, mainMinHits), Math.max(1, mainStats.length)),
      subEnabled: subStats.length > 0 && (combo.pool_min_hits ?? 0) > 0,
      subStats,
      subMinHits: Math.min(Math.max(1, subMinHits), Math.max(1, subStats.length)),
    };
  }

  function visualDraftToPayload() {
    const mainConds = draft.mainStats.map((stat) => ({ stat, kind: null, op: "gte", value: 0 }));
    const subConds = draft.subEnabled ? draft.subStats.map((stat) => ({ stat, kind: null, op: "gte", value: 0 })) : [];
    const exactAllMain = mainConds.length > 0 && draft.mainMinHits >= mainConds.length;
    const combo = {
      name: draft.name.trim() || "保留组合",
      enabled: draft.enabled,
      action: "lock",
      rarities: draft.rarities,
      main: exactAllMain ? mainConds : [],
      sub: exactAllMain ? [] : mainConds,
      sub_min_hits: exactAllMain ? 0 : Math.min(draft.mainMinHits, mainConds.length),
      pool: subConds,
      pool_min_hits: draft.subEnabled && subConds.length > 0 ? Math.min(draft.subMinHits, subConds.length) : 0,
    };
    if (draft.id) combo.id = draft.id;
    return {
      group: { equip_slot: selectedTarget.equip_slot, asset: selectedTarget.asset || null },
      combo,
    };
  }

  function ensureSelection() {
    const entries = buildCatalogEntries();
    if (!selectedTarget && entries.length > 0) {
      // 优先选中一个已配置组合的装备，否则选第一个
      const configured = entries.find((e) => (findGroup(e.equip_slot, e.asset)?.combos?.length ?? 0) > 0);
      selectEntry(configured || entries[0]);
    } else if (selectedTarget) {
      const g = findGroup(selectedTarget.equip_slot, selectedTarget.asset);
      const cur = (g?.combos || []).find((c) => c.id === selectedComboId) || g?.combos?.[0] || null;
      selectedComboId = cur?.id || "";
      if (!draft) draft = comboToVisualDraft(cur);
    }
  }

  function selectEntry(entry) {
    selectedTarget = { ...entry };
    const g = findGroup(entry.equip_slot, entry.asset);
    const first = g?.combos?.[0] || null;
    selectedComboId = first?.id || "";
    draft = comboToVisualDraft(first);
    renderGallery();
    renderEditor();
  }

  async function saveCurrentCombo(btnNode) {
    if (!selectedTarget || !draft) return;
    if (draft.mainStats.length === 0 && (!draft.subEnabled || draft.subStats.length === 0)) {
      toast("请至少点选 1 个想保留的词条标签。", "warn");
      return;
    }
    const payload = visualDraftToPayload();
    await ctx.run(btnNode, async () => {
      const res = await api.post("/affix-combos/save", {
        ...payload,
        expected_revision: comboDoc?.revision ?? "",
      });
      if (res?.combo?.id) selectedComboId = res.combo.id;
      toast("词条组合已保存！", "ok");
      await loadCombos();
      if (ctx.connected()) await ctx.loadSnapshot();
    });
  }

  async function runComboLockAll(btnNode) {
    await ctx.run(btnNode, async () => {
      const res = await api.post("/affix-combos/preview", { all: true });
      const { items, totalFound } = lockTargetsFromPreview(res?.combos ?? []);
      if (items.length === 0) {
        toast("当前背包与仓库中没有新增命中词条组合的未锁定装备。", "info");
        return;
      }
      await previewThenApply(ctx, {
        path: "/inventory/lock",
        body: { items },
        title: `按词条组合锁定 ${totalFound} 件装备`,
      });
      await ctx.loadSnapshot();
    });
  }

  function renderTopBar() {
    const plan = lockPlan(store.snapshot?.preview?.slots ?? []);
    const onlineReadOnly = ctx.connected() && store.state?.write_allowed !== true && store.state?.writes?.online === true;
    replace(
      topBar,
      el(
        "div",
        {},
        el("h2", { text: "装备筛选规则" }),
        el("p", { class: "muted small", text: "选中装备直接点勾想保留的词条，或使用通用品质保护模板，命中自动锁定。" }),
      ),
      el(
        "div",
        { class: "button-row" },
        el(
          "div",
          { class: "subtabs" },
          el("button", {
            type: "button",
            class: "subtab",
            text: "按装备图鉴配词条",
            attrs: { "aria-selected": mode === "gallery" ? "true" : "false" },
            on: { click: () => { mode = "gallery"; syncMode(); } },
          }),
          el("button", {
            type: "button",
            class: "subtab",
            text: "通用保护规则与模板",
            attrs: { "aria-selected": mode === "general" ? "true" : "false" },
            on: { click: () => { mode = "general"; syncMode(); } },
          }),
        ),
        onlineReadOnly
          ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
          : null,
        button(
          "一键按词条组合锁定背包",
          (e) => runComboLockAll(e.currentTarget),
          { iconName: "lock", kind: "primary", disabled: !ctx.connected() || onlineReadOnly },
        ),
        plan.length > 0
          ? button(
              `按通用规则锁定（${plan.length}）`,
              (e) =>
                ctx.run(e.currentTarget, () =>
                  previewThenApply(ctx, {
                    path: "/rules/apply",
                    body: { expected_snapshot: store.snapshot?.snapshot?.captured_at },
                    title: "按通用规则批量锁定",
                  }),
                ),
              { disabled: !ctx.connected() || onlineReadOnly },
            )
          : null,
      ),
    );
  }

  function syncMode() {
    galleryHost.hidden = mode !== "gallery";
    generalHost.hidden = mode !== "general";
    renderTopBar();
  }

  function renderGallery() {
    const slots = slotEnums();
    const allEntries = buildCatalogEntries();
    const q = searchQuery.trim().toLowerCase();
    const filtered = allEntries.filter((e) => {
      if (filterSlot && e.equip_slot !== filterSlot) return false;
      const g = findGroup(e.equip_slot, e.asset);
      const count = (g?.combos || []).filter((c) => c.enabled !== false).length;
      if (onlyConfigured && count === 0) return false;
      if (q && !e.name.toLowerCase().includes(q) && !(e.asset || "").toLowerCase().includes(q)) return false;
      return true;
    });

    const searchInput = el("input", {
      type: "search",
      value: searchQuery,
      placeholder: "搜索装备名称…",
      on: {
        input: (e) => {
          searchQuery = e.target.value;
          renderGalleryGridOnly();
        },
      },
    });
    const slotSel = select(
      [{ value: "", label: "全部部位" }, ...slots.map((s) => ({ value: s.name, label: s.label || s.name }))],
      filterSlot,
      (v) => {
        filterSlot = v;
        renderGallery();
      },
    );
    const cfgCb = el("input", {
      type: "checkbox",
      checked: onlyConfigured,
      on: { change: (e) => { onlyConfigured = e.target.checked; renderGallery(); } },
    });

    const grid = el("div", { class: "equip-gallery-grid" });
    function fillGrid(list) {
      replace(
        grid,
        ...list.slice(0, 160).map((entry) => {
          const g = findGroup(entry.equip_slot, entry.asset);
          const total = g?.combos?.length ?? 0;
          const activeCount = (g?.combos || []).filter((c) => c.enabled !== false).length;
          const isSel =
            selectedTarget &&
            selectedTarget.equip_slot === entry.equip_slot &&
            (selectedTarget.asset ?? null) === (entry.asset ?? null);
          return el(
            "button",
            {
              type: "button",
              class: ["equip-tile", isSel && "is-selected"],
              on: { click: () => selectEntry(entry) },
            },
            activeCount > 0 ? el("span", { class: "equip-tile-dot", title: `已启用 ${activeCount} 个组合` }) : null,
            makeTileIcon(entry.asset, entry.name),
            el("span", { class: "equip-tile-name", text: entry.name }),
            el("span", {
              class: "equip-tile-sub",
              text: total > 0 ? `${activeCount}/${total} 个组合启用` : slotLabel(entry.equip_slot),
            }),
          );
        }),
      );
      if (list.length === 0) {
        replace(grid, el("p", { class: "muted small", text: ctx.connected() ? "没有找到匹配的装备。" : "连接游戏后自动加载全部装备图鉴；也可直接点击左侧部位通用规则或切到「通用保护规则与模板」。" }));
      }
    }
    fillGrid(filtered);

    function renderGalleryGridOnly() {
      const q2 = searchQuery.trim().toLowerCase();
      const next = allEntries.filter((e) => {
        if (filterSlot && e.equip_slot !== filterSlot) return false;
        const g = findGroup(e.equip_slot, e.asset);
        if (onlyConfigured && (g?.combos || []).filter((c) => c.enabled !== false).length === 0) return false;
        if (q2 && !e.name.toLowerCase().includes(q2) && !(e.asset || "").toLowerCase().includes(q2)) return false;
        return true;
      });
      fillGrid(next);
    }

    replace(
      leftCol,
      el("div", { class: "dash-inline-fields" }, searchInput, slotSel),
      el(
        "div",
        { class: "dash-card-head" },
        el("span", { class: "muted small", text: `共 ${filtered.length} 项` }),
        el("label", { class: "check small" }, cfgCb, el("span", { text: "仅看已配置" })),
      ),
      grid,
    );
  }

  function renderEditor() {
    if (!selectedTarget) {
      replace(rightCol, el("p", { class: "muted", text: "请在左侧选择一件装备或部位，开始配置要保留的词条。" }));
      return;
    }
    if (!draft) draft = comboToVisualDraft(null);
    const g = findGroup(selectedTarget.equip_slot, selectedTarget.asset);
    const combos = g?.combos || [];
    const stats = statEnums();
    const slots = slotEnums();

    const comboSel = select(
      combos.length
        ? combos.map((c, idx) => ({ value: c.id, label: `${idx + 1}. ${c.name} · ${c.enabled !== false ? "已启用" : "已停用"}` }))
        : [{ value: "", label: "（新建组合）" }],
      selectedComboId,
      (id) => {
        selectedComboId = id;
        const found = combos.find((c) => c.id === id) || null;
        draft = comboToVisualDraft(found);
        renderEditor();
      },
    );

    const nameInput = el("input", {
      type: "text",
      value: draft.name,
      placeholder: "例如：暴击攻速毕业套",
      on: { input: (e) => { draft.name = e.target.value; } },
    });
    const enabledCb = el("input", {
      type: "checkbox",
      checked: draft.enabled,
      on: { change: (e) => { draft.enabled = e.target.checked; } },
    });

    const slotSel = select(
      slots.length ? slots.map((s) => ({ value: s.name, label: s.label || s.name })) : [{ value: selectedTarget.equip_slot, label: selectedTarget.equip_slot }],
      selectedTarget.equip_slot,
      (v) => {
        selectedTarget.equip_slot = v;
        renderEditor();
      },
    );

    // 主词条点选池
    const mainHitsInput = el("input", {
      type: "number",
      min: 1,
      max: Math.max(1, draft.mainStats.length),
      class: "num-narrow",
      value: String(draft.mainMinHits),
      on: {
        input: (e) => {
          draft.mainMinHits = Math.max(1, Math.min(Math.max(1, draft.mainStats.length), Number.parseInt(e.target.value, 10) || 1));
          renderVerdictOnly();
        },
      },
    });
    const mainChipsHost = el("div", { class: "affix-chips" });
    const renderMainChips = () => {
      const q = mainSearch.trim().toLowerCase();
      const list = stats.filter((s) => !q || (s.label || "").toLowerCase().includes(q) || s.name.toLowerCase().includes(q));
      replace(
        mainChipsHost,
        ...(list.length
          ? list.map((s) => {
              const checked = draft.mainStats.includes(s.name);
              return el(
                "button",
                {
                  type: "button",
                  class: ["affix-chip", checked && "is-checked"],
                  on: {
                    click: () => {
                      if (checked) {
                        draft.mainStats = draft.mainStats.filter((x) => x !== s.name);
                      } else {
                        draft.mainStats = [...draft.mainStats, s.name];
                      }
                      if (draft.mainMinHits > draft.mainStats.length && draft.mainStats.length > 0) {
                        draft.mainMinHits = draft.mainStats.length;
                      }
                      renderEditor();
                    },
                  },
                },
                el("span", { text: checked ? "✓" : "+" }),
                el("span", { text: s.label || s.name }),
              );
            })
          : [el("span", { class: "muted small", text: ctx.connected() ? "未搜到该词条。" : "连接游戏后加载全部中文词条标签。" })]),
      );
    };
    renderMainChips();

    // 副词条点选池
    const subToggle = el("input", {
      type: "checkbox",
      checked: draft.subEnabled,
      on: { change: (e) => { draft.subEnabled = e.target.checked; renderEditor(); } },
    });
    const subHitsInput = el("input", {
      type: "number",
      min: 1,
      max: Math.max(1, draft.subStats.length),
      class: "num-narrow",
      value: String(draft.subMinHits),
      on: {
        input: (e) => {
          draft.subMinHits = Math.max(1, Math.min(Math.max(1, draft.subStats.length), Number.parseInt(e.target.value, 10) || 1));
          renderVerdictOnly();
        },
      },
    });
    const subChipsHost = el("div", { class: "affix-chips" });
    const renderSubChips = () => {
      if (!draft.subEnabled) {
        replace(subChipsHost);
        return;
      }
      const q = subSearch.trim().toLowerCase();
      const list = stats.filter((s) => !q || (s.label || "").toLowerCase().includes(q) || s.name.toLowerCase().includes(q));
      replace(
        subChipsHost,
        ...list.map((s) => {
          const checked = draft.subStats.includes(s.name);
          return el(
            "button",
            {
              type: "button",
              class: ["affix-chip", checked && "is-checked"],
              on: {
                click: () => {
                  if (checked) draft.subStats = draft.subStats.filter((x) => x !== s.name);
                  else draft.subStats = [...draft.subStats, s.name];
                  if (draft.subMinHits > draft.subStats.length && draft.subStats.length > 0) {
                    draft.subMinHits = draft.subStats.length;
                  }
                  renderEditor();
                },
              },
            },
            el("span", { text: checked ? "✓" : "+" }),
            el("span", { text: s.label || s.name }),
          );
        }),
      );
    };
    renderSubChips();

    const verdictEl = el("div", { class: "rule-verdict-banner" });
    function renderVerdictOnly() {
      const mTotal = draft.mainStats.length;
      const mNeed = Math.min(draft.mainMinHits, mTotal);
      const sTotal = draft.subStats.length;
      const sNeed = Math.min(draft.subMinHits, sTotal);
      if (mTotal === 0 && (!draft.subEnabled || sTotal === 0)) {
        verdictEl.textContent = "请在上方点选至少 1 个想保留的词条标签。";
        return;
      }
      const mainPart = mTotal > 0 ? `主词条至少命中 ${mNeed}/${mTotal} 类` : "不限主词条";
      const subPart = draft.subEnabled && sTotal > 0 ? `且副词条至少命中 ${sNeed}/${sTotal} 类` : "不检查副词条";
      verdictEl.textContent = `判定说明：${mainPart}，${subPart} → 自动锁定保护`;
    }
    renderVerdictOnly();

    replace(
      rightCol,
      el(
        "div",
        { class: "dash-card-head" },
        el(
          "div",
          { class: "item-cell-flex" },
          makeTileIcon(selectedTarget.asset, selectedTarget.name),
          el(
            "div",
            {},
            el("h2", { text: selectedTarget.name }),
            el("p", { class: "muted small", text: selectedTarget.asset ? `装备标识：${selectedTarget.asset}` : `适用于该部位的所有装备` }),
          ),
        ),
        !selectedTarget.isGeneric ? field("归属部位", slotSel) : null,
      ),
      el(
        "div",
        { class: "dash-inline-fields" },
        field("当前词条组合", comboSel),
        field("组合名称", nameInput),
      ),
      el(
        "div",
        { class: "button-row" },
        el("label", { class: "check" }, enabledCb, el("span", { text: "启用当前组合" })),
        button("新增组合", () => {
          selectedComboId = "";
          draft = comboToVisualDraft(null);
          draft.name = `保留组合 ${combos.length + 1}`;
          renderEditor();
        }),
        selectedComboId
          ? button(
              "删除组合",
              async (e) => {
                const ok = await confirmDialog({ title: `删除组合「${draft.name}」？`, confirmText: "删除", danger: true });
                if (!ok) return;
                await ctx.run(e.currentTarget, async () => {
                  await api.post("/affix-combos/delete", { ids: [selectedComboId], expected_revision: comboDoc?.revision ?? "" });
                  selectedComboId = "";
                  draft = null;
                  toast("已删除组合。", "ok");
                  await loadCombos();
                });
              },
              { kind: "danger-ghost" },
            )
          : null,
      ),
      el(
        "div",
        { class: "affix-pool-box" },
        el(
          "div",
          { class: "affix-pool-head" },
          el(
            "div",
            { class: "button-row" },
            el("strong", { text: "1. 主词条" }),
            el("span", { class: "muted small", text: "选中的词条至少命中" }),
            mainHitsInput,
            el("span", { class: "muted small", text: "类" }),
          ),
          el("span", { class: "badge", text: `已选 ${draft.mainStats.length} 类` }),
        ),
        el("input", {
          type: "search",
          value: mainSearch,
          placeholder: "搜索主词条（如 暴击、攻击速度、力量）…",
          on: { input: (e) => { mainSearch = e.target.value; renderMainChips(); } },
        }),
        mainChipsHost,
      ),
      el(
        "div",
        { class: "affix-pool-box" },
        el(
          "div",
          { class: "affix-pool-head" },
          el(
            "div",
            { class: "button-row" },
            el("label", { class: "check" }, subToggle, el("strong", { text: "2. 副词条（可选）" })),
            draft.subEnabled ? el("span", { class: "muted small", text: "至少命中" }) : null,
            draft.subEnabled ? subHitsInput : null,
            draft.subEnabled ? el("span", { class: "muted small", text: "类" }) : null,
          ),
          el("span", { class: "badge", text: draft.subEnabled ? `已选 ${draft.subStats.length} 类` : "未启用" }),
        ),
        draft.subEnabled
          ? el("input", {
              type: "search",
              value: subSearch,
              placeholder: "搜索副词条…",
              on: { input: (e) => { subSearch = e.target.value; renderSubChips(); } },
            })
          : null,
        subChipsHost,
      ),
      verdictEl,
      el(
        "div",
        { class: "button-row" },
        button("保存词条组合", (e) => saveCurrentCombo(e.currentTarget), { kind: "primary", disabled: busy }),
        button("保存并立即锁定背包命中装备", async (e) => {
          await saveCurrentCombo(e.currentTarget);
          if (ctx.connected()) await runComboLockAll(e.currentTarget);
        }, { disabled: busy || !ctx.connected() }),
      ),
    );
  }

  function renderAll() {
    renderTopBar();
    syncMode();
    if (mode === "gallery") {
      renderGallery();
      renderEditor();
    }
  }

  ctx.onChange((change) => {
    if (!visible) return;
    if (["catalog", "snapshot", "rules", "state"].includes(change)) {
      ensureSelection();
      renderAll();
    }
  });

  renderAll();
  return {
    show() {
      visible = true;
      loadCombos();
      generalView?.show?.();
    },
    hide() {
      visible = false;
      generalView?.hide?.();
    },
  };
}
