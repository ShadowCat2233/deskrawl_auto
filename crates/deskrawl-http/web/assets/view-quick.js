import { button, confirmDialog, el, field, replace, select } from "./dom.js";
import { managedActions, managedStatusText } from "./managed.js";
import { cannotStart, newRules, normalMaps, startQuick, mapLabel as label, storageHint } from "./quick.js";

const modes = [
  { value: "pause", label: "暂停，等我手动整理" },
  { value: "return_town", label: "提前回城存仓，再刷原地图" },
  { value: "ignore", label: "打完这张图再整理" },
];
const note = (text, type = "muted small") => el("p", { class: type, text });
const card = (text, ...nodes) => el("section", { class: "card quick-card" }, el("h2", { text }), ...nodes);
const row = (...nodes) => el("div", { class: "button-row" }, ...nodes);
const main = (name, fn, disabled = false) => button(name, fn, { kind: "primary", disabled });
const why = e => e?.info?.message || e?.message || "请检查连接后重试。";
export function createQuick(ctx, root) {
  const { store, api } = ctx;
  let visible = false, busy = false, generation = 0, timer, view, maps = [], mapError, error = "";
  let storage, plan, session, skipped = new Set();
  const advanced = () => ctx.navigate("auto", "managed");
  const refresh = () => load(true);
  const message = () => error ? note(error, "banner banner-error") : null;

  async function load(withMaps) {
    if (!visible || busy) return;
    clearTimeout(timer);
    const token = ++generation;
    const pid = store.state?.game?.pid;
    if (session !== pid) {
      session = pid;
      storage = null;
      maps = [];
      plan = null;
      skipped.clear();
      error = "";
    }
    try {
      const result = await api.get("/managed");
      if (token !== generation) return;
      view = result;
      if ((withMaps || !plan) && ctx.connected() && (view.state.status === "idle" || (!maps.length && withMaps))) {
        mapError = "";
        try {
          const [data, layout] = await Promise.all([api.get("/farm/overview"), api.get("/storage").catch(() => null)]);
          if (token !== generation) return;
          storage = layout;
          maps = normalMaps(data);
        } catch (e) {
          if (token !== generation) return;
          maps = [];
          mapError = why(e);
        }
        if (!plan) {
          const deep = view.settings?.deep;
          const previous = maps.find(m => deep?.enabled && m.map_key === deep.primary_map_id);
          plan = { map: previous?.map_key ?? maps[0]?.map_key ?? "", minutes: 30,
            full: previous && modes.some(m => m.value === deep.full_bag) ? deep.full_bag : "pause" };
        } else if (plan.map && !maps.some(m => m.map_key === plan.map)) {
          plan.map = "";
          mapError ||= "上次选择的地图现在不可用，请重新选择。";
        }
      }
      if (token === generation) render();
    } catch (e) {
      if (token === generation) replace(root, card("暂时无法读取挂机状态", note(why(e)), button("重新读取", refresh)));
    }
  }

  async function act(action) {
    if (busy) return;
    busy = true;
    ++generation;
    clearTimeout(timer);
    error = "";
    replace(root, card("正在处理，请稍候…"));
    try { await action(); }
    catch (e) { error += why(e); }
    finally { busy = false; await refresh(); }
  }

  async function begin() {
    if (busy) return;
    const selected = { ...plan };
    const pid = session;
    const revision = store.rules?.revision;
    const add = newRules(store).filter(r => !skipped.has(r.id));
    const target = maps.find(m => m.map_key === selected.map);
    const duration = selected.minutes ? selected.minutes + " 分钟" : "直到手动停止";
    const ok = await confirmDialog({
      title: target ? "确认开始自动挂机？" : "确认开启回城提醒？",
      body: [
        target ? label(target) + " · " + duration + "。满包时" + modes.find(m => m.value === selected.full).label + "。"
          : "回城时按规则加锁并提醒你手动存仓。时长：" + duration + "。",
        target ? "会自动进图、拾取、收取马车、加锁并存仓。提前回城可能中断战斗。" : null,
        add.length ? "将添加并保存：" + add.map(r => r.name).join("、") + "。已有规则保留。" : "沿用已有保护规则。",
        "将替换已保存的托管设置，包括高级选项。此方案不会出售、分解、开箱或换装。",
        "自动操作可能违反游戏规则，存在账号和存档风险。在线存档无法通过本机备份恢复。",
        target ? "请确认没有拖动物品。运行中不要手动整理背包。" : null,
      ].filter(Boolean),
      confirmText: target ? "我未拖动物品，确认开始" : "确认开启提醒", danger: true,
    });
    if (!ok || !visible || pid !== session) return;
    await act(async () => {
      await startQuick(ctx, selected, add, revision, pid, step => { error += step; });
      error = "";
    });
  }

  async function resume() {
    const saved = view.settings;
    const pid = session;
    const ok = await confirmDialog({
      title: "继续当前挂机？",
      body: ["请确认背包有空格，当前没有拖动物品。将按已保存的存仓方案继续。", "自动操作存在账号和存档风险。"],
      confirmText: "确认继续", danger: true,
    });
    if (!ok || !visible || pid !== session) return;
    await act(async () => {
      const fresh = await api.get("/managed");
      const state = await api.get("/state");
      if (state.game?.pid !== pid || !state.write_allowed || fresh.state.status !== "paused" ||
          fresh.settings_pending || JSON.stringify(fresh.settings) !== JSON.stringify(saved)) {
        throw Error("角色、权限或方案已变化，请核对后再继续。");
      }
      if (saved.auto_execute) {
        const hint = storageHint(await api.get("/storage"));
        if (hint) throw Error(hint);
      }
      if (saved.auto_execute) await api.post("/managed/drag-confirm", { confirmed: true });
      await api.post("/managed/run");
    });
  }

  function progress() {
    const state = view.state;
    const actions = managedActions(state);
    const stopped = state.status === "stopped";
    const send = (path, body) => act(() => api.post("/managed/" + path, body));
    const unsafe = state.stop === "executor_unknown" || view.receipts?.some(r => r.check_game);
    const deep = view.settings.deep;
    const simple = !unsafe && view.settings.action === "deposit" && !view.settings_pending &&
      (!deep?.enabled || (deep.strategy === "single_map" && !deep.disposition?.enabled &&
        !deep.equip_upgrade?.enabled && !deep.auto_reconnect && !deep.auto_open_chests && !deep.observe_stars));
    const target = maps.find(m => m.map_key === deep?.primary_map_id);
    const townSteps = ["检查地面掉落", "收取马车", "检查宝箱设置", "检查装备", "按规则加锁并存仓", "准备下一轮"];
    const town = state.status === "town_native_prep";
    replace(root, card(state.status === "town_native_prep" ? "回城整理背包中" : managedStatusText(state.status),
      note((target ? label(target) + " · " : "") + "已完成 " + (state.cycles ?? 0) + " 轮"),
      town ? note(townSteps[state.deep?.town_prep_step] || "正在整理，请稍候。", "banner") : null,
      state.reason ? note(state.reason, "banner banner-warn") : null,
      unsafe ? note("上次操作结果不明，请先核对游戏物品。", "banner banner-error") : null,
      state.status === "awaiting_user" && view.settings.action === "deposit" ? note("现在请在游戏的仓库里点「全部存入」。", "banner") : null,
      view.step ? note(view.step) : null, message(),
      row(actions.canPause ? main("暂停", () => send("pause")) : null,
        state.status === "paused" ? simple ? main("继续挂机", resume, !ctx.connected()) : main("检查高级方案", advanced) : null,
        actions.canStop ? button("停止挂机", () => send("stop", { rollback: false }), { kind: "danger-ghost" }) : null,
        stopped ? main("重新设置挂机", async () => {
          if (!unsafe || await confirmDialog({ title: "已核对游戏里的物品？", body: ["重置不会撤销上次操作。"] })) send("reset");
        }) : null,
        state.status === "paused" ? button("查看仓库", () => ctx.navigate("items", "storage")) : null,
        button("查看详情与控制", advanced))));
  }

  function render() {
    clearTimeout(timer);
    if (!visible || busy || !view) return;
    if (view.state.status !== "idle") {
      progress();
      if (view.state.status !== "stopped") timer = setTimeout(() => load(false), 2500);
      return;
    }
    if (!ctx.connected()) {
      replace(root, card("先连接游戏", note("进入角色后，回首页连接助手，就能在这里选择地图。"),
        main("回首页连接", () => ctx.navigate("home"))));
      return;
    }
    if (!plan) return;
    const farm = !!plan.map;
    const choices = maps.map(m => ({ value: m.map_key, label: label(m) }));
    choices.push({ value: "", label: "只提醒我存仓，不自动进图" });
    const control = select(choices, plan.map, value => { plan.map = value; render(); });
    const duration = select([15, 30, 60, 120, 0].map(n => ({ value: String(n), label: n ? n + " 分钟" : "直到手动停止" })),
      String(plan.minutes), v => { plan.minutes = Number(v); });
    const rules = newRules(store);
    const enabled = (store.rules?.document?.rules ?? []).filter(r => r.enabled);
    const protection = rules.map(r => {
      const box = el("input", { type: "checkbox", checked: !skipped.has(r.id),
        on: { change: () => box.checked ? skipped.delete(r.id) : skipped.add(r.id) } });
      return el("label", { class: "quick-choice" }, box, el("span", { text: r.name }));
    });
    const full = farm && storageHint(storage);
    const reason = !store.rules?.document ? "保护规则未读取，请重新读取。" : cannotStart(store.state, view, plan.map) || full;
    replace(root,
      el("div", { class: "quick-grid" },
        card("1　想刷哪里？", field("当前难度的普通地图", control),
          note(maps.length ? "只列无需入场材料的普通关卡，按收益推荐排序。" : "暂时没有可选地图。回城后刷新，或先用存仓提醒。"),
          mapError ? note(mapError, "banner banner-warn") : null,
          row(button("刷新地图", refresh), button("查看刷图收益", () => ctx.navigate("auto", "farm")))),
        card("2　怎么处理背包？",
          farm ? field("背包满时", select(modes, plan.full, v => { plan.full = v; })) : note("回城后助手会按规则加锁。收到提示时，在游戏里手动点「全部存入」。"),
          field("运行时长", duration), farm ? note("正常回城会自动拾取、收取马车并存仓。提前回城可能中断战斗。") : null),
        card("3　哪些物品要保留？",
          enabled.length ? note("已启用：" + enabled.map(r => r.name).join("、")) : note("当前没有启用自定义规则。"),
          rules.length ? note("开始时添加勾选的规则，以后也会保留。") : null,
          ...protection, button("管理装备保护", () => ctx.navigate("rules", "rules")))),
      card(farm ? "自动刷图 · 只存仓" : "手动刷图 · 回城提醒",
        note("不会出售、分解、开箱或换装。开始前还会请你确认。"),
        reason ? note(reason, "banner banner-warn") : null, message(),
        row(main(farm ? "开始挂机" : "开启存仓提醒", begin, !!reason),
          reason ? button("重新检查", async () => { await ctx.loadState(); await ctx.loadRules(); await refresh(); }) : null,
          full ? button("去整理仓库", () => ctx.navigate("items", "storage")) : null,
          reason && store.state?.writes?.online ? button("查看在线角色设置", () => ctx.navigate("settings", "general")) : null)));
  }

  ctx.onChange(change => {
    if (!visible || busy) return;
    if (change === "state" && session !== store.state?.game?.pid) refresh();
    else if (change === "managed" && view?.state?.status === "idle") load(false);
    else if (change === "rules" || change === "catalog") render();
  });
  return {
    show() { visible = true; replace(root, card("正在读取角色和地图…")); refresh(); },
    hide() { visible = false; ++generation; clearTimeout(timer); },
  };
}
