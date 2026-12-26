// 掉落预览页（M12a）：在线战斗关卡各波计划奖励纯只读预览。
// 数据只保存在闭包内：切页、页面卸载即清空定时器、内存与 DOM，绝不写入全局 store 或本地存储。

import { ApiError, fetchIconDataUrl, get as apiGet } from "./api.js";
import { button, el, replace } from "./dom.js";
import {
  formatGroupedInt,
  formatValue,
  isSafeHexColor,
  isValidIconAsset,
  planQtySuffix,
  planStatusMessage,
} from "./logic.js";

const BANNER_TEXT = "尚未结算计划，以实际获得为准。规则高亮按物品进入背包时的已启用规则判定，仅供参考，不会执行任何游戏动作。";
const NOT_CONNECTED_TEXT = "尚未连接游戏。连接在线角色并进入战斗关卡后显示掉落预览。";
const REFRESH_INTERVAL_MS = 2000;

export function createPlanPreview(ctx, root) {
  let timer = null;
  let inFlight = false;
  let generation = 0;
  let latest = null;
  let errorText = null;
  let lastRefreshAt = "";
  let lastStatusKey = null;
  let refreshBtn = null;
  let statusHost = null;
  let summaryHost = null;
  let wavesHost = null;
  let metaText = null;

  function makeIcon(asset, name) {
    const fallback = (name || "?").trim().slice(0, 1) || "?";
    const box = el("span", { class: "item-icon-box", attrs: { "aria-hidden": "true" } },
      el("span", { class: "item-icon-fallback", text: fallback }));
    if (isValidIconAsset(asset)) {
      fetchIconDataUrl(asset).then((url) => {
        if (!url || !box.isConnected) {
          return;
        }
        replace(box, el("img", { class: "item-icon", attrs: { src: url, alt: "" } }));
      }).catch(() => {});
    }
    return box;
  }

  function updateToolbarState() {
    if (refreshBtn) {
      refreshBtn.disabled = inFlight;
    }
    if (metaText) {
      const state = inFlight ? "正在刷新…" : `最近更新：${lastRefreshAt || "尚未刷新"}`;
      metaText.textContent = `每 2 秒自动刷新（仅在本页打开时）· ${state}`;
    }
  }

  function renderMessageCard(text, isError = false) {
    const key = `${isError ? "err" : "msg"}:${text}`;
    if (statusHost) {
      if (lastStatusKey !== key) {
        lastStatusKey = key;
        replace(statusHost, el("div", { class: `card plan-state ${isError ? "plan-state-error" : ""}`, text }));
      }
    }
    if (summaryHost) {
      replace(summaryHost);
    }
    if (wavesHost) {
      replace(wavesHost);
    }
  }

  function renderSummary(data) {
    const s = data.summary || {};
    const badges = [];
    if (s.map_id) {
      badges.push(el("code", { class: "plan-map-id", text: s.map_id }));
    }
    if (s.difficulty) {
      badges.push(el("span", { class: "badge", text: String(s.difficulty) }));
    }
    if (s.is_mythic_map && s.mythic_tier !== null && s.mythic_tier !== undefined) {
      badges.push(el("span", { class: "badge", text: `神话层数 ${s.mythic_tier}` }));
    }
    badges.push(el("span", { class: "badge", text: `计划波数 ${s.wave_count ?? 0}` }));
    let itemCountText = `有效计划物品 ${s.valid_item_count ?? 0} 项`;
    if (Number(s.skipped_item_count) > 0) {
      itemCountText += `（${s.skipped_item_count} 项无法解析将被跳过）`;
    }
    badges.push(el("span", { class: "badge", text: itemCountText }));
    badges.push(el("span", { class: "badge", text: `计划总经验 ${formatGroupedInt(s.total_planned_xp)}` }));
    if (Number(s.total_gold) > 0) {
      badges.push(el("span", { class: "badge", text: `总金币 ${formatGroupedInt(s.total_gold)}` }));
    }
    const children = [el("div", { class: "plan-summary-line" }, badges)];
    if (Array.isArray(data.issues) && data.issues.length > 0) {
      children.push(el("ul", { class: "plan-issues" },
        data.issues.map((issue) => el("li", { class: "plan-mod-warn", text: String(issue) }))));
    }
    replace(summaryHost, el("div", { class: "card plan-summary" }, children));
  }

  function renderItem(item) {
    const rule = item.rule || {};
    const highlight = item.resolvable !== false && rule.highlight === true;
    const classes = [
      "plan-item",
      item.resolvable === false ? "plan-item-skipped" : "",
      highlight && rule.outcome === "match" ? "plan-item-match" : "",
      highlight && rule.outcome === "unknown" ? "plan-item-unknown" : "",
    ];

    const ruleNames = [];
    if (rule.decider) {
      ruleNames.push(rule.decider);
    }
    if (Array.isArray(rule.active_names)) {
      for (const name of rule.active_names) {
        if (name && !ruleNames.includes(name)) {
          ruleNames.push(name);
        }
      }
    }

    const topBadges = [];
    if (highlight) {
      topBadges.push(el("span", {
        class: `badge ${rule.outcome === "match" ? "badge-match" : "badge-unknown"}`,
        text: rule.outcome === "match" ? "命中规则" : "规则待确认",
      }));
    }
    if (item.resolvable === false) {
      topBadges.push(el("span", { class: "badge plan-badge-bad", text: "将跳过" }));
    }
    const modifiers = Array.isArray(item.modifiers) ? item.modifiers : [];
    const hasModWarning = modifiers.some((m) => m && m.warning);
    if (hasModWarning) {
      topBadges.push(el("span", { class: "badge plan-badge-warn", text: "词条警示" }));
    }

    const rarity = item.rarity || {};
    const rarityBadge = el("span", { class: "badge", text: rarity.label || rarity.name || `#${rarity.value ?? 0}` });
    if (isSafeHexColor(rarity.color)) {
      rarityBadge.style.color = rarity.color;
    }
    if (rarity.fallback) {
      rarityBadge.title = `原始品质“${rarity.raw ?? ""}”未能精确匹配，已按默认品质显示`;
    }

    const metaBadges = [rarityBadge];
    if (item.ancient) {
      metaBadges.push(el("span", { class: "badge", text: "远古" }));
    }
    if (item.black_mist) {
      metaBadges.push(el("span", { class: "badge", text: "黑雾" }));
    }
    if (Number(item.item_level) > 0) {
      metaBadges.push(el("span", { class: "badge", text: `等级 ${item.item_level}` }));
    }
    const slot = item.equip_slot || {};
    if (slot.label && (item.category === "equipment" || item.category === "random_equipment")) {
      metaBadges.push(el("span", {
        class: "badge",
        text: String(slot.label),
        attrs: { title: slot.from_plan === false ? "部位来自物品定义默认值" : "部位来自计划" },
      }));
    }

    const modNodes = [];
    for (const m of modifiers) {
      const valueText = m.value_valid === false ? "数值异常" : formatValue(m.value);
      const li = el("li", { class: "plan-mod-item" },
        el("span", { text: `${m.stat_label || m.raw_stat || "未知属性"}：${valueText}` }),
        m.kind_label ? el("span", { class: "muted plan-mod-kind", text: `（${m.kind_label}）` }) : null);
      if (m.warning) {
        li.append(el("div", { class: "plan-mod-warn", text: m.warning, attrs: { title: m.warning } }));
      }
      modNodes.push(li);
    }

    const card = el("article", {
      class: classes,
      attrs: ruleNames.length > 0 ? { title: `相关规则：${ruleNames.join("、")}` } : {},
    },
    el("div", { class: "plan-item-head" },
      makeIcon(item.icon_asset, item.name),
      el("strong", { class: "plan-item-name", text: item.name || item.base_item_id || "未知物品" }),
      planQtySuffix(item.qty) ? el("span", { class: "plan-item-qty", text: planQtySuffix(item.qty) }) : null),
    topBadges.length > 0 ? el("div", { class: "plan-item-badges" }, topBadges) : null,
    el("div", { class: "plan-item-badges" }, metaBadges),
    modNodes.length > 0 ? el("ul", { class: "plan-mod-list" }, modNodes) : null,
    item.resolvable === false
      ? el("p", { class: "plan-skip-note", text: item.skipped_reason || "该物品 ID 当前无法解析，实际结算将被跳过" })
      : null);

    return card;
  }

  function renderWave(wave, index) {
    const items = Array.isArray(wave.items) ? wave.items : [];
    const titleParts = [`第 ${wave.wave} 波`];
    if (wave.wave_type) {
      titleParts[0] += `（${wave.wave_type}）`;
    }
    if (Number(wave.level)) {
      titleParts.push(`等级 ${wave.level}`);
    }
    let enemyText = `怪数 ${wave.enemy_count ?? 0}`;
    if (Number(wave.boss_groups) > 0) {
      enemyText += `（含首领组 ${wave.boss_groups}）`;
    }
    titleParts.push(enemyText);
    titleParts.push(`计划经验 ${formatGroupedInt(wave.planned_xp)}`);
    const validCount = items.filter((it) => it && it.resolvable !== false).length;
    titleParts.push(`物品条目 ${items.length}${validCount !== items.length ? `（有效 ${validCount}）` : ""}`);

    const lootBits = [];
    if (wave.loot_present && Number(wave.gold) > 0) {
      lootBits.push(`金币：${formatGroupedInt(wave.gold)}`);
    }
    if (wave.loot_present && Number(wave.potion_charges) > 0) {
      lootBits.push(`药水充能掉落：${wave.potion_charges} 次`);
    }

    return el("details", { class: "card plan-wave", open: index < 10 },
      el("summary", {}, titleParts.join(" · ")),
      lootBits.length > 0 ? el("p", { class: "plan-loot-line", text: lootBits.join("　") }) : null,
      items.length === 0 ? el("p", { class: "muted", text: "本波无计划物品奖励" }) : null,
      items.length > 0 ? el("div", { class: "plan-item-grid" }, items.map(renderItem)) : null);
  }

  function render() {
    if (!statusHost) {
      return;
    }
    lastStatusKey = null;
    replace(statusHost);
    if (!ctx.connected()) {
      renderMessageCard(NOT_CONNECTED_TEXT);
      return;
    }
    if (errorText) {
      renderMessageCard(errorText, true);
      return;
    }
    if (!latest) {
      renderMessageCard("正在读取掉落计划…");
      return;
    }
    if (latest.status !== "ready") {
      renderMessageCard(planStatusMessage(latest));
      return;
    }
    renderSummary(latest);
    const waves = Array.isArray(latest.waves) ? latest.waves : [];
    replace(wavesHost, waves.length > 0
      ? waves.map(renderWave)
      : el("div", { class: "card muted", text: "当前计划没有波次数据。" }));
  }

  async function tick() {
    if (timer === null || inFlight || document.hidden) {
      return;
    }
    if (!ctx.connected()) {
      latest = null;
      errorText = null;
      renderMessageCard(NOT_CONNECTED_TEXT);
      updateToolbarState();
      return;
    }
    inFlight = true;
    const gen = generation;
    updateToolbarState();
    try {
      const data = await apiGet("/plan/preview");
      if (gen !== generation || timer === null) {
        return;
      }
      latest = data;
      errorText = null;
      lastRefreshAt = new Date().toLocaleTimeString();
      render();
    } catch (err) {
      if (gen !== generation || timer === null) {
        return;
      }
      if (err instanceof ApiError && err.info?.sessionExpired) {
        return;
      }
      latest = null;
      if (err instanceof ApiError && err.info?.code === "not_connected") {
        errorText = null;
      } else {
        const message = err?.info?.message || err?.message || "未知错误";
        errorText = `读取掉落预览失败：${message}`;
      }
      render();
    } finally {
      if (gen === generation) {
        inFlight = false;
        updateToolbarState();
      }
    }
  }

  function clearTimer() {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  }

  // 断连时立即清空闭包内的计划数据并刷新本页提示（仅在激活期间响应）。
  ctx.onChange?.((topic) => {
    if (topic === "state" && timer !== null && !ctx.connected()) {
      latest = null;
      errorText = null;
      renderMessageCard(NOT_CONNECTED_TEXT);
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && timer !== null) {
      tick();
    }
  });

  function show() {
    clearTimer();
    generation += 1;
    inFlight = false;
    latest = null;
    errorText = null;
    lastRefreshAt = "";
    lastStatusKey = null;

    statusHost = el("div", { class: "plan-status-host", attrs: { "aria-live": "polite" } });
    summaryHost = el("div", { class: "plan-summary-host" });
    wavesHost = el("div", { class: "plan-waves-host" });
    refreshBtn = button("立即刷新", () => { tick(); }, { iconName: "refresh" });
    metaText = el("span", { class: "muted plan-auto-note" });

    replace(root,
      el("div", { class: "banner banner-warn plan-banner", text: BANNER_TEXT }),
      el("div", { class: "plan-toolbar" },
        refreshBtn,
        metaText),
      statusHost,
      summaryHost,
      wavesHost);

    updateToolbarState();
    tick();
    timer = setInterval(tick, REFRESH_INTERVAL_MS);
  }

  function hide() {
    clearTimer();
    inFlight = false;
    generation += 1;
    latest = null;
    errorText = null;
    lastRefreshAt = "";
    lastStatusKey = null;
    statusHost = null;
    summaryHost = null;
    wavesHost = null;
    refreshBtn = null;
    metaText = null;
    replace(root);
  }

  return { show, hide };
}
