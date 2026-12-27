// M14（合成/成长/神秘商人规划/拍卖上传与 Steam 联动）前端纯逻辑模块。
// 纯函数、无 DOM 依赖，供 Node 单元测试与 view-m14.js 共用。

export const M14_RISK_TEXT =
  "合成概率失败会消耗材料，且产出不保留强化、词条与孔位；每次真实写入前会自动完整备份存档目录";

export const AUCTION_CATEGORY_OPTIONS = [
  { value: "divine_equipment", label: "神圣装备" },
  { value: "black_mist_equipment", label: "黑雾装备" },
  { value: "rune_set", label: "符文套装" },
  { value: "magnificent_rune", label: "宏伟符文" },
  { value: "legendary_rein", label: "传说缰绳" },
  { value: "reveal_stone", label: "开光石" },
  { value: "gold_bar", label: "金条" },
];

export const STEAM_PRICING_OPTIONS = [
  { value: "lowest_listing", label: "最低在售价（买方总价）" },
  { value: "highest_buy_order", label: "最高求购价（不可用时跳过，不降价）" },
];

export const M14_SWITCH_LABELS = {
  gem_cube_enabled: "宝石合成",
  rune_cube_enabled: "符文合成",
  equip_cube_enabled: "装备合成",
  cube_consume_locked: "允许解锁并消耗锁定物品",
  talent_preset_enabled: "天赋预设",
  life_skill_enabled: "生活技能预设",
  auction_upload_enabled: "拍卖行自动上传",
  steam_auto_sell_enabled: "联动 Steam 自动出售",
};

// 判断一次补丁中是否有从 false 变为 true 的风险开关（含 merchant_enabled）。
export function newlyEnabledM14Switches(oldSettings, patch) {
  const old = oldSettings || {};
  const next = patch || {};
  const labels = [];
  for (const [key, label] of Object.entries(M14_SWITCH_LABELS)) {
    if (old[key] !== true && next[key] === true) {
      labels.push(label);
    }
  }
  const oldMerchant = old.merchant_strategy?.merchant_enabled === true;
  const newMerchant = next.merchant_strategy?.merchant_enabled === true;
  if (!oldMerchant && newMerchant) {
    labels.push("神秘商人规划开关");
  }
  return labels;
}

// 客户端预校验（服务端仍强制复核）：false→true 必须 confirmRisk，Steam 出售依赖上传开启。
export function m14SwitchPatchValid(oldSettings, patch, confirmRisk) {
  const old = oldSettings || {};
  const next = { ...old, ...(patch || {}) };
  const mergedUpload =
    patch && "auction_upload_enabled" in patch ? patch.auction_upload_enabled : next.auction_upload_enabled;
  const mergedSteam =
    patch && "steam_auto_sell_enabled" in patch
      ? patch.steam_auto_sell_enabled
      : next.steam_auto_sell_enabled;
  const uploadJustTurnedOff = old.auction_upload_enabled === true && mergedUpload === false;
  if (mergedSteam === true && mergedUpload !== true && !uploadJustTurnedOff) {
    return {
      ok: false,
      reason: "开启联动 Steam 自动出售前必须先开启游戏拍卖行上传",
    };
  }
  const labels = newlyEnabledM14Switches(old, patch);
  if (labels.length > 0 && confirmRisk !== true) {
    return {
      ok: false,
      reason: `开启 ${labels.join("、")} 需要先确认风险`,
    };
  }
  if (patch?.talent_max_points !== undefined) {
    const n = Number(patch.talent_max_points);
    if (!Number.isInteger(n) || n < 1 || n > 70) {
      return { ok: false, reason: "天赋点数上限必须在 1–70 之间" };
    }
  }
  return { ok: true, reason: null };
}

export function formatAuctionCategory(value) {
  const found = AUCTION_CATEGORY_OPTIONS.find((o) => o.value === value);
  return found ? found.label : value || "非七类商品";
}

export function formatUploadState(state) {
  switch (state) {
    case "intent":
      return "已落盘待发送";
    case "sent_unknown":
      return "已发送结果未知（仅核验）";
    case "server_confirmed":
      return "服务器已确认";
    case "done":
      return "双确认完成";
    case "rejected":
      return "已拒绝/未执行";
    default:
      return state || "未知";
  }
}

export function formatOrderState(state) {
  switch (state) {
    case "planned":
      return "已计划（待提交）";
    case "submitting":
      return "提交中（重启只核验）";
    case "pending_confirm":
      return "等待手机确认（非成交/未正式挂牌）";
    case "listed":
      return "已挂牌";
    case "sold":
      return "已售出";
    case "listed_gone":
      return "挂单消失（未确认售出）";
    case "cancelled":
      return "已取消";
    case "failed_verified":
      return "未成功（不自动重发）";
    case "stalled":
      return "需人工核对（停滞）";
    default:
      return state || "未知";
  }
}

export function manualPreviewCounts(preview) {
  const items = Array.isArray(preview?.items) ? preview.items : [];
  const consumed = Array.isArray(preview?.consumed_uids) ? preview.consumed_uids.length : 0;
  let eligible = 0;
  let storage = 0;
  let blocked = 0;
  for (const it of items) {
    if (it?.eligible) {
      eligible += 1;
    } else if (it?.need_retrieve_from_storage) {
      storage += 1;
    } else {
      blocked += 1;
    }
  }
  return {
    total: items.length,
    eligible,
    storage_need_retrieve: storage,
    blocked,
    consumed,
  };
}

// 手动预览是否可提交：存在、未取消、未过期且有至少 1 个可提交背包物品。
export function canSubmitManualPreview(preview, nowMs) {
  if (!preview || typeof preview.preview_id !== "string" || !preview.preview_id) {
    return { ok: false, reason: "尚未生成有效预览" };
  }
  if (preview.cancelled) {
    return { ok: false, reason: "预览已取消" };
  }
  const now = Number.isFinite(nowMs) ? nowMs : Date.now();
  if (!(Number(preview.expires_at_ms) > now)) {
    return { ok: false, reason: "预览已过期（60 秒有效），请重新预览" };
  }
  const counts = manualPreviewCounts(preview);
  if (counts.eligible === 0) {
    return {
      ok: false,
      reason:
        counts.storage_need_retrieve > 0
          ? "选中物品在仓库：请先取回背包后再上架"
          : "没有满足原生可交易条件的选中物品",
    };
  }
  return { ok: true, reason: null };
}

// 构造手动上架预览请求体。selections 形如 [{ container: "inventory"|"storage", index: 0 }]。
export function manualSelectionPayload(selections, alsoSellSteam, autoRetrieveStorage) {
  const list = Array.isArray(selections) ? selections : [];
  const payload = {
    slots: list.map((s) => ({
      container: s.container === "storage" ? "storage" : "inventory",
      index: Number(s.index),
    })),
    also_sell_steam: alsoSellSteam === true,
  };
  if (autoRetrieveStorage === true) {
    payload.auto_retrieve_storage = true;
  }
  return payload;
}

export function merchantPlanSummary(plan) {
  if (!plan) return "尚未查询商人规划";
  const mode = plan.execution_mode === "plan_only" ? "只读规划（不自动购买）" : String(plan.execution_mode);
  const batches = Array.isArray(plan.batches) ? plan.batches.length : 0;
  const reasons = Array.isArray(plan.reasons) && plan.reasons.length > 0 ? `：${plan.reasons[0]}` : "";
  return `${mode} · 状态 ${plan.status || "unknown"} · ${batches} 个批次 · 预计花费 ${plan.total_spent ?? 0} · 预计剩余 ${plan.estimated_remaining_shards ?? 0}${reasons}`;
}

// 把逗号或换行分隔的 key 列表解析为去空白非空数组（UI 文本框输入辅助）。
export function parseKeyList(text) {
  if (typeof text !== "string") return [];
  return text
    .split(/[\s,，;；]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function parseIntClamped(text, min, max, fallback) {
  const n = Number.parseInt(String(text ?? "").trim(), 10);
  if (!Number.isInteger(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}
