// 挂机台主视图（「一键挂机」主控台）：
// 打开自动连游戏，一屏完成「选图/策略 → 选保留与清包 → 一键开跑」，运行中自动切换为实时进度看板。

import { ensureDragReady, ensureQuickConsent, enableOnlineWrites } from "./consent.js";
import {
  CLEANUP_PRESETS,
  DURATION_OPTIONS,
  FARM_MODES,
  FULL_BAG_MODES,
  buildDashboardManagedSettings,
  defaultDashboardPlan,
  diagnoseDashboardBlocker,
  mapLabel,
  normalMaps,
} from "./dashboard.js";
import { button, el, field, icon, replace, select, toast } from "./dom.js";
import { isActive, managedActions, managedStatusText } from "./managed.js";
import { buildStarterRules } from "./presets.js";

const DISP_OPTIONS = [
  { value: "keep", label: "保留" },
  { value: "deposit", label: "存仓" },
  { value: "sell", label: "出售" },
  { value: "salvage", label: "分解" },
];
const DIVINE_OPTIONS = [
  { value: "keep", label: "保留" },
  { value: "deposit", label: "存仓" },
];
const TOWN_STEPS = ["拾取地面掉落", "收取马车物品", "处理宝箱", "检查换装", "锁定并清理背包", "准备下一轮"];

const why = (e) => e?.info?.message || e?.message || "操作未完成，请稍后重试。";

export function createHome(ctx, root) {
  const { store, api } = ctx;
  let visible = true;
  let busy = false;
  let launched = false;
  let generation = 0;
  let pollTimer = null;
  let managedView = null;
  let maps = [];
  let mapError = "";
  let plan = null;
  let sessionPid = null;
  let actionError = "";
  const skippedStarterIds = new Set();

  async function requestGameAction(node, path) {
    if (busy) return;
    busy = true;
    render();
    try {
      await ctx.run(node, async () => {
        if (path === "/game/launch") {
          await api.post(path, { confirm: true });
          launched = true;
          toast("已请求 Steam 启动游戏，进入角色后会自动或手动连接。", "ok");
        } else {
          await api.post(path);
        }
      });
    } finally {
      busy = false;
      render();
    }
  }

  async function loadDashboardData(withMaps = false) {
    if (!visible || busy) return;
    clearTimeout(pollTimer);
    const token = ++generation;
    const pid = store.state?.game?.pid ?? null;
    if (sessionPid !== pid) {
      sessionPid = pid;
      maps = [];
      plan = null;
      mapError = "";
      actionError = "";
      skippedStarterIds.clear();
    }
    if (!ctx.connected()) {
      managedView = null;
      render();
      return;
    }
    try {
      const m = await api.get("/managed");
      if (token !== generation) return;
      managedView = m;
      if ((withMaps || !plan) && (m?.state?.status === "idle" || !maps.length)) {
        mapError = "";
        try {
          const [overview] = await Promise.all([
            api.get("/farm/overview"),
            store.storage ? Promise.resolve() : ctx.loadStorage().catch(() => null),
          ]);
          if (token !== generation) return;
          maps = normalMaps(overview);
        } catch (err) {
          if (token !== generation) return;
          maps = [];
          mapError = why(err);
        }
        if (!plan) {
          plan = defaultDashboardPlan(managedView?.settings, maps);
        } else if (plan.mode === "single_map" && plan.map && !maps.some((x) => x.map_key === plan.map)) {
          plan.map = maps[0]?.map_key ?? "";
        }
      }
      if (token === generation) {
        render();
        const st = managedView?.state?.status;
        if (st && st !== "idle" && st !== "stopped") {
          pollTimer = setTimeout(() => loadDashboardData(false), 2000);
        }
      }
    } catch (err) {
      if (token === generation) {
        actionError = why(err);
        render();
      }
    }
  }

  async function runManagedAction(fn) {
    if (busy) return;
    busy = true;
    ++generation;
    clearTimeout(pollTimer);
    actionError = "";
    render();
    try {
      await fn();
    } catch (err) {
      actionError = why(err);
      toast(actionError, "error");
    } finally {
      busy = false;
      await loadDashboardData(true);
    }
  }

  async function startOneClickFarm() {
    if (busy || !plan) return;
    const targetMap = maps.find((m) => m.map_key === plan.map);
    const modeObj = FARM_MODES.find((m) => m.value === plan.mode);
    const cleanupObj = CLEANUP_PRESETS.find((p) => p.id === plan.cleanupPreset);
    const actionLabel =
      plan.mode === "single_map" && targetMap
        ? `自动刷图「${mapLabel(targetMap)}」`
        : modeObj?.label || "自动挂机";
    const ok = await ensureQuickConsent({
      actionName: actionLabel,
      details: [`清包方式：${cleanupObj?.label || "全存仓库"}。运行中可随时点“暂停”或“停止”。`],
    });
    if (!ok) return;

    await runManagedAction(async () => {
      // 1. 自动添加勾选的新手推荐保护规则（如果当前还没启用规则或用户保留了勾选）。
      const existingRules = store.rules?.document?.rules ?? [];
      const candidates = buildStarterRules(
        store.catalog,
        existingRules.map((r) => r.id),
      ).filter((r) => !skippedStarterIds.has(r.id));
      if (existingRules.filter((r) => r.enabled).length === 0 && candidates.length > 0 && store.rules?.revision != null) {
        await api.post("/rules/import", {
          mode: "append",
          expected_revision: store.rules.revision,
          document: { schema: 1, affix_capacity: {}, rules: candidates },
        });
        await ctx.loadRules();
        await ctx.loadSnapshot();
      }

      // 2. 构建完整托管配置并自动写入（带 confirm_risk: true）。
      const effectivePlan = { ...plan };
      const settings = buildDashboardManagedSettings(effectivePlan, managedView?.settings);
      // 若首次使用且尚未完成首轮存仓校准，先用纯存仓模式完成第一轮以通过后端首次校验，避免报错拒绝。
      if (effectivePlan.mode !== "town_only" && effectivePlan.cleanupPreset !== "deposit_all" && managedView?.bulk_applied_before === false) {
        settings.deep.disposition = { ...settings.deep.disposition, enabled: false };
        toast("首次挂机将先以「全存仓库」完成安全校准，后续轮次即可自由出售/分解。", "info");
      }
      await api.post("/managed", { settings, confirm_risk: true });

      // 3. 自动确认拖拽状态并直接启动。
      await ensureDragReady(api);
      await api.post("/managed/run");
      toast("已开始自动挂机！随时可以暂停或停止。", "ok");
    });
  }

  async function resumeOneClick() {
    await runManagedAction(async () => {
      await ensureDragReady(api);
      await api.post("/managed/run");
      toast("已继续挂机。", "ok");
    });
  }

  function renderDisconnected() {
    const status = store.state?.game?.status;
    const connecting = status === "connecting";
    const failed = status === "failed";
    const isBusy = busy || connecting || store.state?.operation?.status === "running";

    const hero = el(
      "section",
      { class: "card dash-hero" },
      el(
        "div",
        { class: "dash-hero-head" },
        el("span", { class: "dash-hero-icon" }, icon("plug")),
        el(
          "div",
          {},
          el("h2", {
            class: "home-hero-title",
            text: connecting
              ? "正在连接 Deskrawl…"
              : launched
                ? "已请求启动游戏，进入角色后点连接"
                : failed
                  ? "未检测到游戏或尚未进入角色"
                  : "打开游戏进入角色，一键开启挂机",
          }),
          el("p", {
            class: "home-hero-desc muted",
            text: connecting
              ? "正在读取角色与背包数据，请稍候片刻。"
              : "先在 Deskrawl 里选好角色并进入游戏画面，然后点击下方「连接游戏」。",
          }),
        ),
      ),
      el(
        "div",
        { class: "button-row" },
        button(
          connecting ? "连接中…" : failed ? "重新连接游戏" : "连接游戏",
          (e) => requestGameAction(e.currentTarget, "/game/connect"),
          { iconName: "plug", kind: "primary", disabled: isBusy },
        ),
        !connecting && !launched
          ? button("还没开游戏？用 Steam 启动", (e) => requestGameAction(e.currentTarget, "/game/launch"), {
              disabled: isBusy,
            })
          : null,
      ),
    );

    const steps = el(
      "section",
      { class: "dash-steps" },
      stepTile("1", "进入游戏主城", "打开 Deskrawl 并进入任意角色，助手启动时会自动尝试连接"),
      stepTile("2", "选地图与清包方式", "一屏勾选要刷的地图、保留哪些装备、其余存仓/卖/分解"),
      stepTile("3", "一键开始挂机", "自动拾取、收马车、锁装备、清背包，每次写入前自动备份存档"),
    );

    replace(root, hero, steps);
  }

  function stepTile(num, title, desc) {
    return el(
      "div",
      { class: "card dash-step-tile" },
      el("span", { class: "dash-step-num", text: num }),
      el("strong", { text: title }),
      el("p", { class: "muted small", text: desc }),
    );
  }

  function renderActiveRun() {
    const state = managedView?.state ?? { status: store.state?.managed?.state || "executing" };
    const status = state.status;
    const actions = managedActions(state);
    const deep = managedView?.settings?.deep;
    const target = maps.find((m) => m.map_key === deep?.primary_map_id);
    const unsafe = state.stop === "executor_unknown" || managedView?.receipts?.some((r) => r?.check_game);
    const inTownPrep = status === "town_native_prep";
    const stepText = inTownPrep ? TOWN_STEPS[state.deep?.town_prep_step] || "正在整理背包…" : managedView?.step || "";

    const primaryTitle =
      status === "paused"
        ? "挂机已暂停"
        : status === "stopped"
          ? "本次挂机已结束"
          : status === "awaiting_user"
            ? "等待你在游戏中操作"
            : inTownPrep
              ? "正在回城整理背包"
              : managedStatusText(status);

    replace(
      root,
      el(
        "section",
        { class: "card dash-running-card", attrs: { "aria-live": "polite" } },
        el(
          "div",
          { class: "dash-running-head" },
          el(
            "div",
            {},
            el("span", { class: "status-pill", data: { status }, text: managedStatusText(status) }),
            el("h2", { class: "home-hero-title", text: primaryTitle }),
          ),
          el(
            "div",
            { class: "dash-stat-pills" },
            target ? el("span", { class: "badge", text: `地图：${mapLabel(target)}` }) : null,
            el("span", { class: "badge", text: `已完成 ${state.cycles ?? 0} 轮` }),
          ),
        ),
        stepText ? el("p", { class: "managed-step", text: stepText }) : null,
        state.reason ? el("p", { class: "banner banner-warn", text: state.reason }) : null,
        unsafe
          ? el("p", { class: "banner banner-error", text: "上次自动动作结果未确认，请先切到游戏看一眼背包和仓库再继续。" })
          : null,
        status === "awaiting_user" && managedView?.settings?.action === "deposit"
          ? el("p", { class: "banner", text: "装备已锁好！请在游戏仓库里点一下「全部存入」。" })
          : null,
        actionError ? el("p", { class: "banner banner-error", text: actionError }) : null,
        el(
          "div",
          { class: "button-row" },
          actions.canPause
            ? button("暂停挂机", () => runManagedAction(() => api.post("/managed/pause")), { kind: "primary", disabled: busy })
            : null,
          status === "paused"
            ? button("继续挂机", resumeOneClick, { kind: "primary", disabled: busy || !ctx.connected() })
            : null,
          isActive(status) && deep?.enabled
            ? button("回城整理后停止", () => runManagedAction(() => api.post("/managed/return-stop")), { disabled: busy })
            : null,
          actions.canStop
            ? button("立即停止", () => runManagedAction(() => api.post("/managed/stop", { rollback: false })), {
                kind: "danger-ghost",
                disabled: busy,
              })
            : null,
          status === "stopped"
            ? button("返回配置新挂机", () => runManagedAction(() => api.post("/managed/reset")), {
                kind: "primary",
                disabled: busy,
              })
            : null,
          button("查看背包", () => ctx.navigate("items", "inventory")),
          button("高级策略详情", () => ctx.navigate("home", "managed"), { kind: "ghost" }),
        ),
      ),
    );
  }

  function renderDashboard() {
    const state = store.state;
    const containers = store.snapshot?.snapshot?.containers;
    const countUsed = (kind) => containers?.find((c) => c.kind === kind && c.available)?.slots?.filter((s) => s?.item != null).length;
    const countTotal = (kind) => containers?.find((c) => c.kind === kind && c.available)?.slots?.length;
    const invUsed = countUsed("inventory");
    const invTotal = countTotal("inventory");
    const freeStorage = store.storage?.layout?.pages
      ?.filter((p) => p.unlocked)
      .reduce((sum, p) => sum + (p.free ?? 0), 0);

    const rules = store.rules?.document?.rules ?? [];
    const enabledRules = rules.filter((r) => r.enabled);
    const starterCandidates = store.rules
      ? buildStarterRules(
          store.catalog,
          rules.map((r) => r.id),
        )
      : [];

    if (!plan) {
      plan = defaultDashboardPlan(managedView?.settings, maps);
    }

    const hero = store.character?.hero;
    const onlineReadOnly = state?.write_allowed !== true && state?.writes?.online === true;

    // 顶部角色快览栏
    const summaryStrip = el(
      "section",
      { class: "card dash-summary-strip" },
      el(
        "div",
        { class: "dash-metrics" },
        el(
          "div",
          { class: "dash-metric" },
          el("span", { class: "muted small", text: "角色" }),
          el("strong", {
            text: hero?.level != null ? `${hero.class?.label || hero.class?.name || "角色"} · Lv ${hero.level}` : "已连接角色",
          }),
        ),
        el(
          "div",
          { class: "dash-metric" },
          el("span", { class: "muted small", text: "背包占用" }),
          el("strong", { text: invTotal != null ? `${invUsed ?? 0} / ${invTotal} 格` : "读取中…" }),
        ),
        el(
          "div",
          { class: "dash-metric" },
          el("span", { class: "muted small", text: "可用仓库空位" }),
          el("strong", { text: freeStorage != null ? `${freeStorage} 格` : "读取中…" }),
        ),
        el(
          "div",
          { class: "dash-metric" },
          el("span", { class: "muted small", text: "保护规则" }),
          el("strong", { text: enabledRules.length ? `已启用 ${enabledRules.length} 条` : `预设 ${starterCandidates.length} 条待生效` }),
        ),
      ),
      el(
        "div",
        { class: "button-row" },
        onlineReadOnly
          ? button("开启在线角色操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
          : null,
        button("查看背包", () => ctx.navigate("items", "inventory")),
        button("整理仓库", () => ctx.navigate("items", "storage")),
      ),
    );

    // 卡片 1：刷图方式与地图
    const modeButtons = el(
      "div",
      { class: "dash-mode-grid", attrs: { role: "radiogroup", "aria-label": "挂机模式" } },
      ...FARM_MODES.map((m) =>
        el(
          "button",
          {
            type: "button",
            class: ["dash-option-card", plan.mode === m.value && "is-selected"],
            attrs: { role: "radio", "aria-checked": plan.mode === m.value ? "true" : "false" },
            on: {
              click: () => {
                plan.mode = m.value;
                render();
              },
            },
          },
          el("strong", { text: m.label }),
          el("span", { class: "muted small", text: m.desc }),
        ),
      ),
    );

    const mapChoices = maps.length
      ? maps.map((m) => ({ value: m.map_key, label: mapLabel(m) }))
      : [{ value: "", label: "暂无可选地图（请回城后点刷新）" }];
    const mapSelect = select(mapChoices, plan.map, (v) => {
      plan.map = v;
      render();
    });
    const durationSelect = select(DURATION_OPTIONS, String(plan.minutes), (v) => {
      plan.minutes = Number(v);
      render();
    });
    const fullBagSelect = select(FULL_BAG_MODES, plan.fullBag, (v) => {
      plan.fullBag = v;
      render();
    });

    const cardMap = el(
      "section",
      { class: "card dash-panel-card" },
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "1. 怎么刷图？" }),
        button("刷新地图", () => loadDashboardData(true), { iconName: "refresh", kind: "ghost", disabled: busy }),
      ),
      modeButtons,
      plan.mode === "single_map"
        ? field("选择地图（按收益推荐排序）", mapSelect, mapError || undefined)
        : null,
      el(
        "div",
        { class: "dash-inline-fields" },
        field("挂机时长", durationSelect),
        plan.mode !== "town_only" ? field("背包满时", fullBagSelect) : null,
      ),
    );

    // 卡片 2：保留规则 + 清包方案 + 常用增强
    const cleanupGrid = el(
      "div",
      { class: "dash-cleanup-grid", attrs: { role: "radiogroup", "aria-label": "未锁定装备清包方式" } },
      ...CLEANUP_PRESETS.map((p) =>
        el(
          "button",
          {
            type: "button",
            class: ["dash-option-card", plan.cleanupPreset === p.id && "is-selected"],
            attrs: { role: "radio", "aria-checked": plan.cleanupPreset === p.id ? "true" : "false" },
            on: {
              click: () => {
                plan.cleanupPreset = p.id;
                render();
              },
            },
          },
          el("strong", { text: p.label }),
          el("span", { class: "muted small", text: p.desc }),
        ),
      ),
    );

    const customDispBox =
      plan.mode !== "town_only" && plan.cleanupPreset === "custom"
        ? el(
            "div",
            { class: "dash-custom-disp" },
            field("普通", select(DISP_OPTIONS, plan.customDisposition.common, (v) => { plan.customDisposition.common = v; })),
            field("优秀", select(DISP_OPTIONS, plan.customDisposition.uncommon, (v) => { plan.customDisposition.uncommon = v; })),
            field("稀有", select(DISP_OPTIONS, plan.customDisposition.rare, (v) => { plan.customDisposition.rare = v; })),
            field("传奇", select(DISP_OPTIONS, plan.customDisposition.legendary, (v) => { plan.customDisposition.legendary = v; })),
            field("神圣", select(DIVINE_OPTIONS, plan.customDisposition.divine, (v) => { plan.customDisposition.divine = v; })),
          )
        : null;

    const pickupCb = el("input", {
      type: "checkbox",
      checked: plan.pickupGround,
      on: { change: (e) => { plan.pickupGround = e.target.checked; plan.carriageCollect = e.target.checked; } },
    });
    const autoEquipCb = el("input", {
      type: "checkbox",
      checked: plan.autoEquip,
      on: { change: (e) => { plan.autoEquip = e.target.checked; } },
    });
    const autoChestCb = el("input", {
      type: "checkbox",
      checked: plan.autoChests,
      on: { change: (e) => { plan.autoChests = e.target.checked; } },
    });

    const starterBox =
      enabledRules.length === 0 && starterCandidates.length > 0
        ? el(
            "div",
            { class: "dash-starter-rules" },
            el("p", { class: "small", text: "开箱自动保护以下装备（开始挂机时自动保存生效）：" }),
            el(
              "div",
              { class: "dash-check-chips" },
              ...starterCandidates.map((r) => {
                const box = el("input", {
                  type: "checkbox",
                  checked: !skippedStarterIds.has(r.id),
                  on: {
                    change: () => {
                      if (box.checked) skippedStarterIds.delete(r.id);
                      else skippedStarterIds.add(r.id);
                    },
                  },
                });
                return el("label", { class: "quick-choice" }, box, el("span", { text: r.name }));
              }),
            ),
          )
        : el(
            "div",
            { class: "dash-rules-summary" },
            el("span", {
              class: "small",
              text: enabledRules.length
                ? `已开启 ${enabledRules.length} 条保护规则：${enabledRules.slice(0, 4).map((r) => r.name).join("、")}${enabledRules.length > 4 ? "…" : ""}`
                : "神圣/黑雾装备、金条、高阶符文等已内置永久防误删保护。",
            }),
            button("调整保护规则", () => ctx.navigate("rules", "rules"), { kind: "ghost" }),
          );

    const cardEquip = el(
      "section",
      { class: "card dash-panel-card" },
      el("h2", { text: "2. 装备怎么留、怎么清？" }),
      starterBox,
      plan.mode !== "town_only"
        ? el(
            "div",
            { class: "stack" },
            el("p", { class: "small muted", text: "其余未锁定物品如何清理：" }),
            cleanupGrid,
            customDispBox,
            el(
              "div",
              { class: "dash-toggles" },
              el("label", { class: "check" }, pickupCb, el("span", { text: "自动拾取掉落并收取马车" })),
              el("label", { class: "check" }, autoEquipCb, el("span", { text: "遇到更强装备自动换装" })),
              el("label", { class: "check" }, autoChestCb, el("span", { text: "回城自动开宝箱" })),
            ),
          )
        : el("p", { class: "muted small", text: "回城后助手会自动锁定符合保护规则的装备，并将未锁定物品全部存入仓库。" }),
    );

    // 底部一键开跑行动条
    const blocker = diagnoseDashboardBlocker({
      state,
      managedView,
      storage: store.storage,
      plan,
    });
    const hardBlocked = Boolean(blocker && !blocker.softWarning);

    const targetMap = maps.find((m) => m.map_key === plan.map);
    const cleanupLabel = CLEANUP_PRESETS.find((p) => p.id === plan.cleanupPreset)?.label || "全存仓库";
    const summaryLine =
      plan.mode === "town_only"
        ? `仅自动整理 · ${plan.minutes ? `${plan.minutes} 分钟` : "持续运行"} · 回城自动加锁并存仓`
        : `${plan.mode === "push_map" ? "自动推图" : targetMap ? mapLabel(targetMap) : "未选地图"} · ${
            plan.minutes ? `${plan.minutes} 分钟` : "持续运行"
          } · ${cleanupLabel}`;

    const fixButton =
      blocker?.action === "enable_online"
        ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
        : blocker?.action === "open_storage"
          ? button("去整理仓库", () => ctx.navigate("items", "storage"))
          : blocker?.action === "refresh"
            ? button("重新检查", async () => {
                await ctx.loadState();
                await ctx.loadStorage();
                await loadDashboardData(true);
              })
            : null;

    const launchBar = el(
      "section",
      { class: "card dash-launch-bar" },
      el(
        "div",
        { class: "dash-launch-info" },
        el("strong", { text: summaryLine }),
        blocker
          ? el("p", { class: blocker.softWarning ? "banner small" : "banner banner-warn small", text: blocker.message })
          : el("p", { class: "muted small", text: "准备就绪！每次修改装备前自动备份本地存档，随时可暂停或停止。" }),
        actionError ? el("p", { class: "banner banner-error small", text: actionError }) : null,
      ),
      el(
        "div",
        { class: "button-row" },
        fixButton,
        button(
          busy ? "正在启动…" : plan.mode === "town_only" ? "一键开启自动整理" : "一键开始挂机",
          startOneClickFarm,
          { iconName: "cpu", kind: "primary", disabled: busy || hardBlocked },
        ),
      ),
    );

    replace(
      root,
      summaryStrip,
      el("div", { class: "dash-main-grid" }, cardMap, cardEquip),
      launchBar,
    );
  }

  function render() {
    if (!visible) return;
    const status = store.state?.game?.status;
    const managedState = managedView?.state?.status ?? store.state?.managed?.state;
    if (status !== "connected") {
      renderDisconnected();
      return;
    }
    if (managedState && managedState !== "idle") {
      renderActiveRun();
      return;
    }
    if (!store.snapshot?.snapshot?.containers) {
      replace(
        root,
        el(
          "section",
          { class: "card dash-hero" },
          el("h2", { class: "home-hero-title", text: store.snapshotError ? "暂时读不到背包" : "已连接游戏，正在读取角色数据…" }),
          el("p", { class: "muted", text: "请确认游戏内已进入角色画面。" }),
          el(
            "div",
            { class: "button-row" },
            button("重新读取", (e) => requestGameAction(e.currentTarget, "/game/refresh"), { kind: "primary", disabled: busy }),
          ),
        ),
      );
      return;
    }
    renderDashboard();
  }

  ctx.onChange((change) => {
    if (!visible || busy) return;
    if (change === "state") {
      if (ctx.connected() && (!managedView || sessionPid !== store.state?.game?.pid)) {
        loadDashboardData(true);
      } else {
        render();
      }
    } else if (change === "managed") {
      loadDashboardData(false);
    } else if (["snapshot", "rules", "catalog", "storage", "character", "operation"].includes(change)) {
      render();
    }
  });

  render();
  return {
    show() {
      visible = true;
      render();
      if (ctx.connected()) {
        loadDashboardData(true);
      }
    },
    hide() {
      visible = false;
      ++generation;
      clearTimeout(pollTimer);
    },
  };
}
