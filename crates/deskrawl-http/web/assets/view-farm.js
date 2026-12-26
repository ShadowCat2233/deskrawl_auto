// 刷图统计页（M12b）：累计掉落统计、局耗时校准与刷图推荐。
// 后台 2 秒统计与计时由 app 服务持续运行；本视图只在页签激活时拉取与展示，切页即停止定时器并清空闭包数据。

import { ApiError, fetchIconDataUrl, get as apiGet, post as apiPost } from "./api.js";
import { button, el, field, replace, select } from "./dom.js";
import {
  farmOverviewQuery,
  farmPrimaryMetric,
  farmSessionStateLabel,
  filterFarmAssetRows,
  formatCompactInt,
  formatDurationMs,
  formatGroupedInt,
  isSafeHexColor,
  isValidIconAsset,
  xpBasisLabel,
  xpBasisTone,
} from "./logic.js";

const BANNER_TEXT = "累计掉落按“开始统计时的全容器库存为基线 + 实例 ID 首见去重”统计，容器搬运与换装不重复计数；未卖出/分解的实例请看“当前仍持有”。计划怪经验取物化终值，非计划地图经验为估算且默认未计入角色经验加成汇总。";
const NOT_CONNECTED_TEXT = "尚未连接游戏。连接游戏后显示刷图统计与地图推荐；开始统计与校准样本记录均在后台自动进行。";
const REFRESH_INTERVAL_MS = 2000;
const INPUT_DEBOUNCE_MS = 300;
const DEFAULT_MAP_LIMIT = 60;
const ASSET_ROW_LIMIT = 300;

function makeIcon(asset, name) {
  const fallback = (name || asset || "?").trim().slice(0, 1) || "?";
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

function formatTimeMs(ms) {
  if (typeof ms !== "number" || !Number.isFinite(ms)) {
    return "—";
  }
  try {
    return new Date(ms).toLocaleTimeString("zh-CN", { hour12: false });
  } catch (_) {
    return new Date(ms).toISOString();
  }
}

function formatRate(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "0";
  }
  return value >= 100 ? String(Math.round(value)) : (Math.round(value * 10) / 10).toFixed(1).replace(/\.0$/, "");
}

export function createFarmView(ctx, root) {
  let timer = null;
  let debounceTimer = null;
  let inFlight = false;
  let actionBusy = false;
  let generation = 0;
  let latest = null;
  let errorText = null;

  const params = {
    mode: "efficiency",
    metric: "xp",
    fixed_secs: 3600,
    default_duration_secs: 120,
    xp_gain: 0,
    include_ineligible: false,
  };
  let assetFilter = "";
  let mapFilter = "";
  let expandAllMaps = false;

  // 常驻宿主引用（每次 show 重建一次，数据刷新只替换非输入内容，避免输入丢焦点）
  let noticeHost = null;
  let playerHost = null;
  let sessionHeaderHost = null;
  let sessionStatsHost = null;
  let assetSummaryText = null;
  let assetRowsHost = null;
  let calibrationHost = null;
  let mapMetaHost = null;
  let mapListHost = null;
  let expandBtn = null;
  let controlsErrorHost = null;

  function makeIconNode(iconAsset, name) {
    return makeIcon(iconAsset, name);
  }

  function validatedQuery() {
    const fixedSecs = Number(params.fixed_secs);
    const defSecs = Number(params.default_duration_secs);
    const xpGain = Number(params.xp_gain);
    if (!Number.isInteger(fixedSecs) || fixedSecs < 60 || fixedSecs > 86400) {
      return { error: "固定时长秒数需为 60–86400 的整数。" };
    }
    if (!Number.isInteger(defSecs) || defSecs < 5 || defSecs > 7200) {
      return { error: "未校准默认耗时需为 5–7200 的整数秒。" };
    }
    if (!Number.isFinite(xpGain) || xpGain < -0.99 || xpGain > 100) {
      return { error: "经验加成参数应在 -0.99 到 100 之间（如 0.25 表示 +25%）。" };
    }
    return {
      query: {
        mode: params.mode,
        metric: params.metric,
        fixed_secs: fixedSecs,
        default_duration_secs: defSecs,
        xp_gain: xpGain,
        include_ineligible: params.include_ineligible,
      },
    };
  }

  function buildControlsHost() {
    const modeSelect = select([
      { value: "efficiency", label: "单位时间效率" },
      { value: "fixed", label: "固定时长完整通关收益" },
    ], params.mode, (v) => {
      params.mode = v;
      scheduleParamRefresh();
    });
    const metricSelect = select([
      { value: "xp", label: "经验" },
      { value: "gold", label: "金币" },
    ], params.metric, (v) => {
      params.metric = v;
      scheduleParamRefresh();
    });

    const numberInput = (value, onInput) => el("input", {
      value: String(value),
      attrs: { type: "number", inputmode: "decimal" },
      on: { input: (e) => onInput(e.target.value) },
    });
    const fixedInput = numberInput(params.fixed_secs, (v) => {
      params.fixed_secs = v;
      scheduleParamRefresh();
    });
    const defInput = numberInput(params.default_duration_secs, (v) => {
      params.default_duration_secs = v;
      scheduleParamRefresh();
    });
    const gainInput = numberInput(params.xp_gain, (v) => {
      params.xp_gain = v;
      scheduleParamRefresh();
    });
    const includeCheckbox = el("input", {
      attrs: { type: "checkbox" },
      checked: params.include_ineligible,
      on: {
        change: (e) => {
          params.include_ineligible = e.target.checked;
          scheduleParamRefresh();
        },
      },
    });

    controlsErrorHost = el("p", { class: "farm-inline-error", attrs: { "aria-live": "polite" } });
    controlsErrorHost.hidden = true;

    return el("div", { class: "farm-controls-inner" },
      el("div", { class: "farm-controls-grid" },
        field("排序模式", modeSelect),
        field("收益指标", metricSelect),
        field("固定时长（秒）", fixedInput),
        field("默认单局耗时（秒）", defInput, "未实测校准的地图按此耗时折算"),
        field("经验加成参数 xp_gain", gainInput, "0 表示未计入角色经验加成汇总，0.25 表示 +25%"),
        el("label", { class: "farm-checkbox-label" },
          includeCheckbox,
          el("span", { text: "显示不可刷地图" }))),
      controlsErrorHost);
  }

  function renderNotice() {
    if (!noticeHost) {
      return;
    }
    if (!ctx.connected()) {
      replace(noticeHost, el("div", { class: "banner banner-warn", text: NOT_CONNECTED_TEXT }));
      return;
    }
    if (errorText) {
      replace(noticeHost, el("div", { class: "banner banner-error", text: errorText }));
      return;
    }
    if (latest && Array.isArray(latest.issues) && latest.issues.length > 0) {
      replace(noticeHost, el("div", { class: "card farm-issues" },
        el("strong", { text: "采集提示（非致命）：" }),
        el("ul", {}, latest.issues.map((s) => el("li", { text: String(s) })))));
      return;
    }
    replace(noticeHost);
  }

  function renderPlayer() {
    if (!playerHost) {
      return;
    }
    if (!latest || !ctx.connected()) {
      replace(playerHost);
      return;
    }
    const p = latest.player || {};
    const d = latest.difficulty || {};
    const c = latest.context || {};
    const levelText = p.level === null || p.level === undefined ? "—" : String(p.level);
    const xpText = p.is_max_level
      ? "已满级"
      : `${formatGroupedInt(p.current_xp)} / ${p.xp_to_next === null || p.xp_to_next === undefined ? "—" : formatGroupedInt(p.xp_to_next)}`;
    const badges = [
      el("span", { class: "badge farm-badge-ok", text: `等级 ${levelText}` }),
      el("span", { class: "badge", text: `本级经验 ${xpText}` }),
      el("span", { class: "badge", text: `难度 ${d.name || "—"}（${d.label || "—"}）` }),
      el("span", { class: "badge", text: `难度经验倍率 ×${formatRate(d.base_exp_multiplier ?? 1)}` }),
      el("span", { class: "badge", text: `区域 ${c.area || "—"} / ${c.game_state || "—"} / ${c.character_mode || "—"}` }),
      el("span", { class: "badge", text: `当前地图 ${c.map_key || "—"}` }),
    ];
    const children = [el("div", { class: "farm-badges" }, badges)];
    if (c.active_run) {
      const ar = c.active_run;
      children.push(el("p", { class: "farm-active-run", text:
        `本局物化计划（${ar.map_key}）：计划经验 ${formatGroupedInt(ar.planned_xp)} · 计划金币 ${formatGroupedInt(ar.planned_gold)} · 药水充能 ${formatGroupedInt(ar.potion_charges)}` }));
    }
    replace(playerHost, el("div", { class: "card farm-player" }, children));
  }

  function actionDisabled() {
    return actionBusy || !ctx.connected();
  }

  async function runSessionAction(path, label, confirmText) {
    if (actionDisabled()) {
      return;
    }
    if (confirmText && typeof window.confirm === "function" && !window.confirm(confirmText)) {
      return;
    }
    actionBusy = true;
    errorText = null;
    renderSession();
    try {
      const result = await apiPost(path, {});
      if (timer !== null) {
        latest = result;
      }
    } catch (err) {
      errorText = `${label}失败：${err?.info?.message || err?.message || "未知错误"}`;
      ctx.reportError?.(err, `${label}失败：`);
    } finally {
      actionBusy = false;
      if (timer !== null) {
        renderSession();
      }
    }
  }

  async function resetCalibration() {
    if (actionBusy) {
      return;
    }
    if (typeof window.confirm === "function" && !window.confirm("确定清空全部实测通关耗时校准？清空后地图将按默认标称耗时估算，该操作不可撤销。")) {
      return;
    }
    actionBusy = true;
    try {
      const result = await apiPost("/farm/calibration/reset", {});
      if (timer !== null) {
        latest = result;
        renderContent();
      }
    } catch (err) {
      ctx.reportError?.(err, "清空校准失败：");
    } finally {
      actionBusy = false;
      if (timer !== null) {
        renderSession();
      }
    }
  }

  function renderSession() {
    if (!sessionHeaderHost || !sessionStatsHost || !assetRowsHost) {
      return;
    }
    if (!latest || !ctx.connected()) {
      replace(sessionHeaderHost);
      replace(sessionStatsHost, el("p", { class: "muted", text: "连接游戏后可查看累计掉落统计。" }));
      if (assetSummaryText) {
        assetSummaryText.textContent = "物品明细：暂无";
      }
      replace(assetRowsHost);
      return;
    }
    const s = latest.session || {};
    const state = s.state || "idle";
    const buttons = [];
    if (state === "idle") {
      buttons.push(button("开始统计", () => runSessionAction("/farm/session/start", "开始统计"), {
        kind: "primary", disabled: actionDisabled(), iconName: "check",
      }));
    } else if (state === "running") {
      buttons.push(button("以当前库存重置基线", () => runSessionAction(
        "/farm/session/reset",
        "重置基线",
        "将以当前全容器库存为新基线并清空已累计的新增统计，确定继续？",
      ), { disabled: actionDisabled() }));
      buttons.push(button("暂停统计（保留结果）", () => runSessionAction("/farm/session/stop", "暂停统计"), {
        disabled: actionDisabled(),
      }));
    } else {
      buttons.push(button("开始新统计", () => runSessionAction("/farm/session/start", "开始统计"), {
        kind: "primary", disabled: actionDisabled(),
      }));
    }
    const badgeClass = state === "running" ? "farm-badge-ok" : state === "stopped" ? "farm-badge-warn" : "";
    replace(sessionHeaderHost,
      el("div", { class: "farm-session-bar" },
        el("div", { class: "farm-badges" },
          el("span", { class: `badge ${badgeClass}`, text: farmSessionStateLabel(state) }),
          el("span", { class: "badge", text: `已采样 ${s.samples_count ?? 0} 轮` }),
          el("span", { class: "badge", text: `最后采样 ${formatTimeMs(s.last_sample_ms)}` }),
          s.timer_tracking ? el("span", { class: "badge farm-badge-ok", text: "正在计时一局" }) : null),
        el("div", { class: "farm-actions" }, buttons)));

    const statsChildren = [];
    if (s.last_error) {
      statsChildren.push(el("p", { class: "farm-inline-error", text: String(s.last_error) }));
    }
    statsChildren.push(el("p", { class: "muted farm-small", text:
      `会话内累计首见实例 ${s.total_gained_uids ?? 0} 件，其中当前仍持有 ${s.total_held_uids ?? 0} 件。` }));

    const catRows = Array.isArray(s.category_rows) ? s.category_rows : [];
    if (catRows.length > 0) {
      const tbody = catRows.map((r) => {
        const isUid = r.mode === "uid";
        return el("tr", {},
          el("td", { text: r.label || r.category || "—" }),
          el("td", { text: isUid ? "实例 ID 去重" : "全容器净留存" }),
          el("td", { text: `+${formatGroupedInt(r.gained)}` }),
          el("td", { text: formatGroupedInt(r.held_or_current) }),
          el("td", { text: isUid ? "—" : `${r.net_change >= 0 ? "+" : ""}${formatGroupedInt(r.net_change)}` }));
      });
      statsChildren.push(el("div", { class: "farm-table-wrap" },
        el("table", { class: "table" },
          el("thead", {}, el("tr", {},
            el("th", { text: "品类" }),
            el("th", { text: "统计口径" }),
            el("th", { text: "累计新增 / 净新增留存" }),
            el("th", { text: "当前仍持有 / 当前总量" }),
            el("th", { text: "净总量变化" }))),
          el("tbody", {}, tbody))));
      const minionGain = catRows.reduce((acc, r) => acc + (Number(r.minion_gained) || 0), 0);
      const minionHeld = catRows.reduce((acc, r) => acc + (Number(r.minion_held_or_current) || 0), 0);
      if (minionGain > 0 || minionHeld > 0) {
        statsChildren.push(el("p", { class: "farm-small", text:
          `仆从装备小计：累计新增/净增 ${formatGroupedInt(minionGain)}，当前持有/总量 ${formatGroupedInt(minionHeld)}` }));
      }
    } else if (state !== "idle") {
      statsChildren.push(el("p", { class: "muted", text: "基线之后尚未观测到新增物品或数量变化。" }));
    }

    const rarityRowsAll = Array.isArray(s.rarity_rows) ? s.rarity_rows : [];
    const uidRarities = rarityRowsAll.filter((r) => r.mode === "uid");
    const shownRarities = uidRarities.length > 0 ? uidRarities : rarityRowsAll.filter((r) => r.mode === "net");
    if (shownRarities.length > 0) {
      statsChildren.push(el("div", { class: "farm-rarity-chips" },
        shownRarities.map((r) => {
          const chip = el("span", {
            class: "badge",
            text: `${r.label || r.rarity}：${formatGroupedInt(r.gained)}${uidRarities.length > 0 ? ` / 持有 ${formatGroupedInt(r.held_or_current)}` : ""}`,
          });
          if (isSafeHexColor(r.color)) {
            chip.style.color = r.color;
            chip.style.borderColor = r.color;
          }
          return chip;
        })));
    }

    const lc = s.log_counts;
    if (lc && typeof lc === "object") {
      statsChildren.push(el("p", { class: "muted farm-small", text:
        `游戏通知缓冲区内：获得提示 ${lc.item_acquired ?? 0} 条、处置提示 ${lc.item_disposed ?? 0} 条、丢失提示 ${lc.item_lost ?? 0} 条（仅作自动分解/出售参考，不作精确计数）` }));
    }
    replace(sessionStatsHost, statsChildren);
    renderAssetRows();
  }

  function renderAssetRows() {
    if (!assetRowsHost) {
      return;
    }
    const rows = latest?.session?.asset_rows || [];
    const filtered = filterFarmAssetRows(rows, assetFilter, ASSET_ROW_LIMIT);
    if (assetSummaryText) {
      assetSummaryText.textContent = filtered.totalMatched > ASSET_ROW_LIMIT
        ? `物品明细：共 ${filtered.totalMatched} 项匹配（仅显示前 ${ASSET_ROW_LIMIT} 项，可用上方筛选缩小范围）`
        : `物品明细：共 ${filtered.totalMatched} 项变化/新增`;
    }
    if (filtered.rows.length === 0) {
      replace(assetRowsHost, el("p", { class: "muted", text: assetFilter.trim() ? "没有匹配筛选条件的物品。" : "暂无新增或数量变化的物品。" }));
      return;
    }
    replace(assetRowsHost, el("div", { class: "farm-table-wrap" },
      el("table", { class: "table" },
        el("thead", {}, el("tr", {},
          el("th", { text: "物品" }),
          el("th", { text: "资源名" }),
          el("th", { text: "口径" }),
          el("th", { text: "累计新增/净新增" }),
          el("th", { text: "持有/当前" }))),
        el("tbody", {}, filtered.rows.map((r) => {
          const raritySpan = el("span", { text: r.rarity_label || r.rarity || "" });
          if (isSafeHexColor(r.rarity_color)) {
            raritySpan.style.color = r.rarity_color;
          }
          return el("tr", {},
            el("td", { class: "farm-item-cell" },
              makeIconNode(r.icon_asset, r.item_name),
              el("div", {},
                el("div", { text: `${r.item_name || r.asset}${r.is_minion ? "（仆从）" : ""}` }),
                el("div", { class: "farm-small" }, raritySpan))),
            el("td", {}, el("code", { text: r.asset })),
            el("td", { text: r.mode === "uid" ? "实例 ID 去重" : "全容器净留存" }),
            el("td", { text: `+${formatGroupedInt(r.gained)}` }),
            el("td", { text: formatGroupedInt(r.held_or_current) }));
        })))));
  }

  function renderCalibration() {
    if (!calibrationHost) {
      return;
    }
    const c = latest?.calibration || {};
    replace(calibrationHost,
      el("span", { class: "muted farm-small", text:
        `已校准 ${c.calibrated_maps ?? 0} 张地图 / 累计 ${c.total_samples ?? 0} 个有效通关样本（存于 ${c.file_name || "runtime/map_efficiency.json"}，仅本机）` }),
      button("清空实测耗时校准", resetCalibration, { disabled: actionBusy }));
  }

  function renderMaps() {
    if (!mapListHost || !mapMetaHost) {
      return;
    }
    if (expandBtn) {
      expandBtn.textContent = expandAllMaps ? "收起为前 60 张" : "展开全部地图";
    }
    if (!latest || !ctx.connected()) {
      replace(mapMetaHost, el("span", { class: "muted farm-small", text: "连接游戏后显示地图推荐。" }));
      replace(mapListHost);
      return;
    }
    const all = Array.isArray(latest.maps) ? latest.maps : [];
    const q = mapFilter.trim().toLowerCase();
    const filtered = q
      ? all.filter((m) => String(m.map_key || "").toLowerCase().includes(q) || String(m.name || "").toLowerCase().includes(q))
      : all;
    const shown = expandAllMaps ? filtered : filtered.slice(0, DEFAULT_MAP_LIMIT);
    const p = latest.params || {};
    const summ = latest.summary || {};
    replace(mapMetaHost, el("span", { class: "muted farm-small", text:
      `地图共 ${summ.total_maps ?? all.length} 张，可刷 ${summ.eligible_maps ?? 0} 张；当前筛选后 ${filtered.length} 张，显示 ${shown.length} 张。` }));

    if (shown.length === 0) {
      replace(mapListHost, el("p", { class: "muted", text: q ? "没有匹配的地图。" : "当前没有可推荐的地图（可勾选“显示不可刷地图”查看原因）。" }));
      return;
    }
    const cards = shown.map((m, index) => {
      const primary = farmPrimaryMetric(m, p);
      const basis = m.xp_basis || "level_formula";
      const tone = xpBasisTone(basis);
      const dur = m.duration || {};
      const durBadge = dur.calibrated
        ? `实测校准（${dur.sample_count ?? 0} 个样本，中位 ${formatDurationMs(dur.median_duration_ms)}）`
        : `未校准（默认 ${formatDurationMs(dur.effective_duration_ms)}）`;

      const headBadges = [
        el("span", { class: "badge", text: `#${index + 1}` }),
        el("span", { class: `badge farm-badge-${tone}`, text: xpBasisLabel(basis) }),
        m.is_mythic_map ? el("span", { class: "badge farm-badge-warn", text: `神话 T${m.mythic_tier ?? 0}` }) : null,
        el("span", { class: `badge ${dur.calibrated ? "farm-badge-ok" : ""}`, text: durBadge }),
        m.eligible ? el("span", { class: "badge farm-badge-ok", text: "可刷" }) : el("span", { class: "badge farm-badge-bad", text: "当前不可刷" }),
      ];

      const reqs = Array.isArray(m.requirements) ? m.requirements : [];
      const body = [];
      if (m.ineligible_reasons && m.ineligible_reasons.length > 0) {
        body.push(el("ul", { class: "farm-reasons" },
          m.ineligible_reasons.map((r) => el("li", { class: "farm-bad-text", text: String(r) }))));
      }
      if (reqs.length > 0) {
        body.push(el("div", { class: "farm-reqs" },
          reqs.map((r) => el("span", {
            class: `badge ${r.sufficient ? "farm-badge-ok" : "farm-badge-bad"}`,
            text: `${r.item_name || r.item_asset || "材料"} ${formatGroupedInt(r.owned)}/${formatGroupedInt(r.required)}`,
          }))));
      }
      if (Array.isArray(m.notes) && m.notes.length > 0) {
        for (const note of m.notes) {
          body.push(el("p", { class: "muted farm-small farm-note", text: String(note) }));
        }
      }

      return el("div", { class: `card farm-map-card ${m.eligible ? "" : "farm-map-ineligible"}` },
        el("div", { class: "farm-map-head" },
          el("div", {},
            el("div", { class: "farm-map-title", text: m.name || m.map_key || "未知地图" }),
            el("div", { class: "muted farm-small" },
              el("code", { text: m.map_key || "" }),
              ` · ${m.map_type || "—"} · 怪物等级 ${m.enemy_min_level ?? "?"}–${m.enemy_max_level ?? "?"}`)),
          el("div", { class: "farm-map-primary" },
            el("div", { class: "farm-map-primary-num", text: primary.text }),
            el("div", { class: "muted farm-small", text: primary.unit }))),
        el("div", { class: "farm-badges" }, headBadges),
        el("div", { class: "farm-small farm-map-sub", text:
          `单局经验 ${formatGroupedInt(m.xp_per_run)}（${m.xp_basis_label || ""}） · 每小时经验 ${formatCompactInt(m.xp_per_hour)} · 有效单局耗时 ${formatDurationMs(dur.effective_duration_ms)} · 每小时完整局数 ${formatRate(m.runs_per_hour)}` }),
        el("div", { class: "farm-small muted", text:
          m.gold_basis === "planned"
            ? `单局金币 ${formatGroupedInt(m.gold_per_run)} · 每小时金币 ${formatCompactInt(m.gold_per_hour)}`
            : "金币以实测入账为准（非当前活跃局暂无计划金币数据，未计入有效收益）" }),
        ...body);
    });
    replace(mapListHost, cards);
  }

  function renderContent() {
    renderNotice();
    renderPlayer();
    renderSession();
    renderCalibration();
    renderMaps();
  }

  function scheduleParamRefresh() {
    const check = validatedQuery();
    if (controlsErrorHost) {
      controlsErrorHost.hidden = !check.error;
      controlsErrorHost.textContent = check.error || "";
    }
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer);
    }
    debounceTimer = setTimeout(() => {
      debounceTimer = null;
      tick();
    }, INPUT_DEBOUNCE_MS);
  }

  async function tick() {
    if (timer === null || inFlight || document.hidden) {
      return;
    }
    if (!ctx.connected()) {
      latest = null;
      errorText = null;
      renderContent();
      return;
    }
    const check = validatedQuery();
    if (check.error) {
      if (controlsErrorHost) {
        controlsErrorHost.hidden = false;
        controlsErrorHost.textContent = check.error;
      }
      return;
    }
    if (controlsErrorHost) {
      controlsErrorHost.hidden = true;
      controlsErrorHost.textContent = "";
    }

    inFlight = true;
    const gen = generation;
    try {
      const data = await apiGet(`/farm/overview${farmOverviewQuery(check.query)}`);
      if (gen === generation && timer !== null) {
        latest = data;
        errorText = null;
        renderContent();
      }
    } catch (err) {
      if (gen !== generation || timer === null) {
        return;
      }
      if (err instanceof ApiError && err.info?.status === 409 && !ctx.connected()) {
        latest = null;
        errorText = null;
      } else {
        errorText = `读取刷图统计失败：${err?.info?.message || err?.message || "未知错误"}`;
      }
      renderNotice();
    } finally {
      if (gen === generation) {
        inFlight = false;
      }
    }
  }

  function clearTimers() {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
  }

  ctx.onChange?.((topic) => {
    if (topic === "state" && timer !== null && !ctx.connected()) {
      latest = null;
      errorText = null;
      renderContent();
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && timer !== null) {
      tick();
    }
  });

  function show() {
    clearTimers();
    generation += 1;
    inFlight = false;
    actionBusy = false;
    latest = null;
    errorText = null;
    assetFilter = "";
    mapFilter = "";
    expandAllMaps = false;

    noticeHost = el("div", { class: "farm-notice-host", attrs: { "aria-live": "polite" } });
    playerHost = el("div", { class: "farm-player-host" });
    sessionHeaderHost = el("div", { class: "farm-session-header-host" });
    sessionStatsHost = el("div", { class: "farm-session-stats-host" });

    const assetFilterInput = el("input", {
      attrs: { type: "search", placeholder: "按物品名称或资源名筛选明细…" },
      on: { input: (e) => { assetFilter = e.target.value; renderAssetRows(); } },
    });
    assetSummaryText = el("summary", { class: "farm-details-summary", text: "物品明细：暂无" });
    assetRowsHost = el("div", { class: "farm-asset-rows-host" });
    const details = el("details", { class: "farm-asset-details" }, assetSummaryText, assetRowsHost);

    calibrationHost = el("div", { class: "farm-calibration-bar" });
    mapMetaHost = el("span", { class: "farm-map-meta" });
    expandBtn = button("展开全部地图", () => {
      expandAllMaps = !expandAllMaps;
      renderMaps();
    }, { kind: "ghost" });
    const mapFilterInput = el("input", {
      attrs: { type: "search", placeholder: "搜索地图名或资产键…" },
      on: { input: (e) => { mapFilter = e.target.value; renderMaps(); } },
    });
    mapListHost = el("div", { class: "farm-map-list-host" });

    replace(root,
      el("div", { class: "banner banner-warn", text: BANNER_TEXT }),
      noticeHost,
      playerHost,
      el("section", { class: "card farm-session-card" },
        el("h2", { text: "累计掉落统计" }),
        sessionHeaderHost,
        sessionStatsHost,
        el("div", { class: "farm-asset-filter" }, assetFilterInput),
        details),
      el("section", { class: "card farm-recommend-card" },
        el("h2", { text: "刷图推荐" }),
        buildControlsHost(),
        calibrationHost,
        el("div", { class: "farm-map-toolbar" }, mapFilterInput, mapMetaHost, expandBtn),
        mapListHost));

    renderContent();
    tick();
    timer = setInterval(tick, REFRESH_INTERVAL_MS);
  }

  function hide() {
    clearTimers();
    inFlight = false;
    actionBusy = false;
    generation += 1;
    latest = null;
    errorText = null;
    noticeHost = null;
    playerHost = null;
    sessionHeaderHost = null;
    sessionStatsHost = null;
    assetSummaryText = null;
    assetRowsHost = null;
    calibrationHost = null;
    mapMetaHost = null;
    mapListHost = null;
    expandBtn = null;
    controlsErrorHost = null;
    replace(root);
  }

  return { show, hide };
}
