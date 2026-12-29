import { preflight, prepareStart, targetText, routeMaps, riftCost, lootText } from "./managed-start.js";
// 托管模式一体化工作台（核心主界面）：
// 顶部：总控状态栏 + 运行计时 + 启动/暂停/回城停止 + 断线重连（1起计数）+ 能力就绪胶囊；
// 左栏：按执行顺序排好的编号积木（监控整理 / 01自动换装 / 02自动刷图 / 03回城处置 / 04神秘商人 / 05成长技能 / 06合成制作）；
// 右栏：固定陪跑的「本次托管累计掉落」+「当前流程实时流水」，绝不白屏失明。

import { enableOnlineWrites, ensureDragReady, ensureQuickConsent } from "./consent.js";
import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import { fetchIconDataUrl } from "./api.js";
import { formatDurationMs, formatGroupedInt, formatTime, isSafeHexColor, isValidIconAsset } from "./logic.js";
import { isActive, managedActions, managedStatusText, roundReceiptTitle } from "./managed.js";
import { mapLabel, normalMaps } from "./quick.js";
import { buildStarterRules } from "./presets.js";
import { createM16Sections } from "./view-m16.js";

const EQUIP_PREF_SLOTS = [
  { key: "Weapon", label: "武器", hints: ["weapon", "sword", "bow", "staff", "axe", "mace", "dagger", "wand", "spear", "crossbow", "blade", "hammer", "orb", "scythe", "剑", "弓", "杖", "斧", "锤", "匕", "弩", "枪", "刃", "镰", "法球", "魔杖", "巨剑"] },
  { key: "Helm", label: "头盔", hints: ["helm", "hood", "crown", "hat", "mask", "circlet", "cap", "头盔", "兜帽", "王冠", "之冠", "面具", "头饰", "帽"] },
  { key: "Chest", label: "胸甲", hints: ["chest", "armor", "robe", "plate", "tunic", "vest", "cuirass", "mail", "胸甲", "法袍", "战甲", "长袍", "护甲", "铠甲", "外衣"] },
  { key: "Legs", label: "裤子", hints: ["leg", "pant", "greave", "trouser", "cuish", "护腿", "裤", "腿甲"] },
  { key: "Boots", label: "靴子", hints: ["boot", "shoe", "sandal", "step", "tread", "靴", "鞋", "足"] },
  { key: "Belt", label: "腰带", hints: ["belt", "sash", "girdle", "cord", "waist", "腰带", "束带", "腰"] },
  { key: "Ring1", label: "戒指 1", hints: ["ring", "band", "signet", "loop", "戒", "指环"] },
  { key: "Ring2", label: "戒指 2", hints: ["ring", "band", "signet", "loop", "戒", "指环"] },
  { key: "Amulet", label: "项链", hints: ["amulet", "neck", "pendant", "talisman", "charm", "choker", "项链", "吊坠", "护符", "坠"] },
  { key: "Bracers", label: "护腕", hints: ["bracer", "wrist", "vambrace", "armguard", "护腕", "腕甲", "臂甲"] },
  { key: "Gloves", label: "手套", hints: ["glove", "gauntlet", "mitt", "hand", "grip", "手套", "护手", "手甲"] },
  { key: "Cloak", label: "披风", hints: ["cloak", "cape", "mantle", "shroud", "wing", "披风", "斗篷", "披肩", "羽翼"] },
];

const DISP_ACTIONS = [
  { value: "keep", label: "保留" },
  { value: "deposit", label: "存仓" },
  { value: "sell", label: "出售" },
  { value: "salvage", label: "分解" },
];
const DIVINE_ACTIONS = [
  { value: "keep", label: "保留" },
  { value: "deposit", label: "存仓" },
];
const TOWN_STEPS = ["拾取地面掉落", "收取马车物品", "处理宝箱", "检查换装", "锁定并清包", "准备进下一轮"];

const DEFAULT_RARITIES_ORDER = [
  { key: "Divine", label: "神圣", color: "#f87171" },
  { key: "BlackMist", label: "黑雾传说", color: "#c084fc" },
  { key: "Ancient", label: "远古传说", color: "#facc15" },
  { key: "Legendary", label: "传说", color: "#fb923c" },
  { key: "Rare", label: "稀有", color: "#60a5fa" },
  { key: "Uncommon", label: "优秀", color: "#4ade80" },
  { key: "Common", label: "普通", color: "#9ca3af" },
];

function pad2(n) {
  return String(Math.max(0, Math.floor(n))).padStart(2, "0");
}
function formatClock(ms) {
  const sec = Math.max(0, Math.floor((Number(ms) || 0) / 1000));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  return `${pad2(h)}:${pad2(m)}:${pad2(s)}`;
}

function makeMiniIcon(asset, name) {
  const box = el(
    "span",
    { class: "item-icon-box", attrs: { "aria-hidden": "true" } },
    el("span", { class: "item-icon-fallback", text: (name || "?").slice(0, 1) }),
  );
  if (isValidIconAsset(asset)) {
    fetchIconDataUrl(asset).then((url) => {
      if (!url || !box.isConnected) return;
      replace(box, el("img", { class: "item-icon", attrs: { src: url, alt: "" } }));
    });
  }
  return box;
}

export function createManagedHub(ctx, root) {
  const { store, api } = ctx;
  let visible = false;
  let busy = false;
  let pollTimer = null;
  let tickTimer = null;
  let generation = 0;

  let managedView = null;
  let farmOverview = null;
  let recentLogs = [];
  let maps = [];
  let draft = null; // 本地编辑中的托管设置副本
  let dirty = false;
  let launchError = "";
  let lastFormKey = "";
  let refreshing = false;
  let refreshAgain = false;
  let localRunStartMs = null;

  const m16 = createM16Sections(ctx, null, { mount: false });
  let m16SyncedPid = null;
  let openPickerSlotKey = null;

  // 持久 DOM 容器，避免刷新战果/状态时打断用户正在输入的表单！
  const topCard = el("section", { class: "card mg-top-card", attrs: { "aria-live": "polite" } });
  const saveBar = el("div", { class: "mg-save-bar" });
  const monitorModule = el("details", { class: "module-card" });
  const equipModule = el("details", { class: "module-card" });
  const farmModule = el("details", { class: "module-card", open: true });
  const dispModule = el("details", { class: "module-card", open: true });
  const merchantModule = el("details", {
    class: "module-card",
    on: { toggle: () => { if (merchantModule.open && ctx.connected()) m16.refreshMerchant().catch(() => {}); } },
  });
  const growthModule = el("details", {
    class: "module-card",
    on: { toggle: () => { if (growthModule.open && ctx.connected()) m16.refreshSkills().catch(() => {}); } },
  });
  const craftModule = el("details", {
    class: "module-card",
    on: { toggle: () => { if (craftModule.open && ctx.connected()) m16.refreshCraft().catch(() => {}); } },
  });
  const lootCard = el("section", { class: "card", attrs: { "aria-label": "本次托管累计掉落" } });
  const flowCard = el("section", { class: "card", attrs: { "aria-label": "当前流程与记录" } });

  replace(
    root,
    topCard,
    el(
      "div",
      { class: "mg-columns" },
      el("div", { class: "mg-left" }, saveBar, farmModule, dispModule, monitorModule, equipModule, merchantModule, growthModule, craftModule),
      el("aside", { class: "mg-right" }, lootCard, flowCard),
    ),
  );

  function cloneSettings(src) {
    const s = src || {};
    const d = s.deep || {};
    const eq = d.equip_upgrade || {};
    const dp = d.disposition || {};
    return {
      action: s.action || "deposit",
      salvage_rarity: s.salvage_rarity ?? null,
      auto_execute: s.auto_execute !== false,
      await_timeout_minutes: s.await_timeout_minutes ?? 10,
      max_cycles: s.max_cycles ?? 0,
      time_budget_minutes: s.time_budget_minutes ?? 0,
      deep: {
        enabled: Boolean(d.enabled),
        strategy: d.strategy || "single_map",
        primary_map_id: d.primary_map_id || "",
        secondary_map_id: d.secondary_map_id || "",
        target_difficulty: d.target_difficulty || "",
        runs_per_difficulty: d.runs_per_difficulty ?? 1,
        priority: d.priority || "none",
        world_boss_map_id: d.world_boss_map_id || "",
        world_boss_difficulty: d.world_boss_difficulty || "",
        mythic_map_id: d.mythic_map_id || "",
        mythic_start_tier: d.mythic_start_tier ?? 1,
        mythic_max_tier: d.mythic_max_tier ?? 1,
        mythic_town_every_runs: d.mythic_town_every_runs ?? 5,
        death_policy: d.death_policy || "revive_then_town",
        max_deaths_per_map: d.max_deaths_per_map ?? 3,
        map_timeout_minutes: d.map_timeout_minutes ?? 15,
        wave_stall_seconds: d.wave_stall_seconds ?? 180,
        return_town_timeout_seconds: d.return_town_timeout_seconds ?? 30,
        stabilize_samples: d.stabilize_samples ?? 2,
        full_bag: d.full_bag || "return_town",
        pickup_ground: d.pickup_ground !== false,
        pickup_in_field: Boolean(d.pickup_in_field),
        field_pickup_threshold: d.field_pickup_threshold ?? 10,
        field_pickup_max_rounds: d.field_pickup_max_rounds ?? 4,
        carriage_collect: d.carriage_collect !== false,
        observe_stars: Boolean(d.observe_stars),
        observe_categories: Array.isArray(d.observe_categories) ? [...d.observe_categories] : [],
        observe_miss_action: d.observe_miss_action || "reenter_same",
        observe_switch_map_id: d.observe_switch_map_id || "",
        return_on_full_chests: d.return_on_full_chests ?? 0,
        auto_open_chests: Boolean(d.auto_open_chests),
        max_chests_per_trip: d.max_chests_per_trip ?? 20,
        chest_interval_ms: d.chest_interval_ms ?? 800,
        max_chest_failures: d.max_chest_failures ?? 5,
        stop_after_return_town: Boolean(d.stop_after_return_town),
        auto_reconnect: Boolean(d.auto_reconnect),
        reconnect_mode: d.reconnect_mode || (store.state?.writes?.online ? "Online" : "Local"),
        reconnect_slot_index: Number.isInteger(d.reconnect_slot_index) ? d.reconnect_slot_index : 0,
        max_reconnect_attempts: d.max_reconnect_attempts ?? 5,
        reconnect_base_delay_seconds: d.reconnect_base_delay_seconds ?? 5,
        equip_upgrade: {
          enabled: Boolean(eq.enabled),
          min_power_gain: eq.min_power_gain ?? 1,
          skip_slots: Array.isArray(eq.skip_slots) ? [...eq.skip_slots] : [],
          legendary_classes: Array.isArray(eq.legendary_classes) ? [...eq.legendary_classes] : [],
          require_counted_affixes: eq.require_counted_affixes !== false,
          slot_prefs: eq.slot_prefs && typeof eq.slot_prefs === "object" ? JSON.parse(JSON.stringify(eq.slot_prefs)) : {},
        },
        disposition: {
          enabled: Boolean(dp.enabled),
          common: dp.common || "keep",
          uncommon: dp.uncommon || "keep",
          rare: dp.rare || "keep",
          legendary: dp.legendary || "keep",
          divine: dp.divine === "deposit" ? "deposit" : "keep",
          overflow_policy: dp.overflow_policy || "pause",
        },
      },
    };
  }

  function markDirty() {
    dirty = true;
    launchError = "";
    renderSaveBar();
    renderTopCard();
  }

  function equipmentCandidatesForSlot(slotDef, showAll = false) {
    const all = (store.catalog?.items || []).filter((it) => it.category === "equipment");
    if (showAll || !slotDef?.hints?.length) return all;
    // 优先收集背包/角色中精确出现过该部位的装备资源名
    const exactSlotAssets = new Set();
    const slotKeyNorm = slotDef.key === "Ring1" || slotDef.key === "Ring2" ? "Ring" : slotDef.key;
    const slotEnum = (store.catalog?.enums?.EquipSlot ?? store.catalog?.enums?.equip_slot ?? []).find(
      (e) => e.name === slotKeyNorm || e.name === slotDef.key,
    );
    if (slotEnum) {
      for (const c of store.snapshot?.snapshot?.containers ?? []) {
        for (const s of c.slots ?? []) {
          if (s?.item?.asset && Number(s.item.equip_slot) === Number(slotEnum.value)) {
            exactSlotAssets.add(s.item.asset);
          }
        }
      }
    }
    const matched = all.filter((it) => {
      if (exactSlotAssets.has(it.asset)) return true;
      const hay = `${it.asset} ${it.name}`.toLowerCase();
      return slotDef.hints.some((h) => hay.includes(h));
    });
    return matched.length > 0 ? matched : all;
  }

  function createEquipPicker(slotDef, currentAsset, onSelect) {
    const allItems = (store.catalog?.items || []).filter((it) => it.category === "equipment");
    const currentItem = allItems.find((i) => i.asset === currentAsset);
    const isOpen = openPickerSlotKey === slotDef.key;
    const wrap = el("div", { class: "equip-picker" });

    const trigger = el(
      "button",
      {
        type: "button",
        class: ["equip-picker-trigger", isOpen && "is-open"],
        on: {
          click: (e) => {
            e.stopPropagation();
            openPickerSlotKey = openPickerSlotKey === slotDef.key ? null : slotDef.key;
            renderEquipModule();
          },
        },
      },
      currentAsset ? makeMiniIcon(currentAsset, currentItem?.name || currentAsset) : null,
      el("span", {
        class: currentAsset ? "equip-picker-label" : "equip-picker-label muted",
        text: currentItem?.name || currentAsset || `选择${slotDef.label}暗金装备…`,
      }),
      el("span", { class: "equip-picker-caret", text: isOpen ? "▴" : "▾" }),
    );
    wrap.append(trigger);

    if (isOpen) {
      let query = "";
      let showAll = false;
      const listHost = el("div", { class: "equip-picker-list" });
      const renderList = () => {
        const pool = equipmentCandidatesForSlot(slotDef, showAll);
        const q = query.trim().toLowerCase();
        const filtered = pool.filter(
          (it) => !q || (it.name || "").toLowerCase().includes(q) || (it.asset || "").toLowerCase().includes(q),
        );
        replace(
          listHost,
          ...(filtered.length
            ? filtered.slice(0, 80).map((it) =>
                el(
                  "button",
                  {
                    type: "button",
                    class: ["equip-picker-option", it.asset === currentAsset && "is-selected"],
                    on: {
                      click: (e) => {
                        e.stopPropagation();
                        openPickerSlotKey = null;
                        onSelect(it.asset);
                      },
                    },
                  },
                  makeMiniIcon(it.asset, it.name),
                  el("span", { class: "equip-picker-opt-name", text: it.name || it.asset }),
                ),
              )
            : [el("p", { class: "muted small", attrs: { style: "padding:8px" }, text: allItems.length ? "未找到匹配装备" : "连接游戏后自动加载装备列表" })]),
        );
      };
      const searchInput = el("input", {
        type: "search",
        placeholder: `搜索${slotDef.label}名称…`,
        on: {
          click: (e) => e.stopPropagation(),
          input: (e) => {
            query = e.target.value;
            renderList();
          },
        },
      });
      const showAllCb = el("input", {
        type: "checkbox",
        checked: showAll,
        on: {
          click: (e) => e.stopPropagation(),
          change: (e) => {
            showAll = e.target.checked;
            renderList();
          },
        },
      });
      renderList();
      const menu = el(
        "div",
        { class: "equip-picker-menu", on: { click: (e) => e.stopPropagation() } },
        searchInput,
        el(
          "div",
          { class: "equip-picker-foot" },
          el("label", { class: "check small" }, showAllCb, el("span", { text: "显示全部部位装备" })),
          currentAsset
            ? button(
                "清空",
                (e) => {
                  e.stopPropagation();
                  openPickerSlotKey = null;
                  onSelect("");
                },
                { kind: "ghost" },
              )
            : null,
        ),
        listHost,
      );
      wrap.append(menu);
      setTimeout(() => searchInput.focus(), 0);
    }
    return wrap;
  }

  function syncEquipDatalist() {
    // 改用自定义深色图文下拉框，不再使用白色原生 datalist。
  }

  function difficultyOptions() {
    const list = store.catalog?.difficulties || [];
    if (list.length) return list.map((d) => ({ value: d.name, label: d.label || d.name }));
    return [
      { value: "Normal", label: "普通" },
      { value: "Nightmare", label: "噩梦" },
      { value: "Hell", label: "地狱" },
      { value: "Inferno1", label: "炼狱 1 (Inferno1)" },
      { value: "Inferno2", label: "炼狱 2 (Inferno2)" },
      { value: "Inferno3", label: "炼狱 3 (Inferno3)" },
    ];
  }

  function buildPayloadFromDraft() {
    const d = draft.deep;
    const cleaned = {
      action: "deposit",
      salvage_rarity: null,
      auto_execute: true,
      await_timeout_minutes: Number(draft.await_timeout_minutes) || 10,
      max_cycles: Number(draft.max_cycles) || 0,
      time_budget_minutes: Number(draft.time_budget_minutes) || 0,
      deep: {
        ...d,
        world_boss_difficulty: d.world_boss_difficulty?.trim() || null,
        target_difficulty: d.target_difficulty?.trim() || null,
        primary_map_id: d.primary_map_id?.trim() || "",
        secondary_map_id: d.secondary_map_id?.trim() || "",
        world_boss_map_id: d.world_boss_map_id?.trim() || "",
        mythic_map_id: d.mythic_map_id?.trim() || "",
        observe_switch_map_id: d.observe_switch_map_id?.trim() || "",
        reconnect_mode: d.auto_reconnect ? d.reconnect_mode || "Local" : null,
        reconnect_slot_index: d.auto_reconnect ? Math.max(0, Number(d.reconnect_slot_index) || 0) : null,
      },
    };
    return cleaned;
  }

  async function saveDraftSettings({ silent = false } = {}) {
    if (!draft) return false;
    const payload = buildPayloadFromDraft();
    if (payload.deep.enabled && payload.deep.strategy === "single_map" && !payload.deep.primary_map_id) {
      toast("请先选择一张地图。", "warn");
      return false;
    }
    if (
      payload.deep.enabled &&
      payload.deep.strategy === "dual_map" &&
      (!payload.deep.primary_map_id || !payload.deep.secondary_map_id || payload.deep.primary_map_id === payload.deep.secondary_map_id)
    ) {
      toast("双图轮换模式请选择两张不同的地图。", "warn");
      return false;
    }
    // 首次未校准出售/分解前自动温柔提示
    if (payload.deep.enabled && payload.deep.disposition?.enabled && managedView?.bulk_applied_before === false) {
      const hasSellOrSalvage = ["common", "uncommon", "rare", "legendary"].some(
        (k) => payload.deep.disposition[k] === "sell" || payload.deep.disposition[k] === "salvage",
      );
      if (hasSellOrSalvage) {
        toast("首次自动处理请先选全存仓库，成功后再开启出售或分解。", "warn");
        return false;
      }
    }
    const ok = await ensureQuickConsent({
      actionName: "保存并应用托管配置",
      details: ["每次改动游戏物品或设置前都会自动备份本地存档。"],
    });
    if (!ok) return false;
    const saved = await api.post("/managed", { settings: payload, confirm_risk: true });
    if (saved) {
      managedView = saved;
      draft = cloneSettings(saved.state?.pending_settings ?? saved.settings);
      dirty = false;
      if (!silent) toast("托管配置已保存。", "ok");
      renderAll();
    }
    return true;
  }

  async function startManaged(farm) {
    if (busy || !draft || !ctx.connected()) return;
    const payload = buildPayloadFromDraft();
    payload.deep.enabled = farm;
    if (farm) payload.deep.stop_after_return_town = Boolean(payload.deep.stop_after_return_town && maps.some(m => m.is_mythic_map && m.map_key === payload.deep.primary_map_id));
    else {
      payload.deep.auto_reconnect = false;
      payload.deep.reconnect_mode = null;
      payload.deep.reconnect_slot_index = null;
    }
    const pid = store.state.game.pid;
    busy = true;
    launchError = "";
    ++generation;
    renderTopCard();
    const left = root.querySelector(".mg-left");
    left.inert = true;
    try {
      const { view, maps: choices } = await preflight(api, payload, pid);
      const deep = payload.deep;
      const dp = deep.disposition;
      const destructive = farm && dp.enabled && Object.values(dp).some(v => ["sell", "salvage"].includes(v));
      if (destructive && !view.bulk_applied_before) {
        throw Error("首次自动处理请先选「全存仓库」。成功存仓后才能使用出售或分解。");
      }
      const combat = farm && view.preview.game?.area === "Combat";
      const rules = store.rules?.document?.rules ?? [];
      const starters = rules.some(r => r.enabled) ? [] : buildStarterRules(store.catalog, rules.map(r => r.id));
      const labels = { keep: "保留", sell: "出售", salvage: "分解", deposit: "存仓" };
      const disposition = farm && dp.enabled
        ? ["common","uncommon","rare","legendary","divine"].map((key,i) =>
          ["普通","优秀","稀有","传说","神圣"][i] + " " + labels[dp[key]]).join("，")
        : "未锁定的物品存入仓库，不出售、不分解。";
      const ok = await confirmDialog({
        title: combat ? "当前正在战斗，要提前回城换图吗？" : farm ? "开始自动刷图？" : "只在回城时整理？",
        body: [
          combat && "会中断当前地图，可能损失本次进度。取消可以保留当前战斗。",
          targetText(deep, choices),
          farm && !deep.stop_after_return_town && (payload.time_budget_minutes ? "运行 " + payload.time_budget_minutes + " 分钟" : "持续循环，直到停止或触发保护暂停"),
          farm && deep.priority !== "none" && "优先玩法已启用，可能先进入首领或神话地图。",
          farm && lootText(deep),
          farm && "命中保留规则的物品留在背包。整理后解除本次临时锁，原有锁不变。",
          disposition,
          farm && deep.auto_open_chests && "会自动开箱。",
          farm && deep.equip_upgrade.enabled && "会自动换装。",
          farm && deep.auto_reconnect && "断线将尝试重连第 " + (deep.reconnect_slot_index + 1) + " 个角色。",
          starters.length && "将添加推荐保护规则：" + starters.map(r => r.name).join("、"),
          "确认没有拖动物品再开始。自动操作存在账号风险，在线存档无法通过本地备份恢复。",
        ].filter(Boolean),
        confirmText: combat ? "确认提前回城并刷图" : farm ? "确认开始刷图" : "确认只整理",
        danger: destructive || combat,
      });
      if (!ok || !visible) return;
      const fresh = await preflight(api, payload, pid);
      if (targetText(deep, fresh.maps) !== targetText(deep, choices) || fresh.view.state.status !== view.state.status ||
          (farm && !combat && fresh.view.preview.game?.area === "Combat")) {
        throw Error("游戏或任务状态已变化，请重新确认。");
      }
      if (starters.length && store.rules?.revision != null) {
        await api.post("/rules/import", { mode: "append", expected_revision: store.rules.revision,
          document: { schema: 1, affix_capacity: {}, rules: starters } });
        await ctx.loadRules();
        await ctx.loadSnapshot();
      }
      managedView = await prepareStart(api, fresh.view, payload);
      draft = cloneSettings(managedView.settings);
      dirty = false;
      if (!(await ensureDragReady(api))) throw Error("未能确认拖拽状态，未启动。");
      managedView = await api.post("/managed/run");
      localRunStartMs = Date.now();
      if (farm) api.post("/farm/session/start").catch(() => {});
      toast(farm ? "已启动自动刷图。" : "只在回城时整理，不会自动进图。", "ok");
    } catch (err) {
      launchError = err?.info?.message || err.message || "启动失败，请检查连接。";
      ctx.reportError(err);
    } finally {
      left.inert = false;
      busy = false;
      renderAll();
      await refreshDynamic();
    }
  }

  async function sendCmd(path, body = {}, msg = "") {
    if (busy) return;
    busy = true;
    renderTopCard();
    try {
      if (path === "run") {
        await ensureDragReady(api);
      }
      managedView = await api.post(`/managed/${path}`, body);
      if (path === "stop" || path === "reset") {
        localRunStartMs = null;
      }
      if (msg) toast(msg, "ok");
    } catch (err) {
      ctx.reportError(err);
    } finally {
      busy = false;
      await refreshDynamic();
    }
  }

  async function refreshDynamic() {
    if (!visible || busy) return;
    if (refreshing) { refreshAgain = true; return; }
    refreshing = true;
    const token = ++generation;
    clearTimeout(pollTimer);
    try {
      const tasks = [
        api.get("/managed").catch(() => null),
        api.get("/logs?limit=12").catch(() => null),
      ];
      if (ctx.connected()) {
        tasks.push(api.get("/farm/overview").catch(() => null));

      }
      const [mv, logsRes, fov] = await Promise.all(tasks);
      if (token !== generation || busy) return;
      if (!mv) throw Error("读取托管状态失败，正在重试。");
      if (mv) {
        if (launchError === "读取托管状态失败，正在重试。") launchError = "";
        managedView = mv;
        if (!dirty || !draft) {
          draft = cloneSettings(mv.state?.pending_settings ?? mv.settings);
          // 首次开箱优化：如果用户尚未配置过地图，且当前有可刷普通图，默认帮选好第一张推荐图并预勾自动刷图，避免一上手就傻等回城！
          if (fov) {
            const avail = normalMaps(fov);
            if (!draft.deep.primary_map_id && avail.length > 0 && mv.state?.status === "idle") {
              draft.deep.primary_map_id = avail[0].map_key;
              if (!mv.settings?.deep?.enabled && mv.receipts?.length === 0) {
                draft.deep.enabled = true;
                dirty = true;
              }
            }
          }
        }
      }
      if (logsRes?.entries) recentLogs = logsRes.entries;
      if (!ctx.connected()) { maps = []; farmOverview = null; }
      if (fov) {
        farmOverview = fov;
        maps = routeMaps(fov);
        if (draft && !draft.deep.primary_map_id && maps.some(m => !m.is_mythic_map)) {
          draft.deep.primary_map_id = maps[0].map_key;
        }
      }

      if (ctx.connected()) {
        const pid = store.state?.game?.pid ?? "connected";
        if (m16SyncedPid !== pid) {
          m16SyncedPid = pid;
          renderStaticToolModules();
          if (merchantModule.open) void m16.refreshMerchant();
          if (growthModule.open) void m16.refreshSkills();
          if (craftModule.open) void m16.refreshCraft();
        }
      } else {
        m16SyncedPid = null;
      }
      syncEquipDatalist();
      renderTopCard();
      renderSaveBar();
      renderLootCard();
      renderFlowCard();
      const formKey = JSON.stringify([store.state?.game?.pid, maps.map(m => m.map_key), draft]);
      if (formKey !== lastFormKey && !root.querySelector(".mg-left").contains(document.activeElement)) {
        renderLeftModules();
        lastFormKey = formKey;
      }
      if (visible) {
        const active = isActive(managedView?.state?.status);
        pollTimer = setTimeout(refreshDynamic, active ? 2000 : 5000);
      }
    } catch (err) {
      launchError = err.message;
      renderTopCard();
      if (visible) pollTimer = setTimeout(refreshDynamic, 5000);
    } finally {
      refreshing = false;
      if (refreshAgain && visible && !busy) {
        refreshAgain = false;
        clearTimeout(pollTimer);
        pollTimer = setTimeout(refreshDynamic, 350);
      }
    }
  }

  // ---- 顶部总控栏 ----
  function chooseMap(d, value) {
    const rift = maps.find(m => m.map_key === value && m.is_mythic_map);
    d.primary_map_id = value;
    d.enabled = true;
    if (d.priority === "mythic_first") d.priority = "none";
    d.stop_after_return_town = Boolean(rift);
    if (rift) {
      Object.assign(d, { strategy: "single_map", priority: "none", mythic_map_id: value,
        mythic_start_tier: 1, mythic_max_tier: 1, mythic_town_every_runs: 5,
        pickup_in_field: true, field_pickup_threshold: 1, pickup_ground: true, carriage_collect: true,
        full_bag: "return_town", auto_open_chests: false, auto_reconnect: false, observe_stars: false });
      d.equip_upgrade.enabled = false;
      d.disposition.enabled = false;
      draft.max_cycles = 0;
    }
    if (topCard.contains(document.activeElement)) document.activeElement.blur();
    markDirty();
    renderFarmModule();
    renderDispModule();
  }

  function riftControls(d) {
    const m = maps.find(x => x.is_mythic_map && x.map_key === d.primary_map_id);
    if (!m) return null;
    const cap = Math.min(100, m.mythic_max_unlocked_tier || 0);
    const tiers = Array.from({length:cap}, (_, i) => ({value:String(i+1),label:"第 "+(i+1)+" 层"}));
    const refresh = () => { document.activeElement?.blur(); markDirty(); };
    return el("div", {class:"dash-inline-fields"},
      field("起始层", select(tiers, String(d.mythic_start_tier), v => {
        d.mythic_start_tier = Number(v);
        d.mythic_max_tier = Math.max(Number(v), d.mythic_max_tier);
        refresh();
      }, {"aria-label":"起始层"})),
      field("挑战方式", select([{value:"once",label:"只打一次，回城整理后停止"},{value:"loop",label:"连续挑战，重复消耗材料"}],
        d.stop_after_return_town ? "once" : "loop", v => {d.stop_after_return_town = v === "once";refresh();}, {"aria-label":"挑战方式"})),
      !d.stop_after_return_town ? field("最高层（到顶重刷）",select(tiers.slice(d.mythic_start_tier-1),String(d.mythic_max_tier),v=>{d.mythic_max_tier=Number(v);refresh();})) : null,
      !d.stop_after_return_town ? field("每几轮回城",el("input",{type:"number",min:1,max:1000,value:String(d.mythic_town_every_runs),on:{change:e=>{d.mythic_town_every_runs=Math.min(1000,Math.max(1,Math.floor(Number(e.target.value)||1)));refresh();}}})) : null,
      el("strong",{text:"已解锁至 "+cap+" 层 · "+riftCost(m)}));
  }

  function renderTopCard() {
    if (!busy && topCard.contains(document.activeElement) && document.activeElement.matches("input,select")) return;
    const state = managedView?.state ?? { status: store.state?.managed?.state || "idle" };
    const status = state.status || "idle";
    const active = isActive(status);
    const paused = status === "paused";
    const stopped = status === "stopped";
    const actions = managedActions(state);
    const connected = ctx.connected();
    const onlineReadOnly = connected && store.state?.write_allowed !== true && store.state?.writes?.online === true;
    const deepOn = Boolean(active ? managedView?.settings?.deep?.enabled : draft?.deep?.enabled);
    const inCombat = managedView?.preview?.game?.area === "Combat";
    const canChoose = !active || (status === "observing" && !deepOn);
    const farmTarget = draft && targetText({ ...draft.deep, enabled: true }, maps);

    // 清晰易懂的状态说明，彻底杜绝“等待时机”让人一头雾水
    let titleText = managedStatusText(status);
    let subText = "正在读取托管状态…";
    if (status === "idle") {
      titleText = connected ? "选择本次要做的事" : "等待连接游戏";
      subText = connected ? "自动刷图会反复进图、回城整理。只整理需要你自己进图。" : "进入角色后，点击右上角「连接游戏」。";
    } else if (status === "observing") {
      titleText = deepOn ? "准备进入地图" : "手动刷图护航中";
      subText = deepOn
        ? "正在等待角色回城或状态稳定后进入目标地图。"
        : "当前只整理背包。要自动进图，请点击「开始自动刷图」。";
    } else if (status === "town_native_prep") {
      titleText = "回城整理中";
      subText = TOWN_STEPS[state.deep?.town_prep_step] || "正在执行回城整理步骤…";
    } else if (status === "in_combat") {
      const m = maps.find((x) => x.map_key === state.deep?.current_map_id);
      titleText = state.deep?.mythic_target_tier > 0 ? "神话裂隙 · 第 " + state.deep.mythic_target_tier + " 层" : "自动刷图进行中";
      subText = state.deep?.map_progress_fingerprint === "rift_active" && state.deep?.map_progress_changed_ms != null
        ? "战斗已停，正在等候结算。持续 12 秒未显示结算将回城整理并停止。"
        : `当前地图：${m ? mapLabel(m) : state.deep?.current_map_id || "战斗关卡"} · 已完成 ${state.cycles ?? 0} 轮`;
    } else if (status === "awaiting_user") {
      titleText = "等待你点击游戏按钮";
      subText = managedView?.step || "保护装备已锁好，请在游戏里操作。";
    } else if (paused) {
      titleText = managedView?.settings?.deep?.enabled ? "自动刷图已暂停" : "回城整理已暂停 · 上次未启用刷图";
      subText = state.reason?.startsWith("程序重启后暂停") ? "上次任务已暂停。请选择自动刷图或只整理，确认后使用当前设置。" : state.reason || "请核对当前方案后继续。";
    } else if (stopped) {
      titleText = "本次托管已结束";
      subText = state.deep?.map_progress_fingerprint === "rift_no_panel" && state.reason?.includes("已回城")
        ? "裂隙未显示结算，已回城整理并停止。请核对游戏结果后再开始。"
        : state.reason || `共完成 ${state.cycles ?? 0} 轮。可点「重新启动」开始新一轮。`;
    } else if (managedView?.step) {
      subText = managedView.step;
    }

    const elapsedMs =
      farmOverview?.session?.state === "running" && Number.isFinite(farmOverview.session.elapsed_ms)
        ? farmOverview.session.elapsed_ms
        : localRunStartMs && active
          ? Date.now() - localRunStartMs
          : 0;

    // 断线自动重连（从 1 开始计数，符合人类直觉！）
    const d = draft?.deep;
    const reconnectCb = el("input", {
      type: "checkbox",
      checked: Boolean(d?.auto_reconnect),
      on: {
        change: (e) => {
          if (!draft) return;
          draft.deep.auto_reconnect = e.target.checked;
          markDirty();
        },
      },
    });
    const recModeSel = select(
      [
        { value: "Local", label: "本地角色列表" },
        { value: "Online", label: "在线角色列表" },
      ],
      d?.reconnect_mode || "Local",
      (v) => {
        if (!draft) return;
        draft.deep.reconnect_mode = v;
        markDirty();
      },
    );
    const recSlotInput = el("input", {
      type: "number",
      min: 1,
      max: 16,
      class: "num-narrow",
      value: String((Number(d?.reconnect_slot_index) || 0) + 1),
      on: {
        input: (e) => {
          if (!draft) return;
          const humanIdx = Math.max(1, Math.min(16, Number.parseInt(e.target.value, 10) || 1));
          draft.deep.reconnect_slot_index = humanIdx - 1;
          markDirty();
        },
      },
    });

    // 能力状态胶囊
    const execOk = managedView?.executor_status?.status === "available";
    const enabledRulesCount = (store.rules?.document?.rules ?? []).filter((r) => r.enabled).length;
    const caps = [
      { label: "游戏连接", ok: connected, text: connected ? "已连接" : "未连接" },
      { label: "执行组件", ok: execOk, text: execOk ? "就绪" : inCombat ? "战斗中，回城后检查" : connected ? "暂不可用" : "待连接" },
      { label: "装备保护", ok: enabledRulesCount > 0, text: enabledRulesCount > 0 ? `${enabledRulesCount} 条规则` : "将自动套用推荐" },
      { label: "自动刷图", ok: deepOn, text: active ? (deepOn ? "运行中" : "只整理") : (deepOn ? "已选择" : "未启动") },
      { label: "自动换装", ok: Boolean(d?.equip_upgrade?.enabled), text: d?.equip_upgrade?.enabled ? "已启用" : "未开启" },
      { label: "品质清包", ok: Boolean(d?.disposition?.enabled), text: d?.disposition?.enabled ? "按品质处理" : "全存仓库" },
      { label: "后台整理", ok: Boolean(store.settings?.settings?.storage?.auto_organize), text: store.settings?.settings?.storage?.auto_organize ? "已启用" : "未开启" },
      { label: "自动合成", ok: Boolean(store.settings?.settings?.m14?.gem_cube_enabled || store.settings?.settings?.m14?.rune_cube_enabled || store.settings?.settings?.m14?.equip_cube_enabled), text: store.settings?.settings?.m14?.gem_cube_enabled || store.settings?.settings?.m14?.rune_cube_enabled || store.settings?.settings?.m14?.equip_cube_enabled ? "已启用" : "按需触发" },
    ];

    replace(
      topCard,
      el(
        "div",
        { class: "mg-top-row" },
        el(
          "div",
          { class: "mg-status-block" },
          el(
            "div",
            { class: "mg-status-title" },
            el("span", { class: ["mg-dot", active && "is-live", paused && "is-warn"] }),
            el("span", { text: titleText }),
            el("span", { class: "badge", text: `已完成 ${state.cycles ?? 0} 轮` }),
          ),
          el("p", { class: "muted small", text: subText }),
        ),
        el(
          "div",
          { class: "mg-controls" },
          el(
            "div",
            { class: "mg-timer" },
            el("span", { class: "muted small", text: "本次运行" }),
            el("span", { class: "mg-timer-val", id: "mg-clock-val", text: formatClock(elapsedMs) }),
          ),
          onlineReadOnly
            ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
            : null,
          canChoose ? button(busy ? "正在检查…" : paused && managedView?.settings?.deep?.enabled ? "继续自动刷图" : "开始自动刷图",
            () => startManaged(true), { kind: "primary", disabled: busy || !draft || !connected || onlineReadOnly }) : null,
          !active ? button("只在回城时整理", () => startManaged(false),
            { disabled: busy || !draft || !connected || onlineReadOnly }) : null,
          actions.canPause ? button("暂停", () => sendCmd("pause", {}, "已暂停托管。"), { disabled: busy }) : null,
          active && deepOn
            ? button("回城整理后停止", () => sendCmd("return-stop", {}, "将在本次回城整理完成后停止。"), { disabled: busy })
            : null,
          actions.canStop ? button("立即停止", () => sendCmd("stop", { rollback: false }, "已停止托管。"), { kind: "danger-ghost", disabled: busy }) : null,
        ),
      ),
      canChoose && connected && draft ? el("div", { class: "mg-route" },
        el("strong", { text: "自动刷图目标" }),
        ["single_map", "dual_map"].includes(d.strategy) && maps.length
          ? select([...(maps.some(m => m.map_key === d.primary_map_id) ? [] : [{ value: "", label: "请选择可进入的关卡" }]),
              ...maps.map(m => ({ value: m.map_key, label: m.is_mythic_map ? "神话裂隙（消耗材料）" : mapLabel(m) }))], d.primary_map_id,
            value => { if (!value) return; chooseMap(d, value); },
            { "aria-label": "自动刷图目标" })
          : el("span", { text: farmTarget }),
        el("span", { class: "muted small", text: inCombat ? "当前正在战斗，换图前会请你确认提前回城。" : d.stop_after_return_town ? "单次挑战 → 回城整理 → 停止" : "通关 → 回城整理 → 再次进图" }),
      ) : null,
      canChoose && connected && d ? riftControls(d) : null,
      canChoose && connected && d ? el("p",{class:"muted small",text:"战利品 · "+lootText(d)}) : null,
      launchError ? el("p", { class: "banner banner-error", text: launchError }) : null,
      el(
        "div",
        { class: "mg-reconnect-row" },
        el("label", { class: "check" }, reconnectCb, el("span", { text: "断线自动重连" })),
        recModeSel,
        el("span", { class: "muted", text: "第" }),
        recSlotInput,
        el("span", { class: "muted", text: "个角色（从 1 开始计数，需与当前角色一致）" }),
      ),
      el(
        "div",
        { class: "mg-caps-row" },
        ...caps.map((c) =>
          el(
            "span",
            { class: ["cap-pill", c.ok ? "is-ok" : "is-warn"] },
            el("span", { text: c.label }),
            el("span", { class: "cap-state", text: c.text }),
          ),
        ),
      ),
    );
  }

  function renderSaveBar() {
    saveBar.className = dirty ? "mg-save-bar is-dirty" : "mg-save-bar";
    replace(
      saveBar,
      el("span", {
        class: dirty ? "small" : "muted small",
        text: dirty ? "有未保存的设置。开始或继续时会应用当前选择。" : "托管配置已保存",
      }),
      el(
        "div",
        { class: "button-row" },
        button(
          "重置改动",
          () => {
            if (managedView) {
              draft = cloneSettings(managedView.state?.pending_settings ?? managedView.settings);
              dirty = false;
              renderAll();
            }
          },
          { disabled: !dirty },
        ),
        button("保存托管设置", (e) => ctx.run(e.currentTarget, () => saveDraftSettings()), {
          kind: dirty ? "primary" : "",
          disabled: !draft,
        }),
      ),
    );
  }

  function makeModuleHeader(kicker, title, summaryText, enabled) {
    return el(
      "summary",
      {},
      el(
        "div",
        { class: "module-head-left" },
        el("span", { class: "module-kicker", text: kicker }),
        el("span", { class: "module-title", text: title }),
        el("span", { class: "module-summary", text: summaryText }),
      ),
      el(
        "div",
        { class: "module-head-right" },
        el("span", {
          class: enabled ? "badge-pill badge-pill-ok" : "badge",
          text: enabled === null ? "刷图方案" : enabled ? "已启用" : "未开启",
        }),
      ),
    );
  }

  // ---- 左栏积木 0：监控与自动整理 ----
  function renderMonitorModule() {
    const mon = store.state?.monitor || {};
    const st = store.settings?.settings?.storage || {};
    const autoLock = Boolean(mon.auto_lock_new);
    const autoOrg = Boolean(st.auto_organize);

    const lockCb = el("input", {
      type: "checkbox",
      checked: autoLock,
      on: {
        change: (e) =>
          ctx.run(e.target, async () => {
            await api.post("/monitor", {
              enabled: true,
              interval_secs: mon.interval_secs ?? 5,
              auto_lock_new: e.target.checked,
            });
            toast(e.target.checked ? "已开启新装备自动锁定。" : "已关闭新装备自动锁定。", "ok");
          }),
      },
    });
    const orgCb = el("input", {
      type: "checkbox",
      checked: autoOrg,
      on: {
        change: (e) =>
          ctx.run(e.target, async () => {
            const checked = e.target.checked;
            if (checked) {
              const ok = await ensureQuickConsent({ actionName: "开启后台自动整理背包与仓库" });
              if (!ok) {
                e.target.checked = false;
                return;
              }
              await ensureDragReady(api);
            }
            const doc = store.settings ?? (await api.get("/settings"));
            await api.post("/settings", {
              settings: { ...doc.settings, storage: { ...doc.settings.storage, auto_organize: checked } },
              expected_revision: doc.revision,
            });
            await ctx.loadSettings();
            toast(checked ? "已开启后台自动整理。" : "已关闭后台自动整理。", "ok");
          }),
      },
    });

    replace(
      monitorModule,
      makeModuleHeader(
        "托管期间 · 推荐开启",
        "装备监控与自动整理",
        `${autoLock ? "新装备自动锁定开" : "新装备锁定关"} · ${autoOrg ? "后台自动整理开" : "后台自动整理关"}`,
        autoLock || autoOrg,
      ),
      el(
        "div",
        { class: "module-body" },
        el(
          "div",
          { class: "button-row" },
          el("label", { class: "check" }, lockCb, el("span", { text: "背包 / 仓库命中规则自动锁定" })),
          el("label", { class: "check" }, orgCb, el("span", { text: "启用背包 / 仓库后台自动整理" })),
          button("设置仓库分区 →", () => ctx.navigate("bag"), { kind: "ghost" }),
        ),
        el("p", { class: "muted small", text: "自动整理沿用「背包与仓库」中保存的分类目标页；回城清包前总是先执行规则锁定，防误卖误分解。" }),
      ),
    );
  }

  // ---- 左栏积木 01：自动换装 ----
  function renderEquipModule() {
    const eq = draft?.deep?.equip_upgrade;
    if (!eq) return;
    const enabledCb = el("input", {
      type: "checkbox",
      checked: eq.enabled,
      on: {
        change: (e) => {
          eq.enabled = e.target.checked;
          markDirty();
          renderEquipModule();
        },
      },
    });
    const minGain = el("input", {
      type: "number",
      min: 0,
      max: 100000,
      step: "any",
      class: "num-narrow",
      value: String(eq.min_power_gain ?? 1),
      on: {
        input: (e) => {
          eq.min_power_gain = Number(e.target.value) || 0;
          markDirty();
        },
      },
    });

    const slotCards = EQUIP_PREF_SLOTS.map((slotDef) => {
      const { key, label } = slotDef;
      const pref = eq.slot_prefs?.[key] || { mode: "unrestricted" };
      const modeSel = select(
        [
          { value: "unrestricted", label: "不限名称（按战力换）" },
          { value: "legendary_only", label: "指定暗金过渡/升级" },
          { value: "skip", label: "不参与自动换装" },
        ],
        pref.mode || "unrestricted",
        (v) => {
          openPickerSlotKey = null;
          if (v === "unrestricted") delete eq.slot_prefs[key];
          else if (v === "skip") eq.slot_prefs[key] = { mode: "skip" };
          else eq.slot_prefs[key] = { mode: "legendary_only", legendary_base: pref.legendary_base || "", allow_transition: true };
          markDirty();
          renderEquipModule();
        },
      );
      const pickerNode =
        pref.mode === "legendary_only"
          ? createEquipPicker(slotDef, pref.legendary_base || "", (asset) => {
              eq.slot_prefs[key] = { ...(eq.slot_prefs[key] || {}), mode: "legendary_only", legendary_base: asset, allow_transition: true };
              markDirty();
              renderEquipModule();
            })
          : null;
      return el(
        "div",
        { class: "equip-pref-slot" },
        el("div", { class: "equip-pref-slot-head" }, el("span", { text: label })),
        modeSel,
        pickerNode,
      );
    });

    const skipCount = Object.values(eq.slot_prefs || {}).filter((p) => p?.mode === "skip").length;
    const legCount = Object.values(eq.slot_prefs || {}).filter((p) => p?.mode === "legendary_only").length;
    replace(
      equipModule,
      makeModuleHeader(
        "01 · 只换更高参考战力的装备",
        "自动换装",
        `暗金指定 ${legCount} 部位 · 跳过 ${skipCount} 部位 · 最小提升 +${eq.min_power_gain ?? 1}`,
        eq.enabled,
      ),
      el(
        "div",
        { class: "module-body" },
        el(
          "div",
          { class: "button-row" },
          el("label", { class: "check" }, enabledCb, el("span", { text: "启用自动换装（神圣装备永不自动穿戴）" })),
          el("span", { class: "muted small", text: "最小战力提升：" }),
          minGain,
        ),
        el("div", { class: "equip-pref-grid" }, ...slotCards),
      ),
    );
  }

  // ---- 左栏积木 02：自动刷图 / 推图 ----
  function renderFarmModule() {
    const d = draft?.deep;
    if (!d) return;
    const wbCb = el("input", {
      type: "checkbox",
      checked: d.priority === "world_boss_first",
      on: {
        change: (e) => {
          d.priority = e.target.checked ? "world_boss_first" : "none";
          markDirty();
          renderFarmModule();
        },
      },
    });
    const wbDiffSel = select(
      [{ value: "", label: "跟随当前难度" }, ...difficultyOptions()],
      d.world_boss_difficulty || "",
      (v) => {
        d.world_boss_difficulty = v;
        markDirty();
      },
    );
    const strategySel = select(
      [
        { value: "single_map", label: "重复刷指定地图" },
        { value: "dual_map", label: "轮换刷两张地图" },
        { value: "push_map", label: "自动向后推图" },
        { value: "cross_difficulty", label: "跨难度自动推进" },
      ],
      d.strategy || "single_map",
      (v) => {
        d.strategy = v;
        d.enabled = true;
        markDirty();
        renderFarmModule();
      },
    );

    const mapOptions = maps.length
      ? maps.map((m) => ({
          value: m.map_key,
          label: m.is_mythic_map ? "神话裂隙（消耗材料）" : `${mapLabel(m)}${m.xp_per_hour ? ` · ${formatGroupedInt(Math.round(m.xp_per_hour))} 经验/时` : ""}`,
        }))
      : [{ value: d.primary_map_id || "", label: d.primary_map_id ? `已选关卡：${d.primary_map_id}（连接后刷新名称）` : "连接游戏并回城后自动读取关卡" }];

    if (d.primary_map_id && !mapOptions.some((o) => o.value === d.primary_map_id)) {
      mapOptions.unshift({ value: d.primary_map_id, label: `当前已选：${d.primary_map_id}` });
    }
    const map1Sel = select(mapOptions, d.primary_map_id || "", (v) => {
      chooseMap(d, v);
    });
    const map2Sel = select(mapOptions.filter(o => !maps.some(m => m.is_mythic_map && m.map_key === o.value)), d.secondary_map_id || "", (v) => {
      d.secondary_map_id = v;
      d.enabled = true;
      markDirty();
    });

    const fullBagSel = select(
      [
        { value: "return_town", label: d.stop_after_return_town ? "满包提前回城整理并停止" : "满包提前回城整理，再继续刷（推荐）" },
        { value: "ignore", label: "打完本张图回城再整理" },
        { value: "pause", label: "满包时暂停等我处理" },
      ],
      d.full_bag || "return_town",
      (v) => {
        d.full_bag = v;
        markDirty();
      },
    );
    const budgetSel = select(
      [
        { value: "0", label: "不限时（直到手动停止）" },
        { value: "30", label: "30 分钟" },
        { value: "60", label: "1 小时" },
        { value: "120", label: "2 小时" },
        { value: "240", label: "4 小时" },
      ],
      String(draft.time_budget_minutes ?? 0),
      (v) => {
        draft.time_budget_minutes = Number(v);
        markDirty();
      },
    );

    const pickupCb = el("input", {
      type: "checkbox",
      checked: d.pickup_ground !== false,
      on: { change: (e) => { d.pickup_ground = e.target.checked; markDirty(); } },
    });
    const carriageCb = el("input", {
      type: "checkbox",
      checked: d.carriage_collect !== false,
      on: { change: (e) => { d.carriage_collect = e.target.checked; markDirty(); } },
    });
    const chestCb = el("input", {
      type: "checkbox",
      checked: Boolean(d.auto_open_chests),
      on: { change: (e) => { d.auto_open_chests = e.target.checked; markDirty(); } },
    });
    const observeCb = el("input", {
      type: "checkbox",
      checked: Boolean(d.observe_stars),
      on: { change: (e) => { d.observe_stars = e.target.checked; markDirty(); } },
    });

    const targetMapObj = maps.find((m) => m.map_key === d.primary_map_id);
    const modeLabelMap = {
      single_map: "单图循环",
      dual_map: "双图轮刷",
      push_map: "自动推图",
      cross_difficulty: "跨难度推进",
    };
    const summaryText = d.enabled
      ? `${d.priority === "world_boss_first" ? "优先世界首领 → " : ""}${modeLabelMap[d.strategy] || d.strategy}${
          targetMapObj ? ` · ${mapLabel(targetMapObj)}` : d.primary_map_id ? ` · ${d.primary_map_id}` : ""
        }`
      : "点击顶部「开始自动刷图」使用这里的方案";

    replace(
      farmModule,
      makeModuleHeader("选择刷图方式与关卡", "自动刷图 / 推图", summaryText, null),
      el(
        "div",
        { class: "module-body" },
        el(
          "div",
          { class: "button-row" },
          el("span", { class: "muted small", text: "选好关卡后点顶部「开始自动刷图」，无需另开开关。" }),
          el("label", { class: "check" }, wbCb, el("span", { text: "优先打世界首领" })),
          button("刷新地图列表", () => refreshDynamic(), { iconName: "refresh", kind: "ghost" }),
        ),
        d.priority === "world_boss_first" ? field("世界首领难度", wbDiffSel) : null,
        el(
          "div",
          { class: "dash-inline-fields" },
          field("刷图模式", strategySel),
          d.strategy === "single_map" || d.strategy === "dual_map" ? field("主地图关卡", map1Sel) : null,
          d.strategy === "dual_map" ? field("轮换副地图关卡", map2Sel) : null,
          d.strategy === "cross_difficulty"
            ? field(
                "封顶难度",
                select([{ value: "", label: "不封顶" }, ...difficultyOptions()], d.target_difficulty || "", (v) => {
                  d.target_difficulty = v;
                  markDirty();
                }),
              )
            : null,
        ),
        el("div", { class: "dash-inline-fields" }, field("背包满时处理", fullBagSel), field("运行时长", budgetSel)),
        el(
          "div",
          { class: "button-row" },
          el("label", {class:"check"}, el("input",{type:"checkbox",checked:d.pickup_in_field,on:{change:e=>{d.pickup_in_field=e.target.checked;markDirty();renderFarmModule();}}}),el("span",{text:"战斗中拾取"})),
          d.pickup_in_field ? field("掉落几件就捡",el("input",{type:"number",min:1,max:500,value:String(d.field_pickup_threshold),on:{change:e=>{d.field_pickup_threshold=Math.min(500,Math.max(1,Math.floor(Number(e.target.value)||1)));e.target.value=d.field_pickup_threshold;markDirty();}}})) : null,
          el("label", { class: "check" }, pickupCb, el("span", { text: "回城拾取地面掉落" })),
          el("label", { class: "check" }, carriageCb, el("span", { text: "自动收取马车" })),
          el("label", { class: "check" }, chestCb, el("span", { text: "回城自动开宝箱" })),
          el("label", { class: "check" }, observeCb, el("span", { text: "启用观星（无高价值掉落跳过）" })),
        ),
      ),
    );
  }

  // ---- 左栏积木 03：回城装备处置（存仓 / 出售 / 分解） ----
  function renderDispModule() {
    const dp = draft?.deep?.disposition;
    if (!dp) return;
    const applyPreset = (enabled, values) => {
      dp.enabled = enabled;
      if (values) {
        dp.common = values[0];
        dp.uncommon = values[1];
        dp.rare = values[2];
        dp.legendary = values[3];
        dp.divine = values[4] || "keep";
      }
      markDirty();
      renderDispModule();
    };
    const labelOfAct = (v) => DISP_ACTIONS.find((a) => a.value === v)?.label || v;
    const summaryText = dp.enabled
      ? `普通:${labelOfAct(dp.common)} · 优秀:${labelOfAct(dp.uncommon)} · 稀有:${labelOfAct(dp.rare)} · 传说:${labelOfAct(dp.legendary)} · 神圣:${labelOfAct(dp.divine)}`
      : "未锁定装备全部存入仓库（不出售、不分解）";

    replace(
      dispModule,
      makeModuleHeader("03 · 先保护命中规则的物品，再处理其余战利品", "战利品自动处理", summaryText, true),
      el(
        "div",
        { class: "module-body" },
        el(
          "div",
          { class: "disp-chip-row" },
          button("全存仓库（最稳妥）", () => applyPreset(false), { kind: !dp.enabled ? "primary" : "" }),
          button("白绿出售 · 蓝装分解 · 传奇存仓", () => applyPreset(true, ["sell", "sell", "salvage", "deposit", "deposit"])),
          button("白绿蓝全分解 · 传奇存仓", () => applyPreset(true, ["salvage", "salvage", "salvage", "deposit", "deposit"])),
          button("全部保留不处理", () => applyPreset(true, ["keep", "keep", "keep", "keep", "keep"])),
        ),
        el(
          "div",
          { class: "disp-grid" },
          field("普通", select(DISP_ACTIONS, dp.common, (v) => { dp.enabled = true; dp.common = v; markDirty(); renderDispModule(); })),
          field("优秀", select(DISP_ACTIONS, dp.uncommon, (v) => { dp.enabled = true; dp.uncommon = v; markDirty(); renderDispModule(); })),
          field("稀有", select(DISP_ACTIONS, dp.rare, (v) => { dp.enabled = true; dp.rare = v; markDirty(); renderDispModule(); })),
          field("传说", select(DISP_ACTIONS, dp.legendary, (v) => { dp.enabled = true; dp.legendary = v; markDirty(); renderDispModule(); })),
          field("神圣（禁卖/分解）", select(DIVINE_ACTIONS, dp.divine === "deposit" ? "deposit" : "keep", (v) => { dp.enabled = true; dp.divine = v; markDirty(); renderDispModule(); })),
        ),
      ),
    );
  }

  // ---- 左栏积木 04/05/06：神秘商人 / 成长技能 / 合成制作 ----
  function renderStaticToolModules() {
    replace(
      merchantModule,
      makeModuleHeader("04 · 消费金币或灵魂碎片", "神秘商人自动购买", "点击展开查看实时报价与一键购买（支持在线与本地角色）", false),
      el("div", { class: "module-body" }, m16.sections.merchantCard),
    );
    replace(
      growthModule,
      makeModuleHeader("05 · 角色升级自动切换", "战斗技能预设与成长", "点击展开配置 4 槽战斗技能预设与按等级自动切换", false),
      el("div", { class: "module-body" }, m16.sections.skillCard),
    );

    const runCube = (kind, flagKey, label) =>
      button(
        `魔盒合成${label}`,
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const ok = await ensureQuickConsent({ actionName: `执行魔盒${label}合成` });
            if (!ok) return;
            if (store.settings?.settings?.m14?.[flagKey] !== true) {
              await api.put("/m14/settings", { settings: { [flagKey]: true }, confirm_risk: true });
              await ctx.loadSettings();
            }
            const res = await api.post("/m14/cube/run", { kind, max_batches: 1, confirm_risk: true });
            toast(`魔盒${label}合成完成（${res.status}）`, "ok");
            await refreshDynamic();
          }),
        { kind: "primary", disabled: !ctx.connected() },
      );

    replace(
      craftModule,
      makeModuleHeader("06 · 宝石 10 合 1 与魔盒批量合成", "自动合成与制作", "一键合成背包内宝石、符文或装备（保护已锁定物品）", false),
      el(
        "div",
        { class: "module-body" },
        m16.sections.craftCard,
        el(
          "div",
          { class: "card" },
          el("h3", { text: "魔盒批量合成（主城一键执行）" }),
          el("p", { class: "muted small", text: "默认跳过已锁定与已穿戴装备，每次执行前自动备份存档。" }),
          el("div", { class: "button-row" }, runCube("gem", "gem_cube_enabled", "宝石"), runCube("rune", "rune_cube_enabled", "符文"), runCube("equip", "equip_cube_enabled", "装备")),
        ),
        m16.sections.resultBox,
      ),
    );
  }

  function renderLeftModules() {
    renderMonitorModule();
    renderEquipModule();
    renderFarmModule();
    renderDispModule();
  }

  // ---- 右栏卡片 A：本次托管累计掉落 ----
  function renderLootCard() {
    const sess = farmOverview?.session;
    const rarityRows = Array.isArray(sess?.rarity_rows) ? sess.rarity_rows : [];
    const assetRows = Array.isArray(sess?.asset_rows) ? sess.asset_rows : [];
    const byKey = new Map(rarityRows.map((r) => [r.rarity, r]));
    const totalGained = rarityRows.reduce((sum, r) => sum + (Number(r.gained) || 0), 0);

    const rows = DEFAULT_RARITIES_ORDER.map((def) => {
      const hit = byKey.get(def.key);
      const color = isSafeHexColor(hit?.color) ? hit.color : def.color;
      return el(
        "tr",
        {},
        el("td", {}, el("span", { text: hit?.label || def.label, attrs: { style: `color:${color};font-weight:600` } })),
        el("td", { text: String(hit?.gained ?? 0) }),
        el("td", { text: String(hit?.held_or_current ?? 0) }),
      );
    });

    const catSum = (cat) => assetRows.filter((r) => r.category === cat).reduce((s, r) => s + (Number(r.gained) || 0), 0);
    const minionCount = assetRows.filter((r) => r.is_minion).reduce((s, r) => s + (Number(r.gained) || 0), 0);
    const topDrops = assetRows.filter((r) => Number(r.gained) > 0).slice(0, 6);

    replace(
      lootCard,
      el(
        "div",
        { class: "loot-card-head" },
        el("div", {}, el("span", { class: "module-kicker", text: "本次托管" }), el("h2", { text: "累计掉落统计" })),
        el(
          "div",
          { class: "button-row" },
          el("span", { class: "badge", text: `${totalGained} 件` }),
          button(
            "清空统计",
            (e) =>
              ctx.run(e.currentTarget, async () => {
                await api.post("/farm/session/reset");
                await api.post("/farm/session/start");
                toast("累计掉落统计已重置。", "ok");
                await refreshDynamic();
              }),
            { kind: "ghost", disabled: !ctx.connected() },
          ),
        ),
      ),
      el(
        "div",
        { class: "loot-gold-row" },
        el("span", { class: "muted", text: "累计金币变化" }),
        el("span", { class: "loot-gold-val", text: formatGroupedInt(sess?.gold_gained ?? 0) }),
      ),
      el(
        "table",
        { class: "loot-table" },
        el("thead", {}, el("tr", {}, el("th", { text: "装备品质" }), el("th", { text: "累计掉落" }), el("th", { text: "当前持有" }))),
        el("tbody", {}, ...rows),
      ),
      el(
        "div",
        { class: "mg-caps-row", attrs: { style: "margin-top:10px" } },
        el("span", { class: "cap-pill", text: `仆从装备 ${minionCount}` }),
        el("span", { class: "cap-pill", text: `符文 ${catSum("rune")}` }),
        el("span", { class: "cap-pill", text: `宝石 ${catSum("gem")}` }),
        el("span", { class: "cap-pill", text: `宝箱 ${catSum("chest")}` }),
      ),
      topDrops.length
        ? el(
            "div",
            { class: "stack", attrs: { style: "margin-top:10px;gap:6px" } },
            el("span", { class: "muted small", text: "最近新增物品" }),
            ...topDrops.map((r) =>
              el(
                "div",
                { class: "flow-item" },
                el("span", { class: "item-cell-flex" }, makeMiniIcon(r.icon_asset, r.item_name), el("span", { text: r.item_name || r.asset })),
                el("span", { class: "badge", text: `+${r.gained}` }),
              ),
            ),
          )
        : null,
    );
  }

  // ---- 右栏卡片 B：当前流程与实时记录 ----
  function renderFlowCard() {
    const receipts = (managedView?.receipts ?? []).slice(0, 6);
    const items = [];
    if (managedView?.step) {
      items.push(
        el(
          "li",
          { class: "flow-item" },
          el("span", { text: `当前：${managedView.step}` }),
          el("span", { class: "badge-pill badge-pill-ok", text: "进行中" }),
        ),
      );
    }
    for (const r of receipts) {
      items.push(
        el(
          "li",
          { class: "flow-item" },
          el("span", { text: roundReceiptTitle(r) }),
          el("span", { class: "muted", text: formatTime(r.written_at) }),
        ),
      );
    }
    for (const log of recentLogs.slice(0, 8)) {
      items.push(
        el(
          "li",
          { class: "flow-item" },
          el("span", { text: log.message || log.event || "记录" }),
          el("span", { class: "muted", text: formatTime(log.at || log.timestamp) }),
        ),
      );
    }
    replace(
      flowCard,
      el(
        "div",
        { class: "loot-card-head" },
        el("div", {}, el("span", { class: "module-kicker", text: "执行记录" }), el("h2", { text: "当前流程" })),
        button("全部日志 →", () => ctx.navigate("logs"), { kind: "ghost" }),
      ),
      items.length
        ? el("ul", { class: "flow-list" }, ...items)
        : el("p", { class: "muted small", text: "尚未启动托管，启动后这里会实时播报每一步进展。" }),
    );
  }

  function renderAll() {
    renderTopCard();
    renderSaveBar();
    renderLeftModules();
    renderLootCard();
    renderFlowCard();
  }

  renderStaticToolModules();
  document.addEventListener("click", () => {
    if (openPickerSlotKey !== null) {
      openPickerSlotKey = null;
      renderEquipModule();
    }
  });
  ctx.onChange((change) => {
    if (!visible) return;
    if (change === "state" || change === "managed") {
      refreshDynamic();
    } else if (change === "catalog") {
      syncEquipDatalist();
      renderLeftModules();
    } else if (change === "rules" || change === "settings") {
      renderTopCard();
      renderMonitorModule();
    }
  });

  return {
    show() {
      visible = true;
      renderAll();
      refreshDynamic();

      clearInterval(tickTimer);
      tickTimer = setInterval(() => {
        const node = document.getElementById("mg-clock-val");
        if (!node || !isActive(managedView?.state?.status)) return;
        const ms =
          farmOverview?.session?.state === "running" && Number.isFinite(farmOverview.session.elapsed_ms)
            ? farmOverview.session.elapsed_ms
            : localRunStartMs
              ? Date.now() - localRunStartMs
              : 0;
        node.textContent = formatClock(ms);
      }, 1000);
    },
    hide() {
      visible = false;
      ++generation;
      clearTimeout(pollTimer);
      clearInterval(tickTimer);
    },
  };
}
