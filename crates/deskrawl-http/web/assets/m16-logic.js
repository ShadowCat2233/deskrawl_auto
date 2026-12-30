// M16 前端纯逻辑：宝石 10 合 1 与技能预设的选项、草稿校验、计划可执行判断（无 DOM / 无副作用）。

export const M16_RISK_TEXT =
  "宝石制作会永久消耗背包内材料与金币（产出不可还原），技能切换会改变当前战斗技能槽，神秘商人购买会永久扣除对应货币；每次真实写入前会自动完整备份存档目录";

export const M16_SWITCH_LABELS = {
  gem_recipe_enabled: "启用宝石 10 合 1 制作（gem_recipe_enabled）",
  merchant_buy_enabled: "启用神秘商人自动购买（merchant_buy_enabled）",
  skill_preset_enabled: "启用技能预设切换（skill_preset_enabled）",
  skill_auto_preset_enabled: "按解锁等级自动切换技能（skill_auto_preset_enabled）",
  confirm_auto: "允许后台自动执行技能切换（confirm_auto）",
};

export function parseIntClamped(value, fallback, min, max) {
  const n = Number.parseInt(String(value), 10);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}

/** 10 合 1 配方下拉选项（按 output_asset 排序去重）。 */
export function gemRecipeOptions(recipes) {
  const seen = new Map();
  for (const r of Array.isArray(recipes) ? recipes : []) {
    if (!r || typeof r.output_asset !== "string" || r.output_asset === "") continue;
    if (!seen.has(r.output_asset)) {
      const ing = Array.isArray(r.ingredients) ? r.ingredients[0] : null;
      const ingText = ing ? `${ing.asset}×${ing.amount}` : "?";
      seen.set(r.output_asset, {
        value: r.output_asset,
        label: `${r.output_asset}（材料 ${ingText} / ${r.gold_cost} 金）`,
      });
    }
  }
  return Array.from(seen.values()).sort((a, b) => a.value.localeCompare(b.value));
}

/** 宝石 10 合 1 执行按钮可提交判定。 */
export function gemCraftCanSubmit({ overview, selectedOutput, times, confirmChecked, running = false }) {
  if (running) return { ok: false, reason: "正在执行中，请稍候" };
  if (!overview) return { ok: false, reason: "尚未读取配方状态" };
  if (!overview.enabled) return { ok: false, reason: "请先开启宝石 10 合 1 写开关" };
  if (overview.pending) return { ok: false, reason: "存在未闭环制作标记（pending），请先核验处理" };
  if (!selectedOutput) return { ok: false, reason: "请选择目标宝石" };
  const t = Number(times);
  if (!Number.isInteger(t) || t < 1 || t > 10) return { ok: false, reason: "执行次数须为 1–10 的整数" };
  if (!confirmChecked) return { ok: false, reason: "请先勾选风险确认" };
  const plan = overview.plan;
  if (plan && plan.executable === false) {
    return { ok: false, reason: `当前计划不可执行：${plan.reason || "材料/金币不足"}` };
  }
  return { ok: true, reason: "" };
}

/** 神秘商人购买能力：仅本地角色可买；在线角色由游戏原生拒绝。 */
export function merchantBuyCapability({ connected, online }) {
  if (!connected) {
    return { canBuy: false, localOnly: true, reason: "连接游戏后可查看报价并购买。" };
  }
  if (online) {
    return {
      canBuy: false,
      localOnly: true,
      reason: "在线角色的神秘商人购买会被游戏拒绝，当前仅本地角色可购买。",
    };
  }
  return { canBuy: true, localOnly: true, reason: "当前为本地角色，可执行真实购买。" };
}

/** 神秘商人自动购买执行可提交判定。 */
export function merchantRunCanSubmit({ overview, confirmChecked, maxCount, maxUnitPrice, running = false }) {
  if (running) return { ok: false, reason: "正在执行中，请稍候" };
  if (!overview) return { ok: false, reason: "尚未读取商人报价状态" };
  if (!overview.enabled) return { ok: false, reason: "请先开启神秘商人自动购买开关" };
  if (overview.pending) return { ok: false, reason: "存在未闭环购买标记（pending），请先核验处理" };
  const n = Number(maxCount);
  if (!Number.isInteger(n) || n < 1 || n > 20) return { ok: false, reason: "购买件数须为 1–20 的整数" };
  const p = Number(maxUnitPrice);
  if (!Number.isInteger(p) || p < 1 || p > 10_000_000) return { ok: false, reason: "单价上限须为 1–10000000 的整数" };
  if (!confirmChecked) return { ok: false, reason: "请先勾选风险确认" };
  if (!Array.isArray(overview.quotes) || overview.quotes.length === 0) {
    return { ok: false, reason: "当前没有可用报价（实时库存为空或查询失败），无法自动购买" };
  }
  const affordable = overview.quotes.some((q) => Number(q.price) > 0 && Number(q.price) <= p);
  if (!affordable) return { ok: false, reason: "所有报价均超过单价上限" };
  return { ok: true, reason: "" };
}

/** 单个技能预设草稿构造（4 个槽位，空串表示保持当前）。 */
export function presetDraftFromConfig(preset) {
  if (!preset) {
    return { name: "", min_player_level: 1, slots: ["", "", "", ""] };
  }
  const slots = [0, 1, 2, 3].map((i) => (Array.isArray(preset.slots) && typeof preset.slots[i] === "string" ? preset.slots[i] : ""));
  return {
    name: String(preset.name ?? ""),
    min_player_level: preset.min_player_level ?? 1,
    slots,
  };
}

/** 预设草稿校验：名称唯一非空、等级范围、4 槽非空技能不重复。 */
export function validatePresetDraft(draft, existingPresets = [], originalName = null) {
  const errors = [];
  const name = String(draft?.name ?? "").trim();
  if (!name || name.length > 64) errors.push("预设名称须为 1–64 个字符");
  const lv = Number(draft?.min_player_level);
  if (!Number.isInteger(lv) || lv < 1 || lv > 200) errors.push("最低角色等级须为 1–200 的整数");
  const slots = Array.isArray(draft?.slots) ? draft.slots : [];
  if (slots.length !== 4) {
    errors.push("技能预设必须恰好 4 个槽位");
  } else {
    const seen = new Set();
    for (const s of slots) {
      if (s === "") continue;
      if (seen.has(s)) errors.push(`同一技能不能出现在两个非空槽位：${s}`);
      seen.add(s);
    }
  }
  for (const p of existingPresets) {
    if (p.name === name && (originalName === null || p.name !== originalName)) {
      errors.push(`预设名称已存在：${name}`);
    }
  }
  return { ok: errors.length === 0, errors };
}

/** 追加或替换预设（不可变，返回新数组）。 */
export function upsertPreset(list, draft, originalName = null) {
  const clean = presetDraftFromConfig({
    name: String(draft.name).trim(),
    min_player_level: Number(draft.min_player_level),
    slots: draft.slots,
  });
  const arr = Array.isArray(list) ? list.slice() : [];
  const lookup = originalName ?? clean.name;
  const idx = arr.findIndex((p) => p.name === lookup);
  if (idx >= 0) arr[idx] = clean;
  else arr.push(clean);
  return arr;
}

/** 按名称删除预设（不可变）。 */
export function removePreset(list, name) {
  return (Array.isArray(list) ? list : []).filter((p) => p.name !== name);
}

/** 预设下拉选项（含“按当前等级自动选最高可执行预设”空值项）。 */
export function presetSelectOptions(presets) {
  const opts = [{ value: "", label: "自动按等级选最高可执行预设" }];
  for (const p of Array.isArray(presets) ? presets : []) {
    opts.push({ value: p.name, label: `${p.name}（Lv≥${p.min_player_level}）` });
  }
  return opts;
}

/** 手动技能应用可提交判定。 */
export function skillApplyCanSubmit({ overview, selectedPresetName = "", confirmChecked, running = false }) {
  if (running) return { ok: false, reason: "正在执行中，请稍候" };
  if (!overview) return { ok: false, reason: "尚未读取技能状态" };
  const cfg = overview.settings || {};
  if (!cfg.skill_preset_enabled) return { ok: false, reason: "请先开启技能预设开关（skill_preset_enabled）" };
  if (!overview.book_ready || overview.slots_ready === false) {
    return { ok: false, reason: "技能书或技能槽状态未就绪" };
  }
  if (!confirmChecked) return { ok: false, reason: "请先勾选风险确认" };
  if (selectedPresetName) {
    const found = (cfg.skill_presets || []).some((p) => p.name === selectedPresetName);
    if (!found) return { ok: false, reason: "所选预设不存在" };
  } else if (overview.plan && overview.plan.status === "no_executable_preset") {
    return { ok: false, reason: "当前等级没有可执行的预设方案" };
  }
  return { ok: true, reason: "" };
}
