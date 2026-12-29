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
  stabilizing: "切场稳定确认中",
  entering_map: "进入目标关卡中",
  in_combat: "刷图进行中",
  advancing_mythic: "神话裂隙推进中",
  recovering_death: "死亡恢复中",
  returning_town: "主动回城中",
  town_native_prep: "回城原生整理中",
  unlocking_batch: "清理批次临时锁定中",
  reconnecting: "断线自动重连中",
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
  returned_to_town: "已回城整理后停止",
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
  "stabilizing",
  "entering_map",
  "in_combat",
  "advancing_mythic",
  "recovering_death",
  "returning_town",
  "town_native_prep",
  "unlocking_batch",
  "reconnecting",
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
  // M13：仅在调用方提供 inputs.deep 时生成 deep 嵌套对象并校验（不传则保持旧输出结构完全不变）。
  if (inputs.deep !== undefined && inputs.deep !== null) {
    const deepResult = deepSettingsFromInputs(inputs.deep);
    if (deepResult.errors.length) {
      errors.push(...deepResult.errors);
    }
    settings.deep = deepResult.deep;
  }
  return { settings, errors };
}

// 是否需要深度托管原生动作风险确认（与服务端 managed_set_settings 的 deep_risky 条件完全一致）。
export function deepRiskySettings(settings) {
  const deep = settings?.deep;
  if (!deep || deep.enabled !== true) return false;
  return Boolean(
    settings.auto_execute ||
      deep.auto_reconnect ||
      deep.auto_open_chests ||
      deep.disposition?.enabled ||
      deep.equip_upgrade?.enabled,
  );
}

export const DEEP_STATUS_LABELS = {
  stabilizing: "切场稳定确认中",
  entering_map: "进入目标关卡中",
  in_combat: "刷图进行中",
  advancing_mythic: "神话裂隙推进中",
  recovering_death: "死亡恢复中",
  returning_town: "主动回城中",
  town_native_prep: "回城原生整理中",
  unlocking_batch: "清理批次临时锁定中",
  reconnecting: "断线自动重连中",
};

const MAP_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;
const STRATEGIES = new Set(["single_map", "dual_map", "push_map", "cross_difficulty"]);
const PRIORITIES = new Set(["none", "world_boss_first", "mythic_first"]);
const DEATH_POLICIES = new Set(["revive_in_place", "retreat_town", "revive_then_town"]);
const DISP_ACTIONS = new Set(["keep", "sell", "salvage", "deposit"]);

function splitNames(raw) {
  if (Array.isArray(raw)) return raw.map((x) => String(x).trim()).filter(Boolean);
  if (typeof raw !== "string") return [];
  return raw.split(",").map((x) => x.trim()).filter(Boolean);
}

function boolOr(v, fallback) {
  return v === undefined ? fallback : Boolean(v);
}

function deepSettingsFromInputs(raw) {
  const errors = [];
  const enabled = boolOr(raw.enabled, false);
  const strategy = raw.strategy || "single_map";
  if (!STRATEGIES.has(strategy)) errors.push("深度托管策略无效");
  const priority = raw.priority || "none";
  if (!PRIORITIES.has(priority)) errors.push("优先玩法选择无效");
  const deathPolicy = raw.death_policy || "revive_then_town";
  if (!DEATH_POLICIES.has(deathPolicy)) errors.push("死亡恢复策略无效");

  const mapField = (v, label, allowEmpty = true) => {
    const s = String(v ?? "").trim();
    if (s === "") {
      if (!allowEmpty) errors.push(`${label}不能为空`);
      return "";
    }
    if (!MAP_ID_RE.test(s)) {
      errors.push(`${label} 不是合法地图 ID（1–64 位字母/数字/下划线/连字符）`);
      return s;
    }
    return s;
  };
  const primaryMap = mapField(raw.primary_map_id, "主地图 ID");
  const secondaryMap = mapField(raw.secondary_map_id, "副地图 ID");
  const wbMap = mapField(raw.world_boss_map_id, "世界首领地图 ID");
  const myMap = mapField(raw.mythic_map_id, "神话地图 ID");

  if (enabled) {
    if (strategy === "single_map" || strategy === "cross_difficulty") {
      if (!MAP_ID_RE.test(primaryMap)) errors.push("当前策略下主地图 ID 必填且须为合法地图 ID");
    } else if (strategy === "dual_map") {
      if (!MAP_ID_RE.test(primaryMap)) errors.push("双图轮刷主地图 ID 必填且须为合法地图 ID");
      if (!MAP_ID_RE.test(secondaryMap)) errors.push("双图轮刷副地图 ID 必填且须为合法地图 ID");
      if (primaryMap && secondaryMap && primaryMap === secondaryMap) {
        errors.push("双图轮刷的两张地图 ID 不能相同");
      }
    }
  }

  const intField = (v, label, min, max, defVal) => {
    const use = v === undefined ? String(defVal) : String(v ?? "").trim();
    const n = use === "" ? NaN : Number(use);
    if (!Number.isInteger(n) || n < min || n > max) {
      errors.push(`${label}应为 ${min}–${max} 的整数`);
      return defVal;
    }
    return n;
  };

  const mythicStart = intField(raw.mythic_start_tier, "神话起始层数", 1, 100, 1);
  let mythicMax = intField(raw.mythic_max_tier, "神话上限层数", 1, 100, 1);
  if (mythicMax < mythicStart) {
    errors.push("神话上限层数不能小于起始层数");
  }

  const waveStallRaw = raw.wave_stall_seconds === undefined ? 180 : raw.wave_stall_seconds;
  const waveStallText = String(waveStallRaw ?? "").trim();
  const waveStall = waveStallText === "" ? NaN : Number(waveStallText);
  if (!Number.isInteger(waveStall) || !(waveStall === 0 || (waveStall >= 30 && waveStall <= 3600))) {
    errors.push("波次停滞秒数应为 0（关闭）或 30–3600 的整数");
  }

  // 自动换装子结构。
  const eqRaw = raw.equip_upgrade ?? {};
  const gainText = eqRaw.min_power_gain === undefined ? "1" : String(eqRaw.min_power_gain ?? "").trim();
  const minPowerGain = gainText === "" ? NaN : Number(gainText);
  if (!Number.isFinite(minPowerGain) || minPowerGain < 0 || minPowerGain > 100000) {
    errors.push("自动换装最小提升战力必须是 0–100000 的有限数值");
  }
  const skipSlots = splitNames(eqRaw.skip_slots);
  if (new Set(skipSlots).size !== skipSlots.length) {
    errors.push("自动换装跳过部位不能包含重复项");
  }
  const legendaryClasses = splitNames(eqRaw.legendary_classes);

  // 品质分桶子结构。
  const dpRaw = raw.disposition ?? {};
  const dispBucket = (key, label) => {
    const v = dpRaw[key] === undefined ? "keep" : String(dpRaw[key]);
    if (!DISP_ACTIONS.has(v)) {
      errors.push(`${label}处置选项无效`);
      return "keep";
    }
    return v;
  };
  const divine = dispBucket("divine", "神圣品质桶");
  if (divine === "sell" || divine === "salvage") {
    errors.push("神圣品质桶只允许保留或入库，禁止出售或分解");
  }
  const overflowPolicy = dpRaw.overflow_policy === undefined ? "pause" : String(dpRaw.overflow_policy);
  if (!new Set(["pause", "deposit_only"]).has(overflowPolicy)) {
    errors.push("满仓策略选项无效");
  }

  // 自动重连。
  const autoReconnect = boolOr(raw.auto_reconnect, false);
  const modeRaw = raw.reconnect_mode === undefined || raw.reconnect_mode === null ? "" : String(raw.reconnect_mode).trim();
  const reconnectMode = modeRaw === "" ? null : modeRaw;
  if (reconnectMode !== null && reconnectMode !== "Local" && reconnectMode !== "Online") {
    errors.push("重连角色模式只能精确填写 Local 或 Online（区分大小写）");
  }
  let reconnectSlot = null;
  if (raw.reconnect_slot_index !== undefined && raw.reconnect_slot_index !== null && String(raw.reconnect_slot_index).trim() !== "") {
    const slotText = String(raw.reconnect_slot_index).trim();
    const sv = Number(slotText);
    if (!Number.isInteger(sv) || sv < 0 || sv >= 16) {
      errors.push("重连角色槽位序号应为 0–15 的整数");
    } else {
      reconnectSlot = sv;
    }
  }
  if (autoReconnect) {
    if (reconnectMode !== "Local" && reconnectMode !== "Online") {
      errors.push("开启自动重连时必须填写角色模式（Local 或 Online）");
    }
    if (reconnectSlot === null) {
      errors.push("开启自动重连时必须填写角色槽位序号（0–15，从 0 起）");
    }
  }

  const targetDiffText = raw.target_difficulty === undefined || raw.target_difficulty === null ? "" : String(raw.target_difficulty).trim();

  const deep = {
    enabled,
    strategy,
    primary_map_id: primaryMap,
    secondary_map_id: secondaryMap,
    target_difficulty: targetDiffText === "" ? null : targetDiffText,
    runs_per_difficulty: intField(raw.runs_per_difficulty, "每难度局数", 1, 1000, 1),
    priority,
    world_boss_map_id: wbMap,
    mythic_map_id: myMap,
    mythic_start_tier: mythicStart,
    mythic_max_tier: mythicMax,
    mythic_town_every_runs: intField(raw.mythic_town_every_runs, "神话回城整理间隔", 0, 1000, 5),
    death_policy: deathPolicy,
    max_deaths_per_map: intField(raw.max_deaths_per_map, "单图最大死亡恢复次数", 1, 20, 3),
    map_timeout_minutes: intField(raw.map_timeout_minutes, "单图超时分钟数", 0, 720, 15),
    wave_stall_seconds: Number.isInteger(waveStall) ? waveStall : 180,
    return_town_timeout_seconds: intField(raw.return_town_timeout_seconds, "回城超时秒数", 5, 300, 30),
    stabilize_samples: intField(raw.stabilize_samples, "稳定采样数", 2, 5, 2),
    full_bag: raw.full_bag ?? "ignore",
    return_on_full_chests: intField(raw.return_on_full_chests, "回城开箱数量", 0, 200, 0),
    pickup_ground: boolOr(raw.pickup_ground, true),
    pickup_in_field: boolOr(raw.pickup_in_field, false),
    field_pickup_threshold: intField(raw.field_pickup_threshold, "场中拾取阈值", 1, 500, 10),
    field_pickup_max_rounds: intField(raw.field_pickup_max_rounds, "场中拾取轮数上限", 1, 16, 4),
    carriage_collect: boolOr(raw.carriage_collect, true),
    auto_open_chests: boolOr(raw.auto_open_chests, false),
    max_chests_per_trip: intField(raw.max_chests_per_trip, "每次最多开箱数", 1, 200, 20),
    chest_interval_ms: intField(raw.chest_interval_ms, "开箱间隔毫秒数", 200, 5000, 800),
    max_chest_failures: intField(raw.max_chest_failures, "开箱失败上限", 1, 50, 5),
    equip_upgrade: {
      enabled: boolOr(eqRaw.enabled, false),
      min_power_gain: Number.isFinite(minPowerGain) ? minPowerGain : 1.0,
      skip_slots: skipSlots,
      legendary_classes: legendaryClasses,
      require_counted_affixes: boolOr(eqRaw.require_counted_affixes, true),
    },
    disposition: {
      enabled: boolOr(dpRaw.enabled, false),
      common: dispBucket("common", "普通品质桶"),
      uncommon: dispBucket("uncommon", "高级品质桶"),
      rare: dispBucket("rare", "稀有品质桶"),
      legendary: dispBucket("legendary", "传说品质桶"),
      divine,
      overflow_policy: overflowPolicy,
    },
    stop_after_return_town: boolOr(raw.stop_after_return_town, false),
    auto_reconnect: autoReconnect,
    reconnect_mode: reconnectMode,
    reconnect_slot_index: reconnectSlot,
    max_reconnect_attempts: intField(raw.max_reconnect_attempts, "最大重连次数", 1, 20, 5),
    reconnect_base_delay_seconds: intField(raw.reconnect_base_delay_seconds, "重连基础退避秒数", 5, 120, 5),
  };
  return { deep, errors };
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
