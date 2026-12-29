// 新手推荐规则模板与托管场景预设（纯函数，无 DOM / 网络副作用）。
// 所有枚举与词条名均根据当前游戏目录动态解析，避免写入游戏不存在的常量名。

function enumNames(catalog, kind) {
  const list = catalog?.enums?.[kind];
  if (!Array.isArray(list)) return new Set();
  return new Set(list.map((e) => e?.name).filter((n) => typeof n === "string" && n.length > 0));
}

function findMatching(names, candidates) {
  return candidates.filter((name) => names.has(name));
}

function baseRule(id, name) {
  return {
    id,
    name,
    enabled: true,
    action: "lock",
    filter: {
      containers: ["inventory", "storage"],
      item_types: [],
      equip_slots: [],
      rarities: [],
      classes: [],
      level: { min: null, max: null },
      locked: null,
      ancient: null,
      equip_owner: null,
    },
    stats: [],
    min_hits: 0,
  };
}

export const RULE_TEMPLATES = [
  {
    id: "tpl-keep-legendary-up",
    name: "保留传奇及以上装备",
    summary: "自动锁定传奇、神圣、套装等高阶装备，防止误卖误分解",
    tag: "推荐",
    starter: true,
    build(catalog) {
      const rarities = enumNames(catalog, "rarity");
      const types = enumNames(catalog, "item_type");
      const pickRarities = findMatching(rarities, ["Legendary", "Divine", "BlackMist", "Mythic", "RuneSet", "Set"]);
      const pickTypes = findMatching(types, ["Equipment"]);
      if (!pickRarities.length || !pickTypes.length) return null;
      const rule = baseRule(this.id, this.name);
      rule.filter.rarities = pickRarities;
      rule.filter.item_types = pickTypes;
      return rule;
    },
  },
  {
    id: "tpl-keep-ancient",
    name: "保留全部远古装备",
    summary: "只要是远古装备一律加锁保护",
    tag: "推荐",
    starter: true,
    build(catalog) {
      const types = enumNames(catalog, "item_type");
      if (!types.has("Equipment")) return null;
      const rule = baseRule(this.id, this.name);
      rule.filter.item_types = findMatching(types, ["Equipment"]);
      rule.filter.ancient = true;
      return rule;
    },
  },
  {
    id: "tpl-keep-gems-runes",
    name: "保留宝石与符文",
    summary: "保护背包和仓库里的宝石、符文材料",
    tag: "推荐",
    starter: true,
    build(catalog) {
      const types = enumNames(catalog, "item_type");
      const picked = findMatching(types, ["Gem", "Rune"]);
      if (!picked.length) return null;
      const rule = baseRule(this.id, this.name);
      rule.filter.item_types = picked;
      return rule;
    },
  },
  {
    id: "tpl-keep-minion",
    name: "保留仆从装备",
    summary: "把所有仆从专用装备自动加锁",
    tag: "常用",
    starter: true,
    build(catalog) {
      const slots = enumNames(catalog, "equip_slot");
      if (!slots.has("Minion")) return null;
      const types = enumNames(catalog, "item_type");
      if (!types.has("Equipment")) return null;
      const rule = baseRule(this.id, this.name);
      rule.filter.item_types = findMatching(types, ["Equipment"]);
      rule.filter.equip_owner = "minion";
      return rule;
    },
  },
  {
    id: "tpl-keep-crit-speed",
    name: "保留暴击 / 攻速装备",
    summary: "稀有及以上装备只要带暴击率或攻速词条就保留",
    tag: "进阶",
    starter: false,
    build(catalog) {
      const rarities = enumNames(catalog, "rarity");
      const types = enumNames(catalog, "item_type");
      const stats = enumNames(catalog, "stat");
      const statNames = findMatching(stats, ["CritChance", "AttackSpeed", "WeaponSpeed"]);
      if (!statNames.length || !types.has("Equipment")) return null;
      const rule = baseRule(this.id, this.name);
      rule.filter.rarities = findMatching(rarities, ["Rare", "Legendary", "Divine", "BlackMist"]);
      rule.filter.item_types = findMatching(types, ["Equipment"]);
      if (!rule.filter.rarities.length) return null;
      rule.stats = statNames.map((stat) => ({ stat, kind: null, op: "gte", value: 0.01 }));
      rule.min_hits = rule.stats.length > 0 ? 1 : 0;
      return rule;
    },
  },
];

export function buildRuleFromTemplate(templateId, catalog) {
  const tpl = RULE_TEMPLATES.find((t) => t.id === templateId);
  if (!tpl) return null;
  return tpl.build(catalog);
}

export function buildStarterRules(catalog, existingIds = []) {
  const existing = new Set(existingIds);
  const rules = [];
  for (const tpl of RULE_TEMPLATES) {
    if (!tpl.starter || existing.has(tpl.id)) continue;
    const rule = tpl.build(catalog);
    if (rule) rules.push(rule);
  }
  return rules;
}

export function existingTemplateIds(rulesDoc) {
  return new Set((rulesDoc?.rules ?? []).map((r) => r?.id).filter(Boolean));
}

export const MANAGED_PRESETS = [
  {
    id: "safe-deposit-manual",
    title: "安全存仓（新手推荐）",
    badge: "最稳妥",
    description: "回城自动锁好要保留的装备，再提醒你在游戏里手动点一次“全部存入”。",
    settings: {
      action: "deposit",
      salvage_rarity: null,
      auto_execute: false,
      await_timeout_minutes: 10,
      max_cycles: 0,
      time_budget_minutes: 0,
      deep: { enabled: false },
    },
    risky: false,
  },
  {
    id: "auto-deposit-loop",
    title: "自动存仓循环",
    badge: "省心",
    description: "锁好保留装备后自动执行存入仓库（需确认风险；首次成功前只允许存入）。",
    settings: {
      action: "deposit",
      salvage_rarity: null,
      auto_execute: true,
      await_timeout_minutes: 10,
      max_cycles: 0,
      time_budget_minutes: 0,
      deep: { enabled: false },
    },
    risky: true,
  },
  {
    id: "deep-farm-pickup",
    title: "自动拾取与整理",
    badge: "进阶",
    description: "按已保存的刷图设置运行，拾取掉落、收取马车并自动存仓。其他高级设置也会生效。",
    settings: {
      action: "deposit",
      salvage_rarity: null,
      auto_execute: true,
      await_timeout_minutes: 10,
      max_cycles: 0,
      time_budget_minutes: 0,
      deep: {
        enabled: true,
        pickup_ground: true,
        carriage_collect: true,
      },
    },
    risky: true,
  },
];
