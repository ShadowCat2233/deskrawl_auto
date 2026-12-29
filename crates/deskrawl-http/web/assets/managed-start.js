import { normalMaps, storageHint, mapLabel } from "./quick.js";

export function routeMaps(data) {
  return [...normalMaps(data), ...(data?.maps ?? []).filter(m =>
    m.map_type === "Mythic" && m.is_mythic_map && m.map_key)];
}

export function riftCost(m) {
  return (m?.requirements ?? []).map(r =>
    "每次入场需 " + r.required + " 个" + (r.item_name || r.item_asset) + "，持有 " + r.owned).join("，");
}

export function lootText(d) {
  return [d.pickup_in_field && "场中掉落达到 " + d.field_pickup_threshold + " 件时拾取",
    d.pickup_ground && "回城拾取", d.carriage_collect && "收马车",
    d.auto_open_chests && "开箱", d.equip_upgrade?.enabled && "换装",
    "按规则保护", d.disposition?.enabled ? "按品质处理" : "其余存仓"].filter(Boolean).join(" → ");
}

export function targetText(deep, maps) {
  if (!deep?.enabled) return "仅回城整理，不会自动进图";
  const rift = maps.find(m => m.map_key === deep.primary_map_id && m.is_mythic_map);
  if (rift) return "神话裂隙 · 第 " + deep.mythic_start_tier + " 层" +
    (deep.stop_after_return_town ? " · 单次挑战，回城整理后停止" :
      " · 最高 " + deep.mythic_max_tier + " 层，到顶重刷" +
      (deep.mythic_town_every_runs ? "，每 " + deep.mythic_town_every_runs + " 轮回城" : "，不定期回城")) +
    " · " + riftCost(rift);
  const title = id => {
    const map = maps.find(m => m.map_key === id);
    return map ? mapLabel(map) : id || "待选地图";
  };
  if (deep.strategy === "push_map") return "自动推图";
  if (deep.strategy === "cross_difficulty") return "跨难度推进";
  if (deep.strategy === "dual_map") return title(deep.primary_map_id) + " ↔ " + title(deep.secondary_map_id);
  return title(deep.primary_map_id);
}

export function startProblem(view, payload, maps) {
  const d = payload.deep;
  const s = view.state;
  if (!["idle", "paused", "stopped", "observing"].includes(s.status) ||
      (s.status === "observing" && view.settings.deep.enabled)) return "托管状态已变化，请等待当前操作完成。";
  if (s.rolling_back || s.deep?.pending_native || (s.round?.commit && !s.round.outcome)) {
    return "上一轮还有操作待核对，请先查看操作记录，勿重复启动。";
  }
  if (!view.preview?.available) return "请先进入角色，等背包读取完成。";
  if (view.preview.write_refusal) return view.preview.write_refusal;
  if (!d.enabled) return "";
  const rift = maps.find(m => m.map_key === d.primary_map_id && m.is_mythic_map);
  if (d.priority === "mythic_first") return "请在顶部直接选择神话裂隙，核对层数和材料。";
  if (d.strategy === "dual_map" && maps.some(m => m.is_mythic_map && m.map_key === d.secondary_map_id)) return "轮刷副图仅支持普通关卡。";
  if (rift) {
    if (d.strategy !== "single_map" || d.priority !== "none") return "神话裂隙请使用单图模式并关闭其他优先玩法。";
    if (!rift.eligible || !rift.material_ok || rift.is_unavailable || !rift.mythic_max_unlocked_tier ||
        !rift.requirements?.length || rift.requirements.some(r => !r.sufficient || !(r.required > 0) || !(r.owned >= r.required)))
      return "无法确认神话裂隙入场条件，请检查难度和材料。" + riftCost(rift);
    if (!(Number.isInteger(d.mythic_start_tier) && Number.isInteger(d.mythic_max_tier) &&
          d.mythic_start_tier >= 1 && d.mythic_start_tier <= d.mythic_max_tier &&
          d.mythic_max_tier <= Math.min(100, rift.mythic_max_unlocked_tier))) return "层数超出已解锁范围，请重新选择。";
  }
  if (["single_map", "dual_map"].includes(d.strategy)) {
    if (!maps.some(m => m.map_key === d.primary_map_id)) return "所选地图不可用，请刷新后重新选择无需材料的关卡。";
    if (d.strategy === "dual_map" && (d.primary_map_id === d.secondary_map_id ||
        !maps.some(m => m.map_key === d.secondary_map_id))) return "轮刷需要两张不同且可进入的地图。";
  }
  if (view.preview.game?.area === "Combat") return "";
  if (view.preview.readiness) return view.preview.readiness;
  if (view.executor_status?.status !== "available") return view.executor_status?.reason?.detail || "暂时无法自动进图，请检查游戏连接。";
  return "";
}

// 在任何配置写入或停止旧任务之前，重新核对实际角色、目标和背包。
export async function preflight(api, payload, pid) {
  const [state, view] = await Promise.all([api.get("/state"), api.get("/managed")]);
  if (!pid || state.game?.pid !== pid || state.game.status !== "connected") throw Error("连接已变化，请重新连接游戏。");
  if (!state.write_allowed) throw Error(state.write_blockers?.join("；") || "当前角色只允许查看。");
  const d = payload.deep;
  const maps = d.enabled ? routeMaps(await api.get("/farm/overview")) : [];
  const problem = startProblem(view, payload, maps);
  if (problem) throw Error(problem);
  if (d.enabled && (!d.disposition?.enabled || Object.values(d.disposition).includes("deposit"))) {
    const hint = storageHint(await api.get("/storage"));
    if (hint) throw Error(hint);
  }
  return { view, maps };
}

export async function prepareStart(api, view, payload) {
  let status = view.state.status;
  if (status === "observing") {
    const stopped = await api.post("/managed/stop", { rollback: false });
    if (stopped.state.status !== "stopped") throw Error("旧任务还未停止，已取消切换。");
    status = "stopped";
  }
  const switchMode = view.settings.deep.enabled !== payload.deep.enabled;
  if (status === "stopped" || (status === "paused" && switchMode)) {
    const reset = await api.post("/managed/reset");
    if (reset.state.status !== "idle") throw Error("旧任务尚未结束，已取消启动。");
    status = "idle";
  }
  const saved = await api.post("/managed", { settings: payload, confirm_risk: true });
  const actual = saved.settings?.deep;
  if (saved.state.status !== status || saved.settings_pending || !saved.settings?.auto_execute ||
      ["mythic_start_tier","mythic_max_tier","mythic_town_every_runs","stop_after_return_town","priority",
       "pickup_ground","pickup_in_field","carriage_collect","auto_open_chests"].some(k => actual?.[k] !== payload.deep[k]) ||
      actual?.enabled !== payload.deep.enabled || actual.strategy !== payload.deep.strategy ||
      actual.primary_map_id !== payload.deep.primary_map_id || actual.secondary_map_id !== payload.deep.secondary_map_id) {
    throw Error("保存后的刷图方案与所选方案不一致，未启动。请刷新后重新核对。");
  }
  return saved;
}
