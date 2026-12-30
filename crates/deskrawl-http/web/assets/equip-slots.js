// 自动换装部位键：必须与游戏 EquipSlotId 常量名一致（docs/parity-ui-spec.md 第 3 节）。

export const EQUIP_PREF_SLOTS = [
  { key: "Weapon", label: "武器", hints: ["weapon", "sword", "bow", "staff", "axe", "mace", "dagger", "wand", "spear", "crossbow", "blade", "hammer", "orb", "scythe", "剑", "弓", "杖", "斧", "锤", "匕", "弩", "枪", "刃", "镰", "法球", "魔杖", "巨剑"] },
  { key: "Helm", label: "头盔", hints: ["helm", "hood", "crown", "hat", "mask", "circlet", "cap", "头盔", "兜帽", "王冠", "之冠", "面具", "头饰", "帽"] },
  { key: "Chest", label: "胸甲", hints: ["chest", "armor", "robe", "plate", "tunic", "vest", "cuirass", "mail", "胸甲", "法袍", "战甲", "长袍", "护甲", "铠甲", "外衣"] },
  { key: "Pants", label: "裤子", hints: ["leg", "pant", "greave", "trouser", "cuish", "护腿", "裤", "腿甲"] },
  { key: "Boots", label: "靴子", hints: ["boot", "shoe", "sandal", "step", "tread", "靴", "鞋", "足"] },
  { key: "Belt", label: "腰带", hints: ["belt", "sash", "girdle", "cord", "waist", "腰带", "束带", "腰"] },
  { key: "Ring1", label: "戒指 1", hints: ["ring", "band", "signet", "loop", "戒", "指环"] },
  { key: "Ring2", label: "戒指 2", hints: ["ring", "band", "signet", "loop", "戒", "指环"] },
  { key: "Necklace", label: "项链", hints: ["amulet", "neck", "pendant", "talisman", "charm", "choker", "项链", "吊坠", "护符", "坠"] },
  { key: "Shoulder", label: "肩甲", hints: ["shoulder", "pauldron", "mantle", "肩", "肩甲", "护肩"] },
  { key: "Gloves", label: "手套", hints: ["glove", "gauntlet", "mitt", "hand", "grip", "bracer", "手套", "护手", "手甲", "护腕"] },
  { key: "Back", label: "披风", hints: ["cloak", "cape", "mantle", "shroud", "wing", "back", "披风", "斗篷", "披肩", "羽翼"] },
];

const LEGACY_SLOT_KEYS = {
  Legs: "Pants",
  Amulet: "Necklace",
  Bracers: "Gloves",
  Cloak: "Back",
};

export function canonicalEquipSlotId(name) {
  return LEGACY_SLOT_KEYS[name] ?? name;
}

export function migrateSlotPrefs(prefs) {
  const src = prefs && typeof prefs === "object" ? prefs : {};
  const out = {};
  for (const [key, pref] of Object.entries(src)) {
    if (LEGACY_SLOT_KEYS[key] == null) out[key] = pref;
  }
  for (const [key, pref] of Object.entries(src)) {
    const canonical = LEGACY_SLOT_KEYS[key];
    if (canonical && out[canonical] == null) out[canonical] = pref;
  }
  return out;
}

export function migrateSkipSlots(slots) {
  const seen = new Set();
  const out = [];
  for (const slot of Array.isArray(slots) ? slots : []) {
    const canonical = canonicalEquipSlotId(slot);
    if (!seen.has(canonical)) {
      seen.add(canonical);
      out.push(canonical);
    }
  }
  return out;
}
