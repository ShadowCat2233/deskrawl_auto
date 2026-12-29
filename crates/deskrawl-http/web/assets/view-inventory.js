// 背包页：背包与仓库两个网格、筛选、格子详情。

import { download, fetchIconDataUrl } from "./api.js";
import { enableOnlineWrites } from "./consent.js";
import { button, confirmDialog, el, field, icon, replace, select, toast } from "./dom.js";
import {
  ITEM_CATEGORIES,
  SORT_OPTIONS,
  actionText,
  buildRarityThemeCss,
  categoryText,
  checkText,
  conditionText,
  filterActive,
  filterSlots,
  formatTime,
  formatValue,
  iconFallbackText,
  isValidIconAsset,
  layoutContainer,
  namedText,
  outcomeText,
  rarityTiers,
  slotCategory,
  slotLocked,
  slotName,
  slotRarity,
  sortSlots,
  verdictText,
  writeItem,
} from "./logic.js";
import { steamFocusFor } from "./steam.js";
import { previewThenApply } from "./writes.js";

const CONTAINER_TEXT = { inventory: "背包", storage: "仓库" };

export function createInventory(ctx, root) {
  const { store } = ctx;
  const filter = { outcome: "all", rarity: "", category: "", text: "", locked: "all", minLevel: "", maxLevel: "", minUpgrade: "" };
  const sortState = { sort: "" };
  let scope = "all";
  let selected = null;
  let themeSheet = null;

  const toolbar = el("div", { class: "toolbar" });
  const summary = el("p", { class: "summary", attrs: { "aria-live": "polite" } });
  const blockers = el("div", { attrs: { "aria-live": "polite" } });
  const grids = el("div", { class: "grids" });
  const detail = el("aside", { class: "detail", attrs: { "aria-live": "polite", "aria-label": "物品详情" } });
  let writeHost = null;
  replace(root, toolbar, blockers, summary, el("div", { class: "inventory-layout" }, grids, detail));

  function renderBlockers() {
    const list = store.state?.write_blockers ?? [];
    if (!ctx.connected() || list.length === 0) {
      replace(blockers);
      return;
    }
    const onlineReadOnly = store.state?.writes?.online === true && store.state?.write_allowed !== true;
    replace(
      blockers,
      el(
        "div",
        { class: "banner banner-warn write-blockers" },
        icon("warn"),
        el("span", { text: onlineReadOnly ? "当前为在线角色（默认只读），暂时无法锁定/解锁：" : "锁定与解锁暂不可用：" }),
        onlineReadOnly
          ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
          : el("ul", {}, ...list.map((text) => el("li", { text }))),
      ),
    );
  }

  // 格子详情中的锁定/解锁按钮：先预览，确认后应用。
  function renderWriteControls() {
    const slot = currentSlot();
    if (!writeHost || !slot) return;
    const locked = slotLocked(slot);
    const target = writeItem(store.snapshot?.snapshot, slot.container, slot.index);
    const allowed = store.state?.write_allowed === true;
    const busy = store.state?.operation?.status === "running";
    const reasons = store.state?.write_blockers ?? [];
    const label = locked ? "解锁" : "锁定";
    replace(
      writeHost,
      button(
        label,
        (e) =>
          ctx.run(e.currentTarget, () =>
            previewThenApply(ctx, {
              path: locked ? "/inventory/unlock" : "/inventory/lock",
              body: { items: [target] },
              title: `${label} ${slotName(slot)}`,
            }),
          ),
        {
          iconName: locked ? "unlock" : "lock",
          kind: "primary",
          disabled: !allowed || !target || busy,
          title: allowed ? `点击直接${label}` : reasons.join("；"),
        },
      ),
      allowed ? null : el("p", { class: "muted small", text: reasons.join("；") }),
    );
  }

  function rarityEntries() {
    return store.catalog?.enums?.rarity ?? [];
  }

  function categoryEntries() {
    const list = store.catalog?.categories;
    return Array.isArray(list) && list.length > 0 ? list : ITEM_CATEGORIES;
  }

  function applyRarityTheme() {
    if (typeof CSSStyleSheet !== "function" || !("adoptedStyleSheets" in document)) {
      return;
    }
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
      // 环境不支持 Constructable Stylesheets 时静默回退到 app.css 内置配色。
    }
  }

  function makeIconSlot(slot, className = "item-icon-box") {
    const box = el("span", { class: className, attrs: { "aria-hidden": "true" } }, el("span", { class: "item-icon-fallback", text: iconFallbackText(slot) }));
    const asset = slot?.asset;
    if (isValidIconAsset(asset)) {
      fetchIconDataUrl(asset).then((url) => {
        if (!url || !box.isConnected) return;
        const img = el("img", { class: "item-icon", attrs: { src: url, alt: "" } });
        replace(box, img);
      });
    }
    return box;
  }

  const outcomeSelect = select(
    [
      { value: "all", label: "全部格子" },
      { value: "match", label: "仅命中" },
      { value: "unknown", label: "仅未知" },
    ],
    filter.outcome,
    (value) => {
      filter.outcome = value;
      renderGrids();
    },
  );
  const raritySelect = el("select", {
    on: {
      change: (e) => {
        filter.rarity = e.target.value;
        renderGrids();
      },
    },
  });
  const categorySelect = el("select", {
    on: {
      change: (e) => {
        filter.category = e.target.value;
        renderGrids();
      },
    },
  });
  const search = el("input", {
    type: "search",
    placeholder: "按名称搜索",
    on: {
      input: (e) => {
        filter.text = e.target.value;
        renderGrids();
      },
    },
  });
  const lockedSelect = select(
    [
      { value: "all", label: "全部锁状态" },
      { value: "locked", label: "已锁定" },
      { value: "unlocked", label: "未锁定" },
    ],
    "all",
    (value) => {
      filter.locked = value;
      renderGrids();
    },
  );
  const levelInput = (key, placeholder) =>
    el("input", {
      type: "number",
      class: "num-narrow",
      placeholder,
      attrs: { min: "0", step: "1" },
      on: {
        input: (e) => {
          filter[key] = e.target.value;
          renderGrids();
        },
      },
    });
  const minLevelInput = levelInput("minLevel", "最低等级");
  const maxLevelInput = levelInput("maxLevel", "最高等级");
  const minUpgradeInput = levelInput("minUpgrade", "最低强化");
  const sortSelect = select(SORT_OPTIONS, "", (value) => {
    sortState.sort = value;
    renderGrids();
  });
  const scopeSelect = select(
    [
      { value: "all", label: "背包 + 仓库" },
      { value: "inventory", label: "仅背包" },
      { value: "storage", label: "仅仓库" },
    ],
    "all",
    (value) => {
      scope = value;
    },
  );
  const auto = el("input", {
    type: "checkbox",
    on: {
      change: (e) =>
        ctx.run(e.target, () =>
          ctx.api.post("/monitor", {
            enabled: e.target.checked,
            interval_secs: store.state?.monitor?.interval_secs,
            auto_lock_new: Boolean(store.state?.monitor?.auto_lock_new),
          }),
        ),
    },
  });
  const autoText = el("span");
  const autoLock = el("input", {
    type: "checkbox",
    on: {
      change: (e) =>
        ctx.run(e.target, () =>
          ctx.api.post("/monitor", {
            enabled: Boolean(store.state?.monitor?.enabled),
            interval_secs: store.state?.monitor?.interval_secs,
            auto_lock_new: e.target.checked,
          }),
        ),
    },
  });
  const autoLockText = el("span");
  const unlockAllBtn = button(
    "一键全部解锁",
    (e) =>
      ctx.run(e.currentTarget, () =>
        previewThenApply(ctx, {
          path: "/inventory/unlock-all",
          body: { expected_snapshot: store.snapshot?.snapshot?.captured_at, scope },
          title: "一键解锁全部已锁定格子",
          forceConfirm: true,
        }),
      ),
    { kind: "danger-ghost", title: "解锁所选范围内的全部已锁定物品" },
  );
  async function exportItems(event, format) {
    await ctx.run(event.currentTarget, async () => {
      const blob = await download(`/inventory/export?scope=${encodeURIComponent(scope)}&format=${format}`);
      const url = URL.createObjectURL(blob);
      const name = `items.${format}`;
      const link = el("a", { href: url, download: name });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
      toast(`已导出 ${name}。`, "ok");
    });
  }
  const exportJsonBtn = button("导出清单 JSON", (e) => exportItems(e, "json"), { title: "导出当前范围内的物品清单" });
  const exportCsvBtn = button("导出清单 CSV", (e) => exportItems(e, "csv"), { title: "导出当前范围内的物品清单" });
  const batchBar = el("div", { class: "toolbar batch-bar" });
  replace(
    batchBar,
    field("批量范围", scopeSelect),
    unlockAllBtn,
    exportJsonBtn,
    exportCsvBtn,
  );
  const moreFilters = el(
    "details",
    { class: "advanced-fold filter-more" },
    el("summary", { text: "更多筛选 / 批量解锁 / 导出" }),
    el(
      "div",
      { class: "toolbar filter-more-body" },
      field("锁状态", lockedSelect),
      field("物品等级", el("span", { class: "range" }, minLevelInput, el("span", { class: "muted", text: "–" }), maxLevelInput)),
      field("最低强化", minUpgradeInput),
      field("排序", sortSelect),
    ),
    batchBar,
  );
  replace(
    toolbar,
    field("搜索", search),
    field("品类", categorySelect),
    field("品质", raritySelect),
    field("规则状态", outcomeSelect),
    el("label", { class: "check" }, auto, autoText),
    el("label", { class: "check" }, autoLock, autoLockText),
    moreFilters,
  );

  function renderToolbar() {
    const catOptions = [{ name: "", label: "全部品类" }, ...categoryEntries()];
    if (filter.category && !catOptions.some((o) => o.name === filter.category)) {
      filter.category = "";
    }
    replace(
      categorySelect,
      ...catOptions.map((c) =>
        el("option", { value: c.name, text: c.label || c.name, selected: c.name === filter.category }),
      ),
    );
    const options = [{ name: "", label: "全部品质" }, ...rarityEntries()];
    if (filter.rarity && !options.some((o) => o.name === filter.rarity)) {
      filter.rarity = "";
    }
    replace(
      raritySelect,
      ...options.map((r) =>
        el("option", { value: r.name, text: r.label || r.name, selected: r.name === filter.rarity }),
      ),
    );
    applyRarityTheme();
    renderMonitor();
  }

  function renderMonitor() {
    const monitor = store.state?.monitor;
    auto.checked = Boolean(monitor?.enabled);
    autoText.textContent = `自动刷新（每 ${monitor?.interval_secs ?? 5} 秒）`;
    autoLock.checked = Boolean(monitor?.auto_lock_new);
    autoLockText.textContent = "持续监控：新装备命中规则自动锁定";
  }

  function renderSummary() {
    const preview = store.snapshot?.preview;
    if (!ctx.connected()) {
      replace(summary, "尚未连接游戏。启动游戏并进入角色后，点击右上角“连接游戏”。");
      return;
    }
    if (!preview) {
      replace(summary, "正在读取背包……");
      return;
    }
    const t = preview.totals;
    const captured = store.snapshot.snapshot?.captured_at;
    const parts = [
      `上次刷新 ${formatTime(captured)}`,
      `命中 ${t.matched}`,
      `未知 ${t.unknown}`,
      `未匹配 ${t.no_match}`,
    ];
    if (!preview.complete) parts.push("部分物品尚未读到");
    if (preview.invalid_rules.length) parts.push(`${preview.invalid_rules.length} 条规则无效`);
    replace(summary, parts.join(" · "));
  }

  function cell(slot, index, tiers) {
    if (!slot) {
      return el("div", {
        class: "cell cell-empty",
        attrs: { role: "gridcell", "aria-label": `第 ${index + 1} 格：空` },
      });
    }
    const rarity = slotRarity(slot);
    const tier = rarity?.name !== undefined && tiers.has(rarity.name) ? tiers.get(rarity.name) : "x";
    const level = slot.item?.instance?.item_level;
    const count = slot.item?.count ?? 1;
    const name = slotName(slot);
    const locked = slotLocked(slot);
    const badge =
      slot.outcome === "match"
        ? el("span", { class: "cell-badge badge-match", title: `命中：${actionText(slot.action)}` }, icon(slot.action === "mark" ? "mark" : "check"))
        : slot.outcome === "unknown"
          ? el("span", { class: "cell-badge badge-unknown", title: "未知" }, icon("question"))
          : null;
    const label = [
      `第 ${slot.index + 1} 格`,
      name,
      namedText(rarity),
      level !== undefined ? `等级 ${level}` : null,
      count > 1 ? `数量 ${count}` : null,
      locked ? "已锁定" : null,
      outcomeText(slot.outcome),
    ]
      .filter(Boolean)
      .join("，");
    const isSelected = selected && selected.container === slot.container && selected.index === slot.index;
    const node = el(
      "button",
      {
        type: "button",
        class: ["cell", isSelected && "is-selected"],
        data: { tier, outcome: slot.outcome },
        tabIndex: -1,
        attrs: { role: "gridcell", "aria-label": label, "aria-selected": isSelected ? "true" : "false" },
        on: { click: () => choose(slot) },
      },
      el("span", { class: "cell-head" }, makeIconSlot(slot), el("span", { class: "cell-name", text: name })),
      el(
        "span",
        { class: "cell-meta" },
        el("span", { class: "cell-rarity", text: namedText(rarity) }),
        level !== undefined ? el("span", { text: `Lv ${level}` }) : count > 1 ? el("span", { text: `×${count}` }) : null,
      ),
      locked ? el("span", { class: "cell-lock", title: "已锁定" }, icon("lock")) : null,
      badge,
    );
    node.dataset.key = `${slot.container}:${slot.index}`;
    return node;
  }

  function gridKeys(grid, event) {
    const cells = [...grid.querySelectorAll("button.cell")];
    const current = cells.indexOf(document.activeElement);
    if (current === -1) {
      return;
    }
    const first = cells[0];
    const columns = Math.max(1, Math.round(grid.clientWidth / Math.max(1, first.offsetWidth + 6)));
    let next = current;
    switch (event.key) {
      case "ArrowRight":
        next = current + 1;
        break;
      case "ArrowLeft":
        next = current - 1;
        break;
      case "ArrowDown":
        next = current + columns;
        break;
      case "ArrowUp":
        next = current - columns;
        break;
      case "Home":
        next = 0;
        break;
      case "End":
        next = cells.length - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    next = Math.max(0, Math.min(cells.length - 1, next));
    cells[current].tabIndex = -1;
    cells[next].tabIndex = 0;
    cells[next].focus();
  }

  function container(kind, tiers) {
    const snapshot = store.snapshot?.snapshot;
    const meta = snapshot?.containers?.find((c) => c.kind === kind);
    const slots = (store.snapshot?.preview?.slots ?? []).filter((s) => s.container === kind);
    const heading = el("h2", { class: "grid-title" }, icon(kind === "inventory" ? "bag" : "chest"), el("span", { text: CONTAINER_TEXT[kind] }));
    if (!meta) {
      return el("section", { class: "grid-block" }, heading, el("p", { class: "muted", text: "没有数据。" }));
    }
    if (!meta.available) {
      return el("section", { class: "grid-block" }, heading, el("p", { class: "muted", text: "这个容器当前无法读取。" }));
    }
    const filtered = filterActive(filter);
    const sorted = sortState.sort !== "";
    const cells = filtered
      ? sortSlots(filterSlots(slots, filter), sortState.sort)
      : sorted
        ? sortSlots(slots, sortState.sort)
        : layoutContainer(meta, slots);
    heading.append(
      el("span", {
        class: "muted small",
        text: filtered ? `筛选出 ${cells.length} 格` : `${slots.length}/${meta.slot_count} 格有物品`,
      }),
    );
    const grid = el("div", {
      class: "grid",
      attrs: { role: "grid", "aria-label": `${CONTAINER_TEXT[kind]}格子` },
      on: { keydown: (e) => gridKeys(grid, e) },
    });
    cells.forEach((slot, index) => grid.append(cell(slot, index, tiers)));
    const firstButton = grid.querySelector("button.cell.is-selected") ?? grid.querySelector("button.cell");
    if (firstButton) firstButton.tabIndex = 0;
    if (filtered && cells.length === 0) {
      grid.append(el("p", { class: "muted", text: "没有符合筛选条件的格子。" }));
    }
    return el("section", { class: "grid-block" }, heading, grid);
  }

  function renderGrids() {
    renderSummary();
    if (!store.snapshot) {
      replace(grids);
      renderDetail();
      return;
    }
    const focusedKey = grids.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    const tiers = rarityTiers(rarityEntries());
    replace(grids, container("inventory", tiers), container("storage", tiers));
    if (focusedKey) {
      const again = grids.querySelector(`[data-key="${focusedKey}"]`);
      if (again) {
        for (const node of again.parentElement.querySelectorAll("button.cell")) node.tabIndex = -1;
        again.tabIndex = 0;
        again.focus();
      }
    }
    renderDetail();
  }

  function choose(slot) {
    selected = { container: slot.container, index: slot.index };
    for (const node of grids.querySelectorAll(".cell.is-selected")) {
      node.classList.remove("is-selected");
      node.setAttribute("aria-selected", "false");
    }
    const node = grids.querySelector(`[data-key="${slot.container}:${slot.index}"]`);
    if (node) {
      node.classList.add("is-selected");
      node.setAttribute("aria-selected", "true");
    }
    renderDetail();
  }

  function currentSlot() {
    if (!selected) return null;
    return (store.snapshot?.preview?.slots ?? []).find(
      (s) => s.container === selected.container && s.index === selected.index,
    );
  }

  function ruleById(id) {
    return store.rules?.document?.rules?.find((r) => r.id === id);
  }

  function statLabel(name) {
    return store.catalog?.enums?.stat?.find((s) => s.name === name)?.label || name;
  }

  function renderDetail() {
    const slot = currentSlot();
    if (!slot) {
      writeHost = null;
      replace(detail, el("p", { class: "muted", text: "选择一个格子查看详情。可以用方向键在格子间移动。" }));
      return;
    }
    writeHost = el("div", { class: "write-controls" });
    const item = slot.item;
    const definition = item.definition;
    const instance = item.instance;
    const rarity = slotRarity(slot);
    const tiers = rarityTiers(rarityEntries());
    const facts = [
      ["位置", `${CONTAINER_TEXT[slot.container]} 第 ${slot.index + 1} 格`],
      ["品类", categoryText(slotCategory(slot), categoryEntries())],
      ["品质", namedText(rarity)],
      ["类型", namedText(definition?.item_type)],
      ["部位", namedText(definition?.equip_slot)],
      ["职业", definition?.classes?.names?.join("、") || "—"],
      ["等级", instance ? String(instance.item_level) : "—"],
      ["强化", instance?.upgrade_level ?? "—"],
      ["远古", instance?.is_ancient === null || instance?.is_ancient === undefined ? "—" : instance.is_ancient ? "是" : "否"],
      ["数量", String(item.count)],
      ["锁定", slotLocked(slot) ? "已锁定" : "未锁定"],
    ];
    const list = el("dl", { class: "facts" });
    for (const [k, v] of facts) {
      list.append(el("dt", { text: k }), el("dd", { text: String(v) }));
    }
    const affixes = el("ol", { class: "affixes" });
    for (const affix of instance?.affixes ?? []) {
      affixes.append(
        el(
          "li",
          {},
          el("span", { class: "affix-name", text: affix.stat_label || namedText(affix.stat) }),
          el("span", { class: "affix-value", text: formatValue(affix.value) }),
          el("span", { class: "muted small", text: namedText(affix.kind) }),
        ),
      );
    }
    const explanations = el("div", { class: "explanations" });
    for (const exp of slot.explanations) {
      const rule = ruleById(exp.rule_id);
      const checks = el("ul", { class: "checks" });
      for (const check of exp.checks) {
        let text = checkText(check);
        if (check.subject === "stat" && rule?.stats?.[check.index]) {
          const stat = rule.stats[check.index];
          text = `${text}：${conditionText(stat, statLabel(stat.stat))}`;
        }
        checks.append(el("li", { data: { result: check.result }, text }));
      }
      for (const reason of exp.reasons ?? []) {
        checks.append(el("li", { class: "muted", text: reason }));
      }
      explanations.append(
        el(
          "details",
          { open: exp.rule_id === slot.rule_id },
          el(
            "summary",
            {},
            el("span", { class: "verdict", data: { verdict: exp.verdict }, text: verdictText(exp.verdict) }),
            el("span", { text: rule?.name ?? exp.rule_id }),
          ),
          checks,
        ),
      );
    }
    const tier = rarity?.name !== undefined && tiers.has(rarity.name) ? tiers.get(rarity.name) : "x";
    const steamFocus = steamFocusFor(slot, slotName(slot));
    replace(
      detail,
      el(
        "div",
        { class: "detail-head" },
        makeIconSlot(slot, "detail-icon-box"),
        el("h2", { class: "detail-title", data: { tier }, text: slotName(slot) }),
      ),
      el(
        "p",
        { class: "detail-outcome", data: { outcome: slot.outcome } },
        `结果：${outcomeText(slot.outcome)}`,
        slot.action ? `（${actionText(slot.action)}${slot.planned ? "，需要执行" : "，无需执行"}）` : "",
      ),
      list,
      writeHost,
      steamFocus
        ? el(
            "div",
            { class: "button-row" },
            button("在 Steam 中查看行情", () => ctx.openSteam(steamFocus), { kind: "ghost" }),
          )
        : null,
      item.issues?.length ? el("p", { class: "banner banner-warn", text: `读取问题：${item.issues.join("；")}` }) : null,
      el("h3", { text: `词条（${instance?.affixes?.length ?? 0}）` }),
      instance ? affixes : el("p", { class: "muted", text: item.instance_state === "missing" ? "装备数据暂未读到，稍后刷新物品。" : "不是装备。" }),
      el("h3", { text: "规则判定" }),
      slot.explanations.length ? explanations : el("p", { class: "muted", text: "没有启用的规则。" }),
      button("关闭详情", () => {
        selected = null;
        renderGrids();
      }, { iconName: "close", kind: "ghost" }),
    );
    renderWriteControls();
  }

  ctx.onChange((change) => {
    if (change === "snapshot" || change === "rules") {
      renderGrids();
    } else if (change === "catalog") {
      renderToolbar();
      renderGrids();
    } else if (change === "state" || change === "operation") {
      renderMonitor();
      renderSummary();
      renderBlockers();
      renderWriteControls();
    }
  });
  renderToolbar();
  renderGrids();
  renderBlockers();
  return { show() {} };
}
