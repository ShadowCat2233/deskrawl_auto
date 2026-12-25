// 托管页（M8）：状态与控制、设置、只读预览、最近的轮次回执。
// 托管只锁定要保留的物品；批量按钮始终由用户在游戏中亲自按下。

import { button, confirmDialog, el, field, replace, select } from "./dom.js";
import { formatTime } from "./logic.js";
import {
  AWAIT_TIMEOUT_MAX,
  AWAIT_TIMEOUT_MIN,
  BULK_ACTIONS,
  MAX_CYCLES,
  MAX_TIME_BUDGET,
  awaitRemainingMinutes,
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

  const statusCard = el("section", { class: "card", attrs: { "aria-label": "托管状态", "aria-live": "polite" } });
  const settingsCard = el("section", { class: "card", attrs: { "aria-label": "托管设置" } });
  const previewCard = el("section", { class: "card", attrs: { "aria-label": "只读预览" } });
  const roundsCard = el("section", { class: "card", attrs: { "aria-label": "最近的轮次" } });
  replace(
    root,
    el(
      "p",
      { class: "banner" },
      el("span", {
        text: "托管模式只读取游戏并锁定规则要保留的物品。默认由你在游戏中亲自按批量按钮；仅当你确认风险并开启“自动执行”后，才会由进程内执行器在游戏主线程调用按钮对应方法。每次应用前都会自动备份游戏存档并生成回执。",
      }),
    ),
    el("div", { class: "settings-layout" }, el("div", {}, statusCard, previewCard), el("div", {}, settingsCard, roundsCard)),
  );

  async function load() {
    if (loading) return;
    loading = true;
    try {
      view = await api.get("/managed");
      render();
    } catch (err) {
      ctx.reportError(err, "读取托管状态失败：");
    } finally {
      loading = false;
    }
  }

  async function command(node, path, body = {}) {
    const result = await ctx.run(node, () => api.post(`/managed/${path}`, body));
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
      "预演执行器（Probe）",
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
            title: "执行器预演结果",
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
            text: "本数据目录首次自动执行成功前只允许“全部存入”，分解与出售保持人工步骤（D-023）。",
          }),
      ...stateLines(state).map((text) => el("p", { class: "muted small", text })),
      el(
        "div",
        { class: "button-row" },
        button(actions.runLabel, (e) => command(e.currentTarget, "run"), {
          kind: "primary",
          disabled: !actions.canRun || !ctx.connected(),
        }),
        button("暂停", (e) => command(e.currentTarget, "pause"), { disabled: !actions.canPause }),
        button("停止", (e) => command(e.currentTarget, "stop", { rollback: false }), { disabled: !actions.canStop }),
        rollback,
        button("重置", (e) => command(e.currentTarget, "reset"), { kind: "ghost", disabled: !actions.canReset }),
      ),
      el(
        "div",
        { class: "button-row" },
        dragButton,
        probeButton,
      ),
      el("p", {
        class: "muted small",
        text: dragConfirmed ? "本次会话已确认“没有在拖拽物品”。停止或断开游戏后需要重新确认。" : "开启自动执行前，每次托管会话需确认一次“没有在拖拽物品”（D-023）。",
      }),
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
    function syncRarity() {
      // `.field` 的 display 会覆盖 hidden 属性。
      rarityField.style.display = action.value === "salvage" ? "" : "none";
    }
    syncRarity();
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
            });
            replace(errors, ...result.errors.map((text) => el("p", { class: "banner banner-warn small", text })));
            if (result.errors.length) return;
            const enablingAuto = !settings.auto_execute && result.settings.auto_execute;
            let confirmRisk = false;
            if (enablingAuto) {
              const ok = await confirmDialog({
                title: "开启自动执行风险确认（D-022）",
                body: [
                  "开启后，托管会在游戏主线程加载进程内组件并调用游戏批量按钮对应的方法（不做界面模拟输入）。",
                  "进程内调用可能违反游戏服务条款并存在账号或存档风险；你确认已了解上述风险并自行承担。",
                  "发布版默认关闭自动执行；每次实际执行前均会备份存档目录并写出执行回执，首次成功前仅允许“全部存入”。",
                ],
                confirmText: "我了解风险并开启",
                danger: true,
              });
              if (!ok) {
                autoExec.checked = false;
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
      field("批量操作", action, "托管提示或自动执行的批量按钮"),
      rarityField,
      field("自动执行批量动作（进程内执行器）", autoExec, "默认关闭。开启需二次风险确认（D-022）；在线角色同时受“允许对在线角色写入”控制"),
      field("等待超时（分钟）", timeout, "提示按按钮后，超过这段时间背包没有变化就暂停"),
      field("最多轮数", cycles, "0 表示不限"),
      field("运行时间上限（分钟）", budget, "0 表示不限"),
      errors,
      el("button", { type: "submit", class: "btn btn-primary", text: "保存设置", disabled: !editable }),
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
    renderStatus();
    renderSettings();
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
