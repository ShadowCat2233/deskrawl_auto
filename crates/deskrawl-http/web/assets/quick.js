import { buildStarterRules } from "./presets.js";
import { executorStatusText } from "./managed.js";

export function normalMaps(data) {
  return (data?.maps ?? []).filter(m => m.eligible === true && (m.map_type === "Normal" || m.map_type === "Heroic")
    && !(m.requirements?.length) && !m.is_unavailable && !m.is_locked_in_demo && m.material_ok !== false
    && typeof m.map_key === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(m.map_key));
}

export function mapLabel(m) {
  const stage = m.map_key?.match(/(\d+)$/)?.[1];
  const name = m.name ? m.name + (stage ? " · 第 " + Number(stage) + " 关" : "") : m.map_key;
  const level = m.enemy_min_level;
  return name + (level ? " · 怪物等级 " + level +
    (m.enemy_max_level && m.enemy_max_level !== level ? "–" + m.enemy_max_level : "") : "");
}

export function storageHint(storage) {
  const pages = storage?.layout?.pages?.filter(p => p.unlocked === true);
  if (!pages?.length) return "未能确认可用仓库页，请先查看仓库。";
  const free = pages.reduce((sum, page) => sum + page.free, 0);
  return free > 0 ? "" : "已解锁的 " + pages.length + " 页仓库没有空格。请先取出一些物品，再重新检查。";
}

export function quickSettings({ map, full, minutes }) {
  const farm = !!map;
  if (farm && !/^[A-Za-z0-9_-]{1,64}$/.test(map)) throw Error("请重新选择地图");
  if (![0, 15, 30, 60, 120].includes(minutes)) throw Error("请选择挂机时长");
  if (!["pause", "return_town", "ignore"].includes(full)) throw Error("请选择满包处理方式");
  // 从后端安全默认值开始，避免沿用高级方案里的变卖、开箱、自动换装或重连。
  return {
    action: "deposit", auto_execute: farm, time_budget_minutes: minutes,
    deep: farm ? { enabled: true, strategy: "single_map", primary_map_id: map,
      full_bag: full, pickup_ground: true, carriage_collect: true } : { enabled: false },
  };
}

export function cannotStart(state, view, map) {
  if (state?.game?.status !== "connected") return "请先进入角色，再连接游戏。";
  if (view?.state?.status !== "idle") return "请先处理上一次挂机。";
  if (view.settings_pending) return "上一次设置正在生效，请稍后重试。";
  if (state.write_allowed !== true) return state.write_blockers?.join("；") || "当前只能查看物品。";
  if (!view.preview?.available) return "还没读到角色，请进入游戏后重试。";
  if (view.preview.write_refusal) return view.preview.write_refusal;
  if (map && view.preview.readiness) return "请回到城镇，等游戏保存完毕后再开始。" + view.preview.readiness;
  if (map && view.executor_status?.status !== "available") {
    if (view.executor_status?.reason?.detail?.includes("没有可见")) {
      return "游戏窗口已隐藏。请从托盘或游戏快捷键恢复游戏窗口，再点「重新检查」。";
    }
    return "目前无法自动刷图，可以改选「只提醒我存仓」。" + executorStatusText(view.executor_status);
  }
  return "";
}

export function newRules(store) {
  if (!store.rules?.document) return [];
  return buildStarterRules(store.catalog, store.rules.document.rules.map(r => r.id));
}

// 对话框打开期间角色、地图或托管状态都可能改变。任何一步失败即终止，不重发启动请求。
export async function startQuick(ctx, plan, rules, revision, pid, progress) {
  const { api } = ctx;
  const settings = quickSettings(plan);
  const check = async () => {
    const state = await api.get("/state");
    if (!pid || state.game?.pid !== pid) throw Error("游戏已切换，请重新连接并选择方案。");
    const reason = cannotStart(state, await api.get("/managed"), plan.map);
    if (reason) throw Error(reason);
    if (plan.map) {
      const hint = storageHint(await api.get("/storage"));
      if (hint) throw Error(hint);
    }
  };
  await check();
  if (plan.map && !normalMaps(await api.get("/farm/overview")).some(m => m.map_key === plan.map)) {
    throw Error("当前角色已无法进入所选地图，请刷新地图列表。");
  }
  if ((await api.get("/rules")).revision !== revision) throw Error("保护规则已变化，请重新核对。");
  if (rules.length) {
    await api.post("/rules/import", { mode: "append", expected_revision: revision,
      document: { schema: 1, affix_capacity: {}, rules } });
    progress("已添加保护规则。");
    await ctx.loadRules();
    await ctx.loadSnapshot();
    await check();
  }
  const saved = await api.post("/managed", { settings, confirm_risk: !!plan.map });
  progress("挂机设置已保存。");
  if (saved?.state?.status !== "idle" || saved.settings_pending) throw Error("托管状态已变化，请检查当前方案。");
  if (saved.settings?.action !== "deposit" || !!saved.settings?.auto_execute !== !!plan.map ||
      !!saved.settings?.deep?.enabled !== !!plan.map ||
      (plan.map && saved.settings.deep.primary_map_id !== plan.map)) throw Error("保存结果和所选方案不同，请重新核对。");
  if (plan.map) {
    const confirmed = await api.post("/managed/drag-confirm", { confirmed: true });
    if (!confirmed?.drag_confirmed) throw Error("未能确认拖拽状态。");
  }
  return api.post("/managed/run");
}
