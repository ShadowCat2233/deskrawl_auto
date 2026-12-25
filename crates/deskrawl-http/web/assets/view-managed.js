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
  itemText,
  managedActions,
  managedStatusText,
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
        text: "托管模式只读取游戏并锁定规则要保留的物品，然后提示你在游戏中按一次批量按钮；它不会模拟按键或点击，也不会替你按按钮。按完后托管会核验每件托管锁定的物品都还在。",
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
    replace(
      statusCard,
      el("h2", { text: "托管状态" }),
      el(
        "p",
        {},
        el("span", { class: "status-pill", data: { status: state.status }, text: managedStatusText(state.status) }),
      ),
      view.step ? el("p", { class: "managed-step", text: view.step }) : null,
      remaining !== null ? el("p", { class: "muted small", text: `${remaining} 分钟内没有变化将自动暂停` }) : null,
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
      ctx.connected() ? null : el("p", { class: "muted small", text: "连接游戏后才能开始托管。" }),
    );
  }

  function renderSettings() {
    const settings = view.settings;
    const editable = managedActions(view.state).canEdit;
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
              timeout: timeout.value,
              cycles: cycles.value,
              budget: budget.value,
            });
            replace(errors, ...result.errors.map((text) => el("p", { class: "banner banner-warn small", text })));
            if (result.errors.length) return;
            const saved = await ctx.run(e.submitter, () => api.post("/managed", { settings: result.settings }));
            if (saved) {
              view = saved;
              render();
            }
          },
        },
      },
      field("批量操作", action, "托管提示你在游戏中按的按钮"),
      rarityField,
      field("等待超时（分钟）", timeout, "提示按按钮后，超过这段时间背包没有变化就暂停"),
      field("最多轮数", cycles, "0 表示不限"),
      field("运行时间上限（分钟）", budget, "0 表示不限"),
      errors,
      el("button", { type: "submit", class: "btn btn-primary", text: "保存设置", disabled: !editable }),
      editable ? null : el("p", { class: "muted small", text: "托管运行中不能修改设置，请先暂停。" }),
    );
    for (const control of [action, rarity, timeout, cycles, budget]) {
      control.disabled = !editable;
    }
    replace(
      settingsCard,
      el("h2", { text: "设置" }),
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
            el("h3", { text: `将锁定（${plan.locks.length}）` }),
            el("ul", { class: "preview-list" }, ...plan.locks.map((step) => el("li", { text: `${itemText(step.item)}${step.unknown ? "（判定未知，按保留处理）" : ""}` }))),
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
