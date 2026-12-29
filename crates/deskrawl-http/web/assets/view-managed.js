// 托管页（M8）：状态与控制、设置、只读预览、最近的轮次回执。
// 托管只锁定要保留的物品；批量按钮始终由用户在游戏中亲自按下。

import { ensureDragReady, ensureQuickConsent } from "./consent.js";
import { button, confirmDialog, el, field, replace, select } from "./dom.js";
import { formatTime } from "./logic.js";
import { MANAGED_PRESETS } from "./presets.js";
import { mapLabel } from "./quick.js";
import {
  AWAIT_TIMEOUT_MAX,
  AWAIT_TIMEOUT_MIN,
  BULK_ACTIONS,
  MAX_CYCLES,
  MAX_TIME_BUDGET,
  awaitRemainingMinutes,
  deepRiskySettings,
  executorStatusText,
  itemText,
  managedActions,
  managedStatusText,
  manualReasonText,
  previewLines,
  roundReceiptTitle,
  settingsFromInputs,
  stateLines,
} from "./managed.js";

export function createManaged(ctx, root) {
  const { store, api } = ctx;
  let view = null;
  let loading = false;
  let timer = null;
  let knownMaps = [];
  let mapsPid = null;

  const mapDatalist = el("datalist", { id: "managed-map-options" });
  const diffDatalist = el("datalist", { id: "managed-diff-options" });
  const presetsCard = el("section", { class: "card preset-card", attrs: { "aria-label": "存仓方式" } });
  const statusCard = el("section", { class: "card", attrs: { "aria-label": "托管状态", "aria-live": "polite" } });
  const settingsCard = el("section", { class: "card", attrs: { "aria-label": "托管设置" } });
  const previewCard = el("section", { class: "card", attrs: { "aria-label": "只读预览" } });
  const roundsCard = el("section", { class: "card", attrs: { "aria-label": "最近的轮次" } });
  replace(
    root,
    mapDatalist,
    diffDatalist,
    el(
      "p",
      { class: "banner" },
      el("span", {
        text: "日常挂机推荐直接用「一键挂机」；本页用于配置双图轮刷、世界首领、神话裂隙、观星、自动重连等进阶策略。",
      }),
    ),
    presetsCard,
    el("div", { class: "two-col-grid" }, statusCard, settingsCard, previewCard, roundsCard),
  );

  function syncChoiceDatalists() {
    replace(
      mapDatalist,
      ...knownMaps.map((m) => el("option", { value: m.map_key, text: mapLabel(m) })),
    );
    const diffs =
      store.catalog?.enums?.world_difficulty ??
      store.catalog?.enums?.WorldDifficulty ??
      store.catalog?.enums?.difficulty ??
      [];
    replace(
      diffDatalist,
      ...diffs.map((d) => el("option", { value: d.name, text: d.label ? `${d.label} (${d.name})` : d.name })),
    );
  }

  async function applyPreset(node, preset) {
    if (!view) return;
    const baseSettings = view.state?.pending_settings ?? view.settings;
    const mergedDeep = { ...(baseSettings.deep ?? {}), ...(preset.settings.deep ?? {}) };
    const nextSettings = {
      ...baseSettings,
      ...preset.settings,
      deep: mergedDeep,
    };
    let confirmRisk = false;
    if (preset.risky) {
      const ok = await ensureQuickConsent({
        actionName: `应用托管预设「${preset.title}」`,
        details: [preset.description],
      });
      if (!ok) return;
      confirmRisk = true;
    }
    const body = confirmRisk ? { settings: nextSettings, confirm_risk: true } : { settings: nextSettings };
    const saved = await ctx.run(node, () => api.post("/managed", body));
    if (saved) {
      view = saved;
      render();
    }
  }

  function renderPresets() {
    if (!view) {
      replace(presetsCard);
      return;
    }
    const actions = managedActions(view.state);
    const editable = actions.canEdit && !actions.hotReload && view.state?.status !== "paused";
    const cur = view.state?.pending_settings ?? view.settings;
    const cards = MANAGED_PRESETS.map((preset) => {
      if (preset.settings.deep.enabled && !cur.deep?.primary_map_id && !cur.deep?.enabled) {
        return el("div", { class: "preset-item" },
          el("strong", { text: "自动刷图（进阶）" }),
          el("p", { class: "muted small", text: "需要先在高级设置里指定关卡。只想存装备，可以跳过这一步。" }),
          button("查看刷图设置", () => {
            for (const fold of settingsCard.querySelectorAll(".advanced-fold, .deep-details")) fold.open = true;
            settingsCard.querySelector(".deep-details summary")?.focus();
          }));
      }
      const active =
        cur.action === preset.settings.action &&
        Boolean(cur.auto_execute) === Boolean(preset.settings.auto_execute) &&
        Object.entries(preset.settings.deep).every(([key, value]) => cur.deep?.[key] === value);
      return el(
        "div",
        { class: ["preset-item", active && "is-active"] },
        el(
          "div",
          { class: "preset-item-head" },
          el("strong", { text: preset.title }),
          el("span", { class: active ? "badge-pill badge-pill-ok" : "badge", text: active ? "当前" : preset.badge }),
        ),
        el("p", { class: "muted small", text: preset.description }),
        button(active ? "当前已选" : "选择此方案", (e) => applyPreset(e.currentTarget, preset), {
          kind: active ? "ghost" : "primary",
          disabled: !editable || active,
        }),
      );
    });
    replace(
      presetsCard,
      el(
        "div",
        { class: "template-head" },
        el("h2", { text: "回城后怎么处理装备？" }),
        el("span", { class: "muted small", text: "第一次建议选「安全存仓」" }),
      ),
      el("div", { class: "preset-grid" }, ...cards),
    );
  }

  async function load() {
    if (loading) return;
    loading = true;
    try {
      view = await api.get("/managed");
      const pid = store.state?.game?.pid ?? null;
      if (ctx.connected() && (mapsPid !== pid || knownMaps.length === 0)) {
        mapsPid = pid;
        try {
          const ov = await api.get("/farm/overview");
          knownMaps = Array.isArray(ov?.maps) ? ov.maps : [];
        } catch {
          // 读取地图候选失败时不阻断页面。
        }
      }
      syncChoiceDatalists();
      render();
    } catch (err) {
      ctx.reportError(err, "读取托管状态失败：");
    } finally {
      loading = false;
    }
  }

  async function command(node, path, body = {}) {
    const result = await ctx.run(node, async () => {
      if (path === "run") {
        await ensureDragReady(api);
      }
      return api.post(`/managed/${path}`, body);
    });
    if (result) {
      view = result;
      render();
    }
  }

  function renderStatus() {
    const state = view.state;
    const actions = managedActions(state);
    const remaining = awaitRemainingMinutes(state, view.settings, Date.now());
    const rollback = button(
      "停止并回滚本轮",
      async (e) => {
        const node = e.currentTarget;
        const ok = await confirmDialog({
          title: "停止并回滚本轮",
          body: [`解锁本轮托管锁定的 ${state.round?.locked?.length ?? 0} 件物品，然后停止。只解锁托管加的锁，不动你自己加的锁。`],
          confirmText: "回滚并停止",
          danger: true,
        });
        if (ok) await command(node, "stop", { rollback: true });
      },
      { kind: "danger-ghost", disabled: !actions.canRollback },
    );
    const manualText = manualReasonText(state.manual);
    const execText = executorStatusText(view.executor_status);
    const execAvailable = view.executor_status?.status === "available";
    const dragConfirmed = Boolean(view.drag_confirmed);
    const checkGame = view.receipts?.some((r) => r?.check_game) || state.stop === "executor_unknown";
    const dragButton = button(
      dragConfirmed ? "撤销拖拽确认" : "确认未在拖拽物品",
      (e) => command(e.currentTarget, "drag-confirm", { confirmed: !dragConfirmed }),
      { kind: dragConfirmed ? "ghost" : "primary" },
    );
    const probeButton = button(
      "连接自检（预演）",
      async (e) => {
        const res = await ctx.run(e.currentTarget, () =>
          api.post("/managed/executor", {
            action: view.settings.action,
            rarity: view.settings.salvage_rarity ?? null,
            mode: "dry_run",
          }),
        );
        if (res) {
          const detail = res.result?.detail ?? res.result?.outcome ?? "完成";
          await confirmDialog({
            title: "执行器自检结果",
            body: [`结果：${res.result?.outcome ?? "未知"}`, detail, `回执：${res.result?.receipt ?? "无"}`],
            confirmText: "知道了",
          });
        }
      },
      { kind: "ghost", disabled: !ctx.connected() },
    );
    replace(
      statusCard,
      el("h2", { text: "托管状态" }),
      el(
        "p",
        {},
        el("span", { class: "status-pill", data: { status: state.status }, text: managedStatusText(state.status) }),
      ),
      checkGame
        ? el("p", {
            class: "banner banner-error small",
            text: "注意：上次自动执行结果未知，请立即在游戏中检查背包与仓库，确认后再重置。",
          })
        : null,
      view.step ? el("p", { class: "managed-step", text: view.step }) : null,
      remaining !== null ? el("p", { class: "muted small", text: `${remaining} 分钟内没有变化将自动暂停` }) : null,
      manualText ? el("p", { class: "muted small", text: `本次未自动执行原因：${manualText}` }) : null,
      el(
        "p",
        { class: execAvailable ? "small" : "muted small", text: `执行器状态：${execText}` },
      ),
      view.bulk_applied_before
        ? null
        : el("p", {
            class: "muted small",
            text: "本数据目录首次自动执行成功前只允许“全部存入”，分解与出售保持人工步骤。",
          }),
      ...stateLines(state).map((text) => el("p", { class: "muted small", text })),
      ...deepSummaryLines(view.settings?.deep, state.deep).map((text) => el("p", { class: "muted small", text })),
      state.status === "stopped" && state.stop === "returned_to_town"
        ? el("p", { class: "banner banner-warn small", text: "已完成回城整理后停止。重置后可再次开始。" })
        : null,
      el(
        "div",
        { class: "button-row" },
        button(actions.runLabel, (e) => command(e.currentTarget, "run"), {
          kind: "primary",
          disabled: !actions.canRun || !ctx.connected(),
        }),
        button("暂停", (e) => command(e.currentTarget, "pause"), { disabled: !actions.canPause }),
        button("停止", (e) => command(e.currentTarget, "stop", { rollback: false }), { disabled: !actions.canStop }),
        button(
          "回城整理后停止",
          async (e) => {
            const ok = await confirmDialog({
              title: "回城整理后停止",
              body: ["将请求角色回城并完成一次城镇整理（拾取/收取/已开启的整理项）后停止，不再进入下一张地图。"],
              confirmText: "回城整理后停止",
            });
            if (ok) await command(e.currentTarget, "return-stop");
          },
          {
            kind: "ghost",
            disabled: !view.settings?.deep?.enabled || state.status === "stopped" || state.status === "rolling_back",
          },
        ),
        rollback,
        button("重置", (e) => command(e.currentTarget, "reset"), { kind: "ghost", disabled: !actions.canReset }),
      ),
      el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "自检与高级状态" }),
        el("div", { class: "button-row" }, probeButton, dragButton),
        el(
          "p",
          { class: execAvailable ? "small" : "muted small", text: `执行器状态：${execText}` },
        ),
        view.bulk_applied_before
          ? null
          : el("p", {
              class: "muted small",
              text: "首次自动执行成功前只允许“全部存入”，完成一轮后即可自动出售与分解。",
            }),
      ),
      ctx.connected() ? null : el("p", { class: "muted small", text: "连接游戏后才能开始托管。" }),
    );
  }

  function renderSettings() {
    const actions = managedActions(view.state);
    const settings = view.state?.pending_settings ?? view.settings;
    const editable = actions.canEdit;
    const hotReload = actions.hotReload;
    const pendingBanner = view.settings_pending || view.replan_pending || view.state?.pending_settings || view.state?.pending_replan;
    const rarities = store.catalog?.enums?.rarity ?? [];
    const action = select(BULK_ACTIONS, settings.action, () => syncRarity());
    const rarityOptions = rarities.map((r) => ({ value: r.name, label: r.label || r.name }));
    if (settings.salvage_rarity && !rarityOptions.some((o) => o.value === settings.salvage_rarity)) {
      rarityOptions.push({ value: settings.salvage_rarity, label: settings.salvage_rarity });
    }
    const rarity = select([{ value: "", label: "选择品质" }, ...rarityOptions], settings.salvage_rarity ?? "");
    const rarityField = field("分解的品质", rarity, "全部分解只作用于该品质的装备");
    const timeout = el("input", {
      type: "number",
      min: AWAIT_TIMEOUT_MIN,
      max: AWAIT_TIMEOUT_MAX,
      step: 1,
      value: settings.await_timeout_minutes,
    });
    const cycles = el("input", { type: "number", min: 0, max: MAX_CYCLES, step: 1, value: settings.max_cycles });
    const budget = el("input", { type: "number", min: 0, max: MAX_TIME_BUDGET, step: 1, value: settings.time_budget_minutes });
    const autoExec = el("input", { type: "checkbox" });
    autoExec.checked = Boolean(settings.auto_execute);
    const errors = el("div", { attrs: { "aria-live": "polite" } });
    const submitBtn = el("button", { type: "submit", class: "btn btn-primary", text: "保存设置", disabled: !editable });
    const deepPanel = buildDeepPanel(settings.deep ?? {}, editable, (reconnectMissing) => {
      submitBtn.disabled = !editable || reconnectMissing;
    });
    function syncRarity() {
      // `.field` 的 display 会覆盖 hidden 属性。
      rarityField.style.display = action.value === "salvage" ? "" : "none";
    }
    syncRarity();
    deepPanel.syncSubmit();
    const form = el(
      "form",
      {
        on: {
          submit: async (e) => {
            e.preventDefault();
            const result = settingsFromInputs({
              action: action.value,
              rarity: rarity.value,
              auto_execute: autoExec.checked,
              timeout: timeout.value,
              cycles: cycles.value,
              budget: budget.value,
              deep: deepPanel.readRaw(),
            });
            replace(errors, ...result.errors.map((text) => el("p", { class: "banner banner-warn small", text })));
            if (result.errors.length) return;
            const enablingAuto = !settings.auto_execute && result.settings.auto_execute;
            const deepRisky = deepRiskySettings(result.settings);
            let confirmRisk = false;
            if (enablingAuto || deepRisky) {
              const ok = await ensureQuickConsent({
                actionName: deepRisky ? "保存并开启高级自动挂机策略" : "开启自动执行批量清包",
                details: [
                  result.settings.deep?.auto_reconnect
                    ? `已开启自动重连：角色模式 ${result.settings.deep.reconnect_mode}，槽位 ${result.settings.deep.reconnect_slot_index}。`
                    : "",
                ],
              });
              if (!ok) {
                if (enablingAuto) autoExec.checked = false;
                return;
              }
              confirmRisk = true;
            }
            const body = confirmRisk
              ? { settings: result.settings, confirm_risk: true }
              : { settings: result.settings };
            const saved = await ctx.run(e.submitter, () => api.post("/managed", body));
            if (saved) {
              view = saved;
              render();
            }
          },
        },
      },
      field("批量操作", action, "回城后要执行或提示的批量按钮"),
      rarityField,
      field("自动执行批量动作", autoExec, "默认关闭。开启前会弹出风险确认；在线角色还需在设置开启在线写入"),
      el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "自定义参数与深度选项" }),
        field("等待超时（分钟）", timeout, "提示按按钮后，超过这段时间背包没有变化就暂停"),
        field("最多轮数", cycles, "0 表示不限"),
        field("运行时间上限（分钟）", budget, "0 表示不限"),
        deepPanel.details,
      ),
      errors,
      submitBtn,
      hotReload
        ? el("p", { class: "muted small", text: "运行中修改将立即落盘，待当前动作核验完成后自动切换并保留轮次与统计。" })
        : null,
    );
    for (const control of [action, rarity, autoExec, timeout, cycles, budget]) {
      control.disabled = !editable;
    }
    replace(
      settingsCard,
      el("h2", { text: "设置" }),
      pendingBanner
        ? el("p", { class: "banner banner-warn small", text: "新配置已保存，待当前动作核验后生效（不打断在途动作，保留轮次与统计）。" })
        : null,
      view.document_status !== "ok"
        ? el("p", { class: "banner banner-warn small", text: "托管设置文件无法读取，正在使用默认值；保存设置会先备份原文件再覆盖。" })
        : null,
      form,
      el(
        "p",
        { class: "muted small", text: `每轮最多锁定 ${view.limits.max_locks_per_round} 件；本数据目录第一次锁定只锁 1 件，确认无误后再继续。` },
      ),
    );
  }

  function renderPreview() {
    const preview = view.preview;
    const plan = preview?.plan;
    replace(
      previewCard,
      el("h2", { text: "只读预览" }),
      el("p", { class: "muted small", text: "按当前设置与规则读取一次背包生成的计划，不写入游戏。" }),
      ...previewLines(preview).map((line) =>
        el("p", { class: line.kind === "info" ? "" : `banner banner-${line.kind === "error" ? "error" : "warn"} small`, text: line.text }),
      ),
      plan?.locks?.length
        ? el(
            "div",
            {},
            el("h3", {
              text: `将锁定（${plan.locks.length}${plan.hard_protected_count ? `，含硬保护 ${plan.hard_protected_count}` : ""}）`,
            }),
            el(
              "ul",
              { class: "preview-list" },
              ...plan.locks.map((step) => {
                const tag = step.hard_protected
                  ? `（硬保护：${step.protection_reason || "高阶/不完整"}）`
                  : step.unknown
                    ? "（判定未知，按保留处理）"
                    : "（规则命中）";
                return el("li", { text: `${itemText(step.item)}${tag}` });
              }),
            ),
          )
        : null,
      plan?.affected?.length
        ? el(
            "details",
            {},
            el("summary", { text: `预计处理至多 ${plan.affected.length} 件（按“${plan.button}”后）` }),
            el("ul", { class: "preview-list" }, ...plan.affected.map((item) => el("li", { text: itemText(item) }))),
          )
        : null,
      el("div", { class: "button-row" }, button("刷新预览", (e) => ctx.run(e.currentTarget, load), { iconName: "refresh" })),
    );
  }

  function renderRounds() {
    const receipts = view.receipts ?? [];
    replace(
      roundsCard,
      el("h2", { text: "最近的轮次" }),
      receipts.length
        ? el(
            "ul",
            { class: "preview-list" },
            ...receipts.map((receipt) =>
              el(
                "li",
                { data: { critical: receipt.critical ? "true" : null } },
                el("span", { text: roundReceiptTitle(receipt) }),
                el("span", { class: "muted small", text: ` ${formatTime(receipt.written_at)}` }),
              ),
            ),
          )
        : el("p", { class: "muted", text: "还没有轮次回执。" }),
      el("p", { class: "muted small", text: "每次锁定的写入回执在“回执”页；轮次回执保存在同一目录，文件名以 managed- 开头。" }),
    );
  }

  function render() {
    if (!view) {
      replace(statusCard, el("p", { class: "muted", text: "正在读取托管状态……" }));
      return;
    }
    renderPresets();
    renderStatus();
    if (!settingsCard.contains(document.activeElement)) {
      renderSettings();
    }
    renderPreview();
    renderRounds();
  }

  function schedule() {
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (!root.hidden) load();
    }, 300);
  }

  ctx.onChange((change) => {
    if (root.hidden) return;
    if (change === "managed" || change === "catalog") {
      schedule();
    } else if (change === "state" && view && !ctx.connected() && view.preview?.available) {
      schedule();
    }
  });
  render();
  return { show: load };
}

// 深度托管只读进度摘要（供状态卡展示当前地图、目标难度、神话层数、本图死亡与重连计数）。
export function deepSummaryLines(deepSettings, deepState) {
  if (!deepSettings?.enabled || !deepState) return [];
  const lines = [
    `深度托管进度：当前地图 ${deepState.current_map_id || "未指定"}；目标难度 ${
      deepState.diff_target_diff ?? deepSettings.target_difficulty ?? "默认"
    }；神话目标层数 ${deepState.mythic_target_tier ?? deepSettings.mythic_start_tier ?? 1}`,
    `本图死亡次数 ${deepState.deaths_in_map ?? 0}；重连尝试次数 ${deepState.reconnect_attempts ?? 0}；本轮稳定计数 ${
      deepState.stable_count ?? 0
    }`,
  ];
  if (deepState.dispo_buckets?.length) {
    lines.push(`品质桶进度：${Math.min((deepState.dispo_index ?? 0) + 1, deepState.dispo_buckets.length)}/${deepState.dispo_buckets.length}`);
  }
  if (deepState.pending_after_diff_map) {
    lines.push(`切难度后待进地图：${deepState.pending_after_diff_map}`);
  }
  if (deepState.stop_after_town_intent) {
    lines.push("已记录回城整理后停止意图：本次回城整理完成后停止。");
  }
  return lines;
}

// “自动刷图与高级操作”折叠设置分区：所有原生控件默认安全值，自动项均默认关闭。
function buildDeepPanel(initial, editable, onSubmitDisabledChange) {
  const d = initial ?? {};
  const eq = d.equip_upgrade ?? {};
  const dp = d.disposition ?? {};
  const checkbox = (val) => {
    const node = el("input", { type: "checkbox" });
    node.checked = Boolean(val);
    return node;
  };
  const num = (val, min, max, step = 1) =>
    el("input", { type: "number", min, max, step, value: val === null || val === undefined ? "" : String(val) });
  const text = (val, placeholder = "", listId = null) =>
    el("input", { type: "text", value: val ?? "", placeholder, attrs: listId ? { list: listId } : {} });
  const sel = (options, value, onChange) => select(options, String(value ?? ""), onChange);

  const enabled = checkbox(d.enabled);
  const strategy = sel(
    [
      { value: "single_map", label: "单图重刷" },
      { value: "dual_map", label: "双图轮刷" },
      { value: "push_map", label: "自动推图" },
      { value: "cross_difficulty", label: "跨难度推进" },
    ],
    d.strategy ?? "single_map",
  );
  const primaryMap = text(d.primary_map_id, "点此下拉选择地图，或输入名称", "managed-map-options");
  const secondaryMap = text(d.secondary_map_id, "双图轮刷时选择第二张图", "managed-map-options");
  const targetDiff = text(d.target_difficulty, "留空不封顶；可下拉选择难度", "managed-diff-options");
  const runsPerDiff = num(d.runs_per_difficulty ?? 1, 1, 1000);
  const priority = sel(
    [
      { value: "none", label: "无优先（只按基础策略）" },
      { value: "world_boss_first", label: "世界首领优先" },
      { value: "mythic_first", label: "神话裂隙优先" },
    ],
    d.priority ?? "none",
  );
  const wbMap = text(d.world_boss_map_id, "留空自动选首个世界首领图", "managed-map-options");
  const wbDifficulty = text(d.world_boss_difficulty ?? "", "留空不切换；可下拉选择难度", "managed-diff-options");
  const myMap = text(d.mythic_map_id, "留空自动选首个神话图", "managed-map-options");
  const mythicStart = num(d.mythic_start_tier ?? 1, 1, 100);
  const mythicMax = num(d.mythic_max_tier ?? 1, 1, 100);
  const mythicTownEvery = num(d.mythic_town_every_runs ?? 5, 0, 1000);

  const deathPolicy = sel(
    [
      { value: "revive_in_place", label: "尽量原地复活" },
      { value: "retreat_town", label: "一律回城恢复" },
      { value: "revive_then_town", label: "先原地复活，超限回城（默认）" },
    ],
    d.death_policy ?? "revive_then_town",
  );
  const maxDeaths = num(d.max_deaths_per_map ?? 3, 1, 20);
  const mapTimeout = num(d.map_timeout_minutes ?? 15, 0, 720);
  const waveStall = num(d.wave_stall_seconds ?? 180, 0, 3600);
  const returnTimeout = num(d.return_town_timeout_seconds ?? 30, 5, 300);
  const stabilizeSamples = num(d.stabilize_samples ?? 2, 2, 5);

  const fullBag = select([
    { value: "ignore", label: "正常结算后整理" },
    { value: "pause", label: "暂停并等我处理" },
    { value: "return_town", label: "提前回城，按当前方案处理" },
  ], d.full_bag ?? "ignore");
  const pickupGround = checkbox(d.pickup_ground ?? true);
  const pickupInField = checkbox(d.pickup_in_field);
  const fieldThreshold = num(d.field_pickup_threshold ?? 10, 1, 500);
  const fieldMaxRounds = num(d.field_pickup_max_rounds ?? 4, 1, 16);
  const carriageCollect = checkbox(d.carriage_collect ?? true);
  const observeStars = checkbox(d.observe_stars === true);
  const observeCategories = text(
    Array.isArray(d.observe_categories) ? d.observe_categories.join(", ") : "",
    "逗号分隔类别键；留空=全部（divine, black_mist, four_affix_legendary, rule_legendary, rune, gem, chest, legendary_rein, gold_bar）",
  );
  const observeMissAction = sel(
    [
      { value: "reenter_same", label: "回城后重进同一张图（默认）" },
      { value: "switch_map", label: "回城后改刷指定图" },
    ],
    d.observe_miss_action ?? "reenter_same",
  );
  const observeSwitchMap = text(d.observe_switch_map_id ?? "", "留空使用副地图；可下拉选择", "managed-map-options");

  const returnOnChests = num(d.return_on_full_chests ?? 0, 0, 200);
  const autoChests = checkbox(d.auto_open_chests);
  const maxChests = num(d.max_chests_per_trip ?? 20, 1, 200);
  const chestInterval = num(d.chest_interval_ms ?? 800, 200, 5000);
  const maxChestFailures = num(d.max_chest_failures ?? 5, 1, 50);

  const equipEnabled = checkbox(eq.enabled);
  const minPowerGain = num(eq.min_power_gain ?? 1, 0, 100000, "any");
  const skipSlots = text(Array.isArray(eq.skip_slots) ? eq.skip_slots.join(", ") : "", "逗号分隔部位常量名，可留空");
  const legendaryClasses = text(
    Array.isArray(eq.legendary_classes) ? eq.legendary_classes.join(", ") : "",
    "逗号分隔职业常量名，留空表示不限职业",
  );
  const requireCounted = checkbox(eq.require_counted_affixes ?? true);
  const slotPrefs = el("textarea", { rows: 2 });
  slotPrefs.value = JSON.stringify(eq.slot_prefs || {});

  const dispEnabled = checkbox(dp.enabled);
  const dispOpts = [
    { value: "keep", label: "保留（不处理）" },
    { value: "sell", label: "出售" },
    { value: "salvage", label: "分解" },
    { value: "deposit", label: "存入仓库" },
  ];
  const dispCommon = sel(dispOpts, dp.common ?? "keep");
  const dispUncommon = sel(dispOpts, dp.uncommon ?? "keep");
  const dispRare = sel(dispOpts, dp.rare ?? "keep");
  const dispLegendary = sel(dispOpts, dp.legendary ?? "keep");
  const dispDivine = sel(
    [
      { value: "keep", label: "保留（默认）" },
      { value: "deposit", label: "存入仓库" },
    ],
    dp.divine === "deposit" ? "deposit" : "keep",
  );
  const overflowPolicy = sel(
    [
      { value: "pause", label: "满仓暂停（默认）" },
      { value: "deposit_only", label: "只完成入库桶，出售/分解桶暂停" },
    ],
    dp.overflow_policy ?? "pause",
  );

  const stopAfterTown = checkbox(d.stop_after_return_town);
  const autoReconnect = checkbox(d.auto_reconnect);
  const reconnectMode = sel(
    [
      { value: "", label: "未指定（必须选择）" },
      { value: "Local", label: "Local（本地角色）" },
      { value: "Online", label: "Online（在线角色）" },
    ],
    d.reconnect_mode ?? "",
  );
  const reconnectSlot = num(d.reconnect_slot_index ?? "", 0, 15);
  const maxReconnectAttempts = num(d.max_reconnect_attempts ?? 5, 1, 20);
  const reconnectBaseDelay = num(d.reconnect_base_delay_seconds ?? 5, 5, 120);
  const reconnectRequiredHint = el("p", { class: "banner banner-warn small", text: "" });

  function reconnectMissing() {
    if (!autoReconnect.checked) return false;
    return reconnectMode.value === "" || reconnectSlot.value.trim() === "";
  }
  function syncReconnect() {
    const missing = reconnectMissing();
    reconnectRequiredHint.textContent = autoReconnect.checked
      ? missing
        ? "已开启自动重连：请必填角色模式（Local/Online）与角色槽位序号（0–15）后才能保存设置。"
        : "重连提示：需填写角色模式（Local/Online）与角色槽位序号（从 0 起），在线模式还需开启“允许在线角色写入”。"
      : "自动重连默认关闭。开启后需填写角色模式（Local/Online）与角色槽位序号（从 0 起），在线模式还需开启允许在线角色写入。";
    reconnectRequiredHint.className = missing ? "banner banner-warn small" : "hint";
    if (onSubmitDisabledChange) onSubmitDisabledChange(missing);
  }
  for (const node of [autoReconnect, reconnectMode, reconnectSlot]) {
    node.addEventListener("change", syncReconnect);
    node.addEventListener("input", syncReconnect);
  }

  const fieldset = el(
    "fieldset",
    { class: "deep-fieldset", disabled: !editable },
    field("开启自动刷图与高级操作", enabled, "默认关闭。关闭时托管流程与旧版完全一致；开启需填写对应策略地图 ID 并确认原生写入风险"),
    el(
      "div",
      { class: "deep-grid" },
      field("刷图策略", strategy),
      field("主地图 ID", primaryMap, "支持字母、数字、下划线、连字符（1–64 位）"),
      field("副地图 ID", secondaryMap, "双图轮刷策略必填，且不能与主地图相同"),
      field("封顶难度常量名", targetDiff),
      field("每难度局数", runsPerDiff),
      field("优先玩法", priority),
      field("世界首领地图 ID", wbMap),
      field("世界首领难度", wbDifficulty, "仅进入世界首领图前切到该难度；切换被拒会冷却回退基础策略"),
      field("神话地图 ID", myMap),
      field("神话起始层数", mythicStart),
      field("神话上限层数", mythicMax, "不能小于起始层数（1–100）"),
      field("神话几次后回城整理", mythicTownEvery, "0 表示不主动回城"),
    ),
    el("h4", { class: "deep-subtitle", text: "死亡与切场保护" }),
    el(
      "div",
      { class: "deep-grid" },
      field("死亡策略", deathPolicy),
      field("单图最大死亡恢复次数", maxDeaths),
      field("单图超时（分钟）", mapTimeout, "0 表示关闭单图超时回退"),
      field("波次停滞秒数", waveStall, "0 表示关闭，或填 30–3600"),
      field("回城/传送超时（秒）", returnTimeout),
      field("稳定采样数", stabilizeSamples, "相邻两次采样至少间隔 500ms"),
    ),
    el("h4", { class: "deep-subtitle", text: "拾取与马车" }),
    field("普通地图背包满时", fullBag),
    field("回城地面拾取", pickupGround),
    field("场中拾取（达到地面掉落阈值先原地拾取）", pickupInField),
    el(
      "div",
      { class: "deep-grid" },
      field("场中拾取阈值", fieldThreshold),
      field("单局场中拾取轮数上限", fieldMaxRounds),
    ),
    field("马车收取", carriageCollect, "只收取真实载货列表并用原生剪枝清理空引用，绝不清空或丢弃马车货物"),
    el("h4", { class: "deep-subtitle", text: "观星（高价值奖励判定）" }),
    field("启用观星", observeStars, "默认关闭。结算时与本局入图基线比较，若未新增高价值奖励则跳过本局（不计轮次）并回城重进/改刷；结算前会先拾取地面掉落"),
    field("高价值奖励类别（逗号分隔，留空=全部）", observeCategories),
    el(
      "div",
      { class: "deep-grid" },
      field("未命中处理", observeMissAction),
      field("改刷目标地图 ID", observeSwitchMap),
    ),
    el("h4", { class: "deep-subtitle", text: "自动开箱" }),
    field("背包宝箱满 N 回城开箱", returnOnChests, "0 关闭（默认）；1–200。需同时开启自动单步开箱，回城开箱后继续同一地图"),
    field("自动单步开箱", autoChests, "默认关闭。组件双层跳过锁定箱，宿主按冷却间隔逐步驱动，不绕过游戏冷却"),
    el(
      "div",
      { class: "deep-grid" },
      field("每次回城最多开箱数", maxChests),
      field("开箱间隔（毫秒）", chestInterval),
      field("开箱冷却失败上限", maxChestFailures),
    ),
    el("h4", { class: "deep-subtitle", text: "自动换装" }),
    field("启用自动换装", equipEnabled, "默认关闭。只换非神圣、未锁定且参考战力提升达门槛的装备；发生换装不完整立即暂停"),
    el(
      "div",
      { class: "deep-grid" },
      field("最小参考战力提升", minPowerGain),
      field("跳过部位", skipSlots),
      field("暗金可用职业白名单", legendaryClasses),
    ),
    field("要求词条全部可计分", requireCounted),
    field("按部位换装偏好（JSON）", slotPrefs, "例如 {\"Weapon\":{\"mode\":\"legendary_only\",\"legendary_base\":\"blade_a\",\"allow_transition\":true},\"Helm\":{\"mode\":\"skip\"}}；mode 为 unrestricted / legendary_only / skip"),
    el("h4", { class: "deep-subtitle", text: "未命中装备 5 档品质处置" }),
    field("启用按品质分桶处置", dispEnabled, "默认关闭（沿用上方“批量操作”）。仅处理未命中规则的品质桶，命中/未知规则与硬保护物品始终保留"),
    el(
      "div",
      { class: "deep-grid" },
      field("普通品质桶", dispCommon),
      field("高级品质桶", dispUncommon),
      field("稀有品质桶", dispRare),
      field("传说品质桶", dispLegendary),
      field("神圣品质桶", dispDivine, "神圣品质只允许保留或存入仓库，禁止出售/分解"),
      field("满仓策略", overflowPolicy),
    ),
    el(
      "div",
      { class: "button-row" },
      el("span", { class: "muted small", text: "快捷处置预设：" }),
      ...[
        {
          label: "普通/优秀出售，其余分解",
          values: ["sell", "sell", "salvage", "salvage"],
        },
        {
          label: "全部存入仓库",
          values: ["deposit", "deposit", "deposit", "deposit"],
        },
        { label: "全部保留", values: ["keep", "keep", "keep", "keep"] },
      ].map((preset) =>
        button(
          preset.label,
          () => {
            dispEnabled.checked = true;
            [dispCommon, dispUncommon, dispRare, dispLegendary].forEach((node, i) => {
              node.value = preset.values[i];
            });
          },
          { title: "仅填充上方控件，不自动保存；仍需点击保存设置" },
        ),
      ),
    ),
    field("每次回城整理后停止", stopAfterTown, "每刷完一局回到城镇整理一次即停止"),
    el("h4", { class: "deep-subtitle", text: "断线自动重连" }),
    field("开启断线自动重连", autoReconnect),
    reconnectRequiredHint,
    el(
      "div",
      { class: "deep-grid" },
      field("重连角色模式", reconnectMode, "精确为 Local 或 Online，区分大小写；必须与断线前角色模式一致"),
      field("重连角色槽位序号", reconnectSlot, "从 0 开始的角色槽位序号（0–15）；固定以 newCharacter=false 加载已有角色"),
      field("最大重连尝试次数", maxReconnectAttempts),
      field("重连基础退避秒数", reconnectBaseDelay, "失败后指数退避"),
    ),
  );

  return {
    details: el(
      "details",
      { class: "deep-details" },
      el("summary", { text: "自动刷图与高级操作" }),
      el(
        "p",
        { class: "muted small", text: "所有原生自动项（总开关、自动执行、自动换装、自动开箱、品质分桶、自动重连）默认关闭。每次真实写入前强制完整备份存档。" },
      ),
      fieldset,
    ),
    readRaw: () => ({
      enabled: enabled.checked,
      strategy: strategy.value,
      primary_map_id: primaryMap.value,
      secondary_map_id: secondaryMap.value,
      target_difficulty: targetDiff.value,
      runs_per_difficulty: runsPerDiff.value,
      priority: priority.value,
      world_boss_map_id: wbMap.value,
      world_boss_difficulty: wbDifficulty.value.trim() || null,
      mythic_map_id: myMap.value,
      mythic_start_tier: mythicStart.value,
      mythic_max_tier: mythicMax.value,
      mythic_town_every_runs: mythicTownEvery.value,
      death_policy: deathPolicy.value,
      max_deaths_per_map: maxDeaths.value,
      map_timeout_minutes: mapTimeout.value,
      wave_stall_seconds: waveStall.value,
      return_town_timeout_seconds: returnTimeout.value,
      stabilize_samples: stabilizeSamples.value,
      full_bag: fullBag.value,
      pickup_ground: pickupGround.checked,
      pickup_in_field: pickupInField.checked,
      field_pickup_threshold: fieldThreshold.value,
      field_pickup_max_rounds: fieldMaxRounds.value,
      carriage_collect: carriageCollect.checked,
      observe_stars: observeStars.checked,
      observe_categories: observeCategories.value
        .split(",")
        .map((v) => v.trim())
        .filter(Boolean),
      observe_miss_action: observeMissAction.value,
      observe_switch_map_id: observeSwitchMap.value.trim(),
      return_on_full_chests: returnOnChests.value,
      auto_open_chests: autoChests.checked,
      max_chests_per_trip: maxChests.value,
      chest_interval_ms: chestInterval.value,
      max_chest_failures: maxChestFailures.value,
      equip_upgrade: {
        enabled: equipEnabled.checked,
        min_power_gain: minPowerGain.value,
        skip_slots: skipSlots.value,
        legendary_classes: legendaryClasses.value,
        require_counted_affixes: requireCounted.checked,
        slot_prefs: JSON.parse(slotPrefs.value || "{}"),
      },
      disposition: {
        enabled: dispEnabled.checked,
        common: dispCommon.value,
        uncommon: dispUncommon.value,
        rare: dispRare.value,
        legendary: dispLegendary.value,
        divine: dispDivine.value,
        overflow_policy: overflowPolicy.value,
      },
      stop_after_return_town: stopAfterTown.checked,
      auto_reconnect: autoReconnect.checked,
      reconnect_mode: reconnectMode.value,
      reconnect_slot_index: reconnectSlot.value,
      max_reconnect_attempts: maxReconnectAttempts.value,
      reconnect_base_delay_seconds: reconnectBaseDelay.value,
    }),
    syncSubmit: syncReconnect,
  };
}
