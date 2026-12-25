// 托管页（M8）的纯函数：状态文本、可用命令、设置表单校验与预览摘要。不访问 DOM。

export const MANAGED_STATUS_TEXT = {
  idle: "未运行",
  checking: "检查中",
  observing: "等待时机",
  planning: "生成计划",
  executing: "锁定中",
  awaiting_user: "等待你操作",
  executing_bulk: "自动执行中",
  verifying: "核验中",
  paused: "已暂停",
  rolling_back: "回滚中",
  stopped: "已停止",
};

export const STOP_TEXT = {
  cycle_limit: "达到轮数上限",
  time_budget: "达到运行时间上限",
  user_stopped: "用户停止",
  rolled_back: "已回滚",
  rollback_incomplete: "回滚未完成",
  critical: "严重错误：托管锁定的物品丢失",
  failed: "无法继续",
  executor_not_started: "执行器连续未开始执行",
  executor_failed: "自动执行失败",
  executor_refused: "执行器拒绝执行",
  executor_unknown: "执行结果未知，请在游戏中检查背包与仓库",
};

export const ROUND_OUTCOME_TEXT = {
  completed: "完成",
  nothing_to_do: "无需处理",
  stopped: "已停止",
  rolled_back: "已回滚",
  rollback_incomplete: "回滚未完成",
  critical: "严重错误",
};

export const BULK_ACTIONS = [
  { value: "deposit", label: "全部存入" },
  { value: "sell", label: "全部出售" },
  { value: "salvage", label: "全部分解（按品质）" },
];

export const AWAIT_TIMEOUT_MIN = 1;
export const AWAIT_TIMEOUT_MAX = 60;
export const MAX_CYCLES = 10000;
export const MAX_TIME_BUDGET = 10080;

const ACTIVE = new Set([
  "checking",
  "observing",
  "planning",
  "executing",
  "awaiting_user",
  "executing_bulk",
  "verifying",
  "rolling_back",
]);

export const MANUAL_REASON_TEXT = {
  auto_execute_off: "未开启自动执行（默认人工按按钮）",
  online_not_allowed: "当前是在线角色：设置中未允许对在线角色写入",
  first_apply_deposit_only: "本数据目录首次自动执行成功前只允许全部存入，分解与出售保持人工步骤（D-023）",
  drag_not_confirmed: "本次会话尚未确认“没有在拖拽物品”",
};

export function executorStatusText(status) {
  if (!status) {
    return "未知";
  }
  if (status.status === "available") {
    return "可用";
  }
  const reason = status.reason;
  if (!reason) {
    return "不可用";
  }
  if (reason.kind === "not_implemented") {
    return "不可用：后端未实现执行器";
  }
  return `不可用：${reason.detail ?? reason.kind}`;
}

export function manualReasonText(manual) {
  if (!manual) {
    return null;
  }
  if (manual.kind === "executor_unavailable") {
    const r = manual.reason;
    const detail = r?.kind === "not_implemented" ? "后端未实现执行器" : (r?.detail ?? r?.kind ?? "未知原因");
    return `执行器不可用：${detail}`;
  }
  return MANUAL_REASON_TEXT[manual.kind] ?? manual.kind;
}

export function managedStatusText(status) {
  return MANAGED_STATUS_TEXT[status] ?? status ?? "未知";
}

export function isActive(status) {
  return ACTIVE.has(status);
}

// 当前状态下可用的命令；与状态机的命令规则一致，服务端仍会再次检查。
export function managedActions(state) {
  const status = state?.status ?? "idle";
  const round = state?.round && !state.round.outcome ? state.round : null;
  const stoppable = (isActive(status) || status === "paused") && status !== "rolling_back";
  return {
    canRun: status === "idle" || status === "paused",
    runLabel: status === "paused" ? "继续" : "开始托管",
    canPause: isActive(status) && status !== "rolling_back",
    canStop: stoppable,
    canRollback: stoppable && Boolean(round) && !round.commit && (round.locked?.length ?? 0) > 0,
    canReset: status === "paused" || status === "stopped",
    // M10b：运行中允许编辑保存设置（原子落盘，待当前动作核验后生效）。
    canEdit: true,
    hotReload: isActive(status),
  };
}

// 表单输入 → 设置对象与中文错误列表。
export function settingsFromInputs(inputs) {
  const errors = [];
  const action = inputs.action || "deposit";
  const integer = (raw, name, min, max) => {
    const text = String(raw ?? "").trim();
    const value = text === "" ? NaN : Number(text);
    if (!Number.isInteger(value) || value < min || value > max) {
      errors.push(`${name}应为 ${min}–${max} 的整数`);
      return min;
    }
    return value;
  };
  const settings = {
    action,
    salvage_rarity: action === "salvage" ? inputs.rarity || null : null,
    auto_execute: Boolean(inputs.auto_execute),
    await_timeout_minutes: integer(inputs.timeout, "等待超时（分钟）", AWAIT_TIMEOUT_MIN, AWAIT_TIMEOUT_MAX),
    max_cycles: integer(inputs.cycles, "最多轮数", 0, MAX_CYCLES),
    time_budget_minutes: integer(inputs.budget, "运行时间上限（分钟）", 0, MAX_TIME_BUDGET),
  };
  if (action === "salvage" && !settings.salvage_rarity) {
    errors.push("全部分解需要选择品质");
  }
  return { settings, errors };
}

// 等待用户操作的剩余分钟数（向上取整）；不在等待时为 null。
export function awaitRemainingMinutes(state, settings, nowMs) {
  const since = state?.round?.commit?.since_ms;
  if (state?.status !== "awaiting_user" || typeof since !== "number") {
    return null;
  }
  const total = (settings?.await_timeout_minutes ?? 10) * 60000;
  return Math.max(0, Math.ceil((total - (nowMs - since)) / 60000));
}

export function itemText(item) {
  return item?.name || item?.asset || `第 ${(item?.index ?? 0) + 1} 格`;
}

// 只读预览的说明行：`{kind: "info"|"warn"|"error", text}`。
export function previewLines(preview) {
  if (!preview) {
    return [{ kind: "info", text: "正在读取……" }];
  }
  if (!preview.available) {
    return [{ kind: "info", text: `无法预览：${preview.error ?? "未连接游戏"}` }];
  }
  const lines = [];
  if (preview.readiness) {
    lines.push({ kind: "warn", text: `暂不能处理：${preview.readiness}` });
  }
  if (preview.write_refusal) {
    lines.push({ kind: "warn", text: `不会写入：${preview.write_refusal}` });
  }
  if (preview.plan_error) {
    lines.push({ kind: "error", text: preview.plan_error });
  }
  if (preview.summary) {
    lines.push({ kind: "info", text: preview.summary });
  }
  if (preview.plan?.hard_protected_count > 0) {
    lines.push({
      kind: "info",
      text: `硬保护生效：${preview.plan.hard_protected_count} 件（不可关闭；出售/分解时优先保留）`,
    });
  }
  if (preview.plan?.limit) {
    lines.push({ kind: "info", text: preview.plan.limit });
  }
  return lines;
}

// 一份轮次回执的标题，例如“第 3 轮 · 完成 · 锁定 2 件”。
export function roundReceiptTitle(receipt) {
  if (receipt?.corrupt) {
    return `回执损坏：${receipt.id}`;
  }
  const round = receipt?.round ?? {};
  const outcome = round.outcome ? ROUND_OUTCOME_TEXT[round.outcome] ?? round.outcome : managedStatusText(receipt?.status);
  const locked = round.locked?.length ?? 0;
  const critical = receipt?.critical ? " · 严重" : "";
  const checkGame = receipt?.check_game ? " · 请检查游戏" : "";
  return `第 ${round.number ?? "?"} 轮 · ${outcome} · 锁定 ${locked} 件${critical}${checkGame}`;
}

// 状态区的说明行：原因、停止结果、轮数。
export function stateLines(state) {
  if (!state) {
    return [];
  }
  const lines = [];
  if (state.stop) {
    lines.push(`结果：${STOP_TEXT[state.stop] ?? state.stop}`);
  }
  if (state.reason) {
    lines.push(`原因：${state.reason}`);
  }
  lines.push(`本次已完成 ${state.cycles ?? 0} 轮，累计 ${state.rounds ?? 0} 轮`);
  return lines;
}
