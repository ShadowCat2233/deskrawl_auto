// 首页「一键挂机主控台」纯逻辑模块（无 DOM / 网络副作用，便于单测）。

import { normalMaps, mapLabel, storageHint } from "./quick.js";
import { executorStatusText } from "./managed.js";

export const FARM_MODES = [
  {
    value: "single_map",
    label: "循环刷图",
    desc: "选一张图反复自动刷，回城自动清包后再进图",
  },
  {
    value: "push_map",
    label: "自动推图",
    desc: "按进度自动往后打未通关的新地图",
  },
  {
    value: "town_only",
    label: "仅自动整理",
    desc: "自己手动刷图，回城后自动锁好装备并存仓",
  },
];

export const CLEANUP_PRESETS = [
  {
    id: "deposit_all",
    label: "全存仓库（最稳妥）",
    desc: "未锁定物品一律存入仓库，不卖不分解",
    disposition: {
      enabled: false,
      common: "keep",
      uncommon: "keep",
      rare: "keep",
      legendary: "keep",
      divine: "keep",
      overflow_policy: "pause",
    },
  },
  {
    id: "sell_low_salvage_rare",
    label: "白绿出售 · 蓝装分解 · 传奇存仓",
    desc: "命中保护规则的装备始终锁定保留，其余自动清理",
    disposition: {
      enabled: true,
      common: "sell",
      uncommon: "sell",
      rare: "salvage",
      legendary: "deposit",
      divine: "deposit",
      overflow_policy: "pause",
    },
  },
  {
    id: "salvage_all_keep_leg",
    label: "白绿蓝全分解 · 传奇存仓",
    desc: "刷材料推荐，蓝装及以下自动分解，高阶自动存仓",
    disposition: {
      enabled: true,
      common: "salvage",
      uncommon: "salvage",
      rare: "salvage",
      legendary: "deposit",
      divine: "deposit",
      overflow_policy: "pause",
    },
  },
  {
    id: "custom",
    label: "自定义各品质处理",
    desc: "分别设置普通 / 优秀 / 稀有 / 传奇 / 神圣怎么处理",
    disposition: null,
  },
];

export const FULL_BAG_MODES = [
  { value: "return_town", label: "提前回城整理，再继续刷（推荐）" },
  { value: "ignore", label: "打完本张图回城再整理" },
  { value: "pause", label: "满包时暂停等我处理" },
];

export const DURATION_OPTIONS = [
  { value: "30", label: "30 分钟" },
  { value: "60", label: "1 小时" },
  { value: "120", label: "2 小时" },
  { value: "240", label: "4 小时" },
  { value: "0", label: "持续运行（直到手动停止）" },
];

export function cleanupPresetIdFromDisposition(disp) {
  if (!disp || disp.enabled !== true) return "deposit_all";
  for (const preset of CLEANUP_PRESETS) {
    if (!preset.disposition || !preset.disposition.enabled) continue;
    const d = preset.disposition;
    if (
      disp.common === d.common &&
      disp.uncommon === d.uncommon &&
      disp.rare === d.rare &&
      disp.legendary === d.legendary &&
      (disp.divine === d.divine || (!disp.divine && d.divine === "keep"))
    ) {
      return preset.id;
    }
  }
  return "custom";
}

export function defaultDashboardPlan(settings, maps) {
  const deep = settings?.deep ?? {};
  const list = Array.isArray(maps) ? maps : [];
  let mode = "single_map";
  if (deep.enabled) {
    mode = deep.strategy === "push_map" ? "push_map" : "single_map";
  } else if (settings?.auto_execute === true) {
    mode = "town_only";
  } else if (list.length === 0) {
    mode = "town_only";
  }
  const previousMap = list.find((m) => m.map_key === deep.primary_map_id);
  const map = previousMap?.map_key ?? list[0]?.map_key ?? "";
  const disp = deep.disposition ?? {};
  const cleanupPreset = cleanupPresetIdFromDisposition(disp);
  const customDisposition = {
    common: disp.common ?? "sell",
    uncommon: disp.uncommon ?? "sell",
    rare: disp.rare ?? "salvage",
    legendary: disp.legendary ?? "deposit",
    divine: disp.divine === "deposit" ? "deposit" : "keep",
  };
  const validFull = FULL_BAG_MODES.some((m) => m.value === deep.full_bag);
  const minutes = Number.isInteger(settings?.time_budget_minutes) ? settings.time_budget_minutes : 60;
  return {
    mode,
    map,
    minutes: [0, 30, 60, 120, 240].includes(minutes) ? minutes : 60,
    fullBag: validFull ? deep.full_bag : "return_town",
    cleanupPreset,
    customDisposition,
    pickupGround: deep.pickup_ground !== false,
    carriageCollect: deep.carriage_collect !== false,
    autoEquip: Boolean(deep.equip_upgrade?.enabled),
    autoChests: Boolean(deep.auto_open_chests),
  };
}

export function buildDashboardManagedSettings(plan, existingSettings = {}) {
  const farm = plan.mode !== "town_only";
  const baseDeep = existingSettings?.deep ?? {};
  const preset = CLEANUP_PRESETS.find((p) => p.id === plan.cleanupPreset);
  const disp =
    plan.cleanupPreset === "custom"
      ? {
          enabled: true,
          common: plan.customDisposition?.common || "keep",
          uncommon: plan.customDisposition?.uncommon || "keep",
          rare: plan.customDisposition?.rare || "keep",
          legendary: plan.customDisposition?.legendary || "keep",
          divine: plan.customDisposition?.divine === "deposit" ? "deposit" : "keep",
          overflow_policy: "pause",
        }
      : preset?.disposition
        ? { ...preset.disposition }
        : {
            enabled: false,
            common: "keep",
            uncommon: "keep",
            rare: "keep",
            legendary: "keep",
            divine: "keep",
            overflow_policy: "pause",
          };

  if (plan.mode === "single_map" && (!plan.map || !/^[A-Za-z0-9_-]{1,64}$/.test(plan.map))) {
    throw new Error("请先选择要刷的地图");
  }

  return {
    action: "deposit",
    salvage_rarity: null,
    auto_execute: true,
    await_timeout_minutes: existingSettings?.await_timeout_minutes ?? 10,
    max_cycles: existingSettings?.max_cycles ?? 0,
    time_budget_minutes: Number(plan.minutes) || 0,
    deep: {
      ...baseDeep,
      enabled: farm,
      strategy: plan.mode === "push_map" ? "push_map" : "single_map",
      primary_map_id: plan.mode === "single_map" ? plan.map : baseDeep.primary_map_id || plan.map || "",
      full_bag: farm ? plan.fullBag || "return_town" : "ignore",
      pickup_ground: plan.pickupGround !== false,
      carriage_collect: plan.carriageCollect !== false,
      auto_open_chests: Boolean(plan.autoChests),
      equip_upgrade: {
        ...(baseDeep.equip_upgrade ?? {}),
        enabled: Boolean(plan.autoEquip),
        min_power_gain: baseDeep.equip_upgrade?.min_power_gain ?? 1,
        skip_slots: baseDeep.equip_upgrade?.skip_slots ?? [],
        legendary_classes: baseDeep.equip_upgrade?.legendary_classes ?? [],
        require_counted_affixes: baseDeep.equip_upgrade?.require_counted_affixes ?? true,
        slot_prefs: baseDeep.equip_upgrade?.slot_prefs ?? {},
      },
      disposition: farm ? disp : { ...disp, enabled: false },
    },
  };
}

/**
 * 检查主控台是否可直接一键启动；若受阻，返回通俗中文提示及一键修复动作类型。
 * action: null | "connect" | "enable_online" | "open_storage" | "refresh"
 */
export function diagnoseDashboardBlocker({ state, managedView, storage, plan }) {
  if (state?.game?.status !== "connected") {
    return { message: "尚未连接游戏，请先进入角色后连接。", action: "connect" };
  }
  if (managedView?.state?.status && managedView.state.status !== "idle") {
    return { message: "当前已有挂机任务，请先暂停或停止。", action: null };
  }
  if (managedView?.settings_pending) {
    return { message: "上一项设置正在生效，请稍候两秒。", action: "refresh" };
  }
  if (state?.write_allowed !== true) {
    if (state?.writes?.online) {
      return {
        message: "当前是在线角色（默认只读）。点击右侧按钮即可一键开启操作权限。",
        action: "enable_online",
      };
    }
    return {
      message: state?.write_blockers?.join("；") || "当前角色暂时无法执行写入操作。",
      action: "refresh",
    };
  }
  if (!managedView?.preview?.available) {
    return { message: "正在等待读取角色背包，请确认角色已进入游戏。", action: "refresh" };
  }
  if (managedView.preview.write_refusal) {
    return { message: managedView.preview.write_refusal, action: "refresh" };
  }
  const farm = plan?.mode !== "town_only";
  if (plan?.mode === "single_map" && !plan?.map) {
    return { message: "还没有选定地图，请点“刷新地图”或在游戏里回到主城。", action: "refresh" };
  }
  if (farm && managedView.preview.readiness) {
    return { message: `请先在游戏里回到主城：${managedView.preview.readiness}`, action: "refresh" };
  }
  if (managedView.executor_status?.status !== "available") {
    if (managedView.executor_status?.reason?.detail?.includes("没有可见")) {
      return { message: "游戏窗口目前被最小化或隐藏了，请先切回游戏窗口显示出来。", action: "refresh" };
    }
    return {
      message: `自动执行组件暂未就绪：${executorStatusText(managedView.executor_status)}`,
      action: "refresh",
    };
  }
  if (plan?.cleanupPreset === "deposit_all" || plan?.mode === "town_only") {
    const hint = storageHint(storage);
    if (hint) {
      return { message: hint, action: "open_storage" };
    }
  }
  if (
    farm &&
    plan?.cleanupPreset !== "deposit_all" &&
    managedView?.bulk_applied_before === false
  ) {
    return {
      message: "提示：首次自动操作会先以“全存仓库”安全校准一轮，完成一轮后即可自动出售与分解。",
      action: null,
      softWarning: true,
    };
  }
  return null;
}

export { normalMaps, mapLabel, storageHint };
