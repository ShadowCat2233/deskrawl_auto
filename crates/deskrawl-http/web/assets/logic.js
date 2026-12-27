// 界面的纯函数：格式化、筛选、错误映射、事件流解析。不访问 DOM 与网络，
// 由 `node --test` 直接测试（见 crates/deskrawl-http/web-tests）。

export const MAX_STATS = 16;
export const MAX_BACKOFF_MS = 30000;
export const CAPACITY_MIN = 1;
export const CAPACITY_MAX = 32;
export const MONITOR_MIN = 2;
export const MONITOR_MAX = 60;

export const ACTIONS = [
  { value: "lock", label: "锁定" },
  { value: "move_to_storage", label: "移到仓库" },
  { value: "move_to_inventory", label: "移到背包" },
  { value: "mark", label: "仅标记" },
];

export const OPS = [
  { value: "gte", label: "≥" },
  { value: "lte", label: "≤" },
  { value: "between", label: "区间" },
];

export const CONTAINERS = [
  { value: "inventory", label: "背包" },
  { value: "storage", label: "仓库" },
];

const OUTCOME_TEXT = { match: "命中", unknown: "未知", no_match: "无规则命中" };
const VERDICT_TEXT = { match: "命中", unknown: "未知", no_match: "未命中" };
const RESULT_MARK = { true: "✓", false: "✗", unknown: "?" };

const SUBJECT_TEXT = {
  container: "容器",
  item: "物品数据",
  item_type: "物品类型",
  equip_slot: "装备部位",
  equip_owner: "装备归属",
  class: "职业",
  instance: "装备实例",
  rarity: "品质",
  level: "等级",
  locked: "锁定状态",
  ancient: "远古",
};

const FIELD_TEXT = {
  id: "编号",
  name: "名称",
  enabled: "启用",
  action: "动作",
  filter: "筛选",
  containers: "容器",
  item_types: "物品类型",
  equip_slots: "装备部位",
  equip_owner: "装备归属",
  rarities: "品质",
  classes: "职业",
  level: "等级",
  min: "下限",
  max: "上限",
  locked: "锁定状态",
  ancient: "远古",
  stats: "条件",
  stat: "属性",
  kind: "数值类型",
  op: "运算",
  value: "数值",
  value2: "上限",
  min_hits: "命中数量",
  affix_capacity: "词条容量",
  schema: "版本",
  rules: "规则",
};

const CODE_TEXT = {
  invalid_request: "请求格式无效。",
  rule_invalid: "规则校验失败。",
  forbidden_host: "仅限本机访问。",
  forbidden_origin: "操作来源无效，请重新打开助手页面。",
  invalid_token: "会话已失效，请重新打开助手页面。",
  not_found: "资源不存在。",
  method_not_allowed: "不支持的请求方法。",
  busy: "当前操作尚未完成，请稍候。",
  conflict: "文档已被修改或无法写入，请刷新后重试。",
  not_connected: "尚未连接游戏，或还没有读取到快照。",
  disabled: "该功能已关闭。",
  payload_too_large: "请求过大。",
  internal: "内部错误。",
  online_character: "当前是在线角色，设置中未允许对在线角色写入。",
  stale_snapshot: "快照已更新，请先查看最新的预览。",
  write_failed: "写操作失败。",
  first_apply_single: "第一次应用只允许一项，成功后才允许批量。",
  no_update: "没有可安装的更新。",
};

export function actionText(action) {
  const found = ACTIONS.find((a) => a.value === action);
  return found ? found.label : String(action ?? "");
}

export function opText(op) {
  const found = OPS.find((o) => o.value === op);
  return found ? found.label : String(op ?? "");
}

export function outcomeText(outcome) {
  return OUTCOME_TEXT[outcome] ?? String(outcome ?? "");
}

export function verdictText(verdict) {
  return VERDICT_TEXT[verdict] ?? String(verdict ?? "");
}

// 词条数值按 f32 保存，显示时去掉浮点误差：最多 4 位小数，去掉末尾的 0。
export function formatValue(value) {
  if (value === null || value === undefined) {
    return "数值无效";
  }
  if (!Number.isFinite(value)) {
    return String(value);
  }
  const rounded = Math.round(value * 10000) / 10000;
  return Object.is(rounded, -0) ? "0" : String(rounded);
}

// 枚举值 `{value, name, label?}` 的显示文本：显示名 → 常量名 → 数值。
export function namedText(named) {
  if (!named) {
    return "";
  }
  return named.label || named.name || `#${named.value}`;
}

// 一项判定检查的说明，例如“品质 ✓”“条件 2 ✗”“命中 1/2（未知 1）”。
export function checkText(check) {
  const mark = RESULT_MARK[check.result] ?? "?";
  if (check.subject === "stat") {
    return `条件 ${check.index + 1} ${mark}`;
  }
  if (check.subject === "hits") {
    const unknown = check.unknown ? `，未知 ${check.unknown}` : "";
    return `命中 ${check.hits}/${check.min_hits}${unknown} ${mark}`;
  }
  return `${SUBJECT_TEXT[check.subject] ?? check.subject} ${mark}`;
}

// 一条条件的摘要，例如“力量 ≥ 10”“暴击 区间 0.05–0.2”。
export function conditionText(stat, label) {
  const name = label || stat.stat;
  const kind = stat.kind ? `（${stat.kind}）` : "";
  if (stat.op === "between") {
    return `${name}${kind} 区间 ${formatValue(stat.value)}–${formatValue(stat.value2)}`;
  }
  return `${name}${kind} ${opText(stat.op)} ${formatValue(stat.value)}`;
}

// 把后端的 JSON 路径（如 `rule.stats[1].value2`）转成中文位置说明。
export function describePath(path) {
  if (!path || path === "$") {
    return "整个文档";
  }
  const parts = [];
  for (const segment of path.split(".")) {
    const match = /^(.*?)(?:\[(\d+)\])?$/.exec(segment);
    const [, key, index] = match;
    if (key === "rule" && parts.length === 0) {
      parts.push("规则");
      continue;
    }
    if (key === "document" && parts.length === 0) {
      parts.push("导入文档");
      continue;
    }
    const text = FIELD_TEXT[key] ?? key;
    parts.push(index === undefined ? text : `${text} ${Number(index) + 1}`);
  }
  return parts.join(" · ");
}

// 统一的错误对象：code、固定文案、具体原因、规则错误列表、是否会话失效。
export function errorFromResponse(status, body) {
  const error = body && typeof body === "object" ? body.error : null;
  const code = error && typeof error.code === "string" ? error.code : "http_" + status;
  const message =
    (error && typeof error.message === "string" && error.message) ||
    CODE_TEXT[code] ||
    `请求失败（HTTP ${status}）。`;
  const errors = Array.isArray(body?.errors)
    ? body.errors.map((e) => ({
        path: String(e.path ?? ""),
        message: String(e.message ?? ""),
        where: describePath(String(e.path ?? "")),
      }))
    : [];
  return {
    status,
    code,
    message,
    detail: typeof body?.detail === "string" ? body.detail : "",
    errors,
    sessionExpired: body?.session_expired === true || code === "invalid_token",
  };
}

// 一行可读的错误说明。
export function errorSummary(error) {
  if (!error) {
    return "";
  }
  return error.detail ? `${error.message}${error.detail}` : error.message;
}

// 事件流重连的等待时间：1、2、4……秒，最长 30 秒。
export function backoffDelay(attempt) {
  const n = Math.max(0, Math.floor(attempt));
  return Math.min(MAX_BACKOFF_MS, 1000 * 2 ** Math.min(n, 15));
}

// text/event-stream 解析器：按块喂入文本，返回完整的事件 `{event, data}`；
// 注释行（心跳）与没有 data 的事件被忽略。
export class SseParser {
  constructor() {
    this.buffer = "";
    this.event = "";
    this.data = [];
  }

  push(chunk) {
    this.buffer += chunk;
    const out = [];
    let newline;
    while ((newline = this.buffer.search(/\r\n|\r|\n/)) !== -1) {
      const line = this.buffer.slice(0, newline);
      const width = this.buffer.startsWith("\r\n", newline) ? 2 : 1;
      // 末尾单独的 \r 可能是 \r\n 的前半，等待下一块。
      if (width === 1 && this.buffer[newline] === "\r" && newline === this.buffer.length - 1) {
        break;
      }
      this.buffer = this.buffer.slice(newline + width);
      this.line(line, out);
    }
    return out;
  }

  line(line, out) {
    if (line === "") {
      if (this.data.length > 0) {
        out.push({ event: this.event || "message", data: this.data.join("\n") });
      }
      this.event = "";
      this.data = [];
      return;
    }
    if (line.startsWith(":")) {
      return;
    }
    const colon = line.indexOf(":");
    const field = colon === -1 ? line : line.slice(0, colon);
    let value = colon === -1 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) {
      value = value.slice(1);
    }
    if (field === "event") {
      this.event = value;
    } else if (field === "data") {
      this.data.push(value);
    }
  }
}

// 格子的品质：有装备实例时用实例品质，否则用物品定义的基础品质。
export function slotRarity(slot) {
  return slot?.item?.instance?.rarity ?? slot?.item?.definition?.base_rarity ?? null;
}

// 品质常量名到档位（目录中按数值排序后的位置），用于配色。
export function rarityTiers(rarities) {
  const sorted = [...(rarities ?? [])].sort((a, b) => a.value - b.value);
  const tiers = new Map();
  sorted.forEach((entry, index) => tiers.set(entry.name, index));
  return tiers;
}

export function slotName(slot) {
  const definition = slot?.item?.definition;
  return slot?.name || definition?.item_type?.label || definition?.item_type?.name || "未知物品";
}

export function slotLocked(slot) {
  return Boolean(slot?.item?.instance?.locked || slot?.item?.slot_locked);
}

// 背包格子筛选。`filter`：`{outcome, rarity, category, text, locked, minLevel, maxLevel, minUpgrade}`。
export function filterSlots(slots, filter) {
  const outcome = filter?.outcome ?? "all";
  const rarity = filter?.rarity ?? "";
  const category = filter?.category ?? "";
  const text = (filter?.text ?? "").trim().toLowerCase();
  const locked = filter?.locked ?? "all";
  const hasMinLevel = filter?.minLevel !== "" && filter?.minLevel !== undefined && filter?.minLevel !== null;
  const hasMaxLevel = filter?.maxLevel !== "" && filter?.maxLevel !== undefined && filter?.maxLevel !== null;
  const minLevel = hasMinLevel ? Number(filter.minLevel) : null;
  const maxLevel = hasMaxLevel ? Number(filter.maxLevel) : null;
  const hasMinUpgrade = filter?.minUpgrade !== "" && filter?.minUpgrade !== undefined && filter?.minUpgrade !== null;
  const minUpgrade = hasMinUpgrade ? Number(filter.minUpgrade) : null;
  return (slots ?? []).filter((slot) => {
    if (outcome !== "all" && slot.outcome !== outcome) {
      return false;
    }
    if (rarity && slotRarity(slot)?.name !== rarity) {
      return false;
    }
    if (category && slotCategory(slot) !== category) {
      return false;
    }
    if (text && !slotName(slot).toLowerCase().includes(text)) {
      return false;
    }
    if (locked === "locked" && !slotLocked(slot)) {
      return false;
    }
    if (locked === "unlocked" && slotLocked(slot)) {
      return false;
    }
    const level = slot?.item?.instance?.item_level;
    if (Number.isFinite(minLevel) && !(Number.isFinite(level) && level >= minLevel)) {
      return false;
    }
    if (Number.isFinite(maxLevel) && !(Number.isFinite(level) && level <= maxLevel)) {
      return false;
    }
    const upgrade = slot?.item?.instance?.upgrade_level ?? 0;
    if (Number.isFinite(minUpgrade) && upgrade < minUpgrade) {
      return false;
    }
    return true;
  });
}

export function filterActive(filter) {
  return Boolean(
    (filter?.outcome && filter.outcome !== "all") ||
      filter?.rarity ||
      filter?.category ||
      (filter?.text ?? "").trim() ||
      (filter?.locked && filter.locked !== "all") ||
      (filter?.minLevel !== "" && filter?.minLevel !== undefined && filter?.minLevel !== null) ||
      (filter?.maxLevel !== "" && filter?.maxLevel !== undefined && filter?.maxLevel !== null) ||
      (filter?.minUpgrade !== "" && filter?.minUpgrade !== undefined && filter?.minUpgrade !== null),
  );
}

// 物品排序（位置在“更多筛选/排序”中启用后生效）。`sort` 取值见 SORT_OPTIONS。
export const SORT_OPTIONS = [
  { value: "", label: "默认（容器与格子位置）" },
  { value: "index_asc", label: "格号从小到大" },
  { value: "index_desc", label: "格号从大到小" },
  { value: "level_desc", label: "物品等级从高到低" },
  { value: "level_asc", label: "物品等级从低到高" },
  { value: "upgrade_desc", label: "强化从高到低" },
  { value: "upgrade_asc", label: "强化从低到高" },
  { value: "count_desc", label: "数量从多到少" },
  { value: "name_asc", label: "物品名称" },
];

export function sortSlots(slots, sort) {
  const list = [...(slots ?? [])];
  const byIndex = (a, b) => (a.index ?? 0) - (b.index ?? 0);
  const byNumber = (pick, dir) => (a, b) => {
    const va = pick(a);
    const vb = pick(b);
    const hasA = Number.isFinite(va);
    const hasB = Number.isFinite(vb);
    if (hasA !== hasB) return hasA ? -1 : 1;
    if (hasA && va !== vb) return dir * (va - vb);
    return byIndex(a, b);
  };
  switch (sort) {
    case "index_asc":
      return list.sort(byIndex);
    case "index_desc":
      return list.sort((a, b) => -byIndex(a, b));
    case "level_desc":
      return list.sort(byNumber((s) => s?.item?.instance?.item_level, -1));
    case "level_asc":
      return list.sort(byNumber((s) => s?.item?.instance?.item_level, 1));
    case "upgrade_desc":
      return list.sort(byNumber((s) => s?.item?.instance?.upgrade_level ?? 0, -1));
    case "upgrade_asc":
      return list.sort(byNumber((s) => s?.item?.instance?.upgrade_level ?? 0, 1));
    case "count_desc":
      return list.sort(byNumber((s) => s?.item?.count ?? 0, -1));
    case "name_asc": {
      const collator = new Intl.Collator("zh-Hans-CN");
      return list.sort((a, b) => collator.compare(slotName(a), slotName(b)) || byIndex(a, b));
    }
    default:
      return list.sort(byIndex);
  }
}

// ---- 非装备细分类、图标与运行时配色（M10a） ----

export const ITEM_CATEGORIES = [
  { name: "equipment", label: "装备" },
  { name: "random_equipment", label: "随机装备" },
  { name: "gem", label: "宝石" },
  { name: "rune", label: "符文" },
  { name: "chest", label: "宝箱" },
  { name: "rein", label: "缰绳" },
  { name: "consumable", label: "消耗品/药水" },
  { name: "gold_bar", label: "金条" },
  { name: "reveal_stone", label: "开光石" },
  { name: "fish", label: "鱼类" },
  { name: "material", label: "材料" },
  { name: "other", label: "其他" },
];

const ITEM_TYPE_CATEGORY = {
  Equipment: "equipment",
  RandomEquipment: "random_equipment",
  Gem: "gem",
  Rune: "rune",
  Consumable: "consumable",
  Commodity: "gold_bar",
  Material: "material",
};

const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;
const ICON_ASSET_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;

export function categoryText(category, entries) {
  const list = Array.isArray(entries) && entries.length > 0 ? entries : ITEM_CATEGORIES;
  const found = list.find((c) => c.name === category);
  return found ? found.label : String(category ?? "其他");
}

export function slotCategory(slot) {
  if (typeof slot?.category === "string" && slot.category) {
    return slot.category;
  }
  const typeName = slot?.item?.definition?.item_type?.name;
  return ITEM_TYPE_CATEGORY[typeName] ?? "other";
}

export function isValidIconAsset(asset) {
  return typeof asset === "string" && ICON_ASSET_RE.test(asset) && !asset.includes("..");
}

export function iconFallbackText(slot) {
  const name = slotName(slot).trim();
  return name ? Array.from(name)[0] : "?";
}

// 将目录返回的运行时品质配色生成安全的 `:root` CSS 变量规则（严格校验 #rrggbb）。
export function buildRarityThemeCss(catalog) {
  const colors = catalog?.rarity_colors;
  const rarities = catalog?.enums?.rarity;
  if (!colors || typeof colors !== "object" || !Array.isArray(rarities)) {
    return "";
  }
  const tiers = rarityTiers(rarities);
  const decls = [];
  for (const [constant, tier] of tiers.entries()) {
    const hex = colors[constant];
    if (tier >= 0 && tier <= 7 && typeof hex === "string" && HEX_COLOR.test(hex)) {
      decls.push(`--tier-${tier}: ${hex.toLowerCase()};`);
    }
  }
  if (typeof colors.BlackMist === "string" && HEX_COLOR.test(colors.BlackMist)) {
    decls.push(`--black-mist: ${colors.BlackMist.toLowerCase()};`);
  }
  return decls.length > 0 ? `:root { ${decls.join(" ")} }` : "";
}

// 快照中每个品质出现过的最多词条数，供设置词条容量时参考。
export function observedCapacity(slots) {
  const out = {};
  for (const slot of slots ?? []) {
    const instance = slot?.item?.instance;
    const name = instance?.rarity?.name;
    if (!name) {
      continue;
    }
    out[name] = Math.max(out[name] ?? 0, instance.affixes?.length ?? 0);
  }
  return out;
}

// 装备归属（M11a）：`character` 角色装备、`minion` 仆从装备、空值不限。
export const EQUIP_OWNERS = [
  { value: "", label: "不限" },
  { value: "character", label: "角色装备" },
  { value: "minion", label: "仆从装备" },
];

export function equipOwnerText(owner) {
  const found = EQUIP_OWNERS.find((o) => o.value === (owner ?? ""));
  return found ? found.label : String(owner ?? "");
}

// 装备槽位中文名（EquipSlotId 与 EquipSlotType 共用；Ring1/Ring2 为双戒指槽）。
const SLOT_TEXT = {
  Weapon: "武器",
  Helm: "头盔",
  Chest: "胸甲",
  Pants: "腿甲",
  Boots: "靴子",
  Belt: "腰带",
  Ring: "戒指",
  Ring1: "戒指 1",
  Ring2: "戒指 2",
  Necklace: "项链",
  Shoulder: "护肩",
  Gloves: "手套",
  Back: "披风",
  Minion: "仆从装备",
};

export function equipSlotText(slot) {
  return SLOT_TEXT[slot] ?? String(slot ?? "");
}

// 参考战力数值显示：保留最多两位小数；无效时显示“—”。
export function formatPower(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "—";
  }
  const rounded = Math.round(value * 100) / 100;
  return Object.is(rounded, -0) ? "0" : String(rounded);
}

// 换装参考分变化：正数带 +，0 显示 ±0。
export function powerDeltaText(delta) {
  if (typeof delta !== "number" || !Number.isFinite(delta) || Math.abs(delta) < 0.005) {
    return "±0";
  }
  return `${delta > 0 ? "+" : ""}${formatPower(delta)}`;
}

// 参考战力摘要，例如“合计 53.2（进攻 33，防御 20.2；未计入 1 条）”。
export function powerScoreText(power) {
  if (!power) {
    return "—";
  }
  const extra = power.uncounted > 0 ? `；未计入 ${power.uncounted} 条` : "";
  return `合计 ${formatPower(power.total)}（进攻 ${formatPower(power.offense)}，防御 ${formatPower(power.defense)}${extra}）`;
}

// 枚举下拉选项：`[{name, label}]`，保持目录顺序；`extra` 中目录没有的名称追加在后面。
export function enumOptions(entries, extra = []) {
  const out = (entries ?? []).map((e) => ({ name: e.name, label: e.label || e.name }));
  for (const name of extra) {
    if (name && !out.some((o) => o.name === name)) {
      out.push({ name, label: `${name}（目录中没有）` });
    }
  }
  return out;
}

export function labelOf(entries, name) {
  const found = (entries ?? []).find((e) => e.name === name);
  return found?.label || name;
}

// 新规则 ID：`r-` 加 6 位十六进制；与已有 ID 冲突时重试。
export function newRuleId(existing, random = Math.random) {
  const taken = new Set(existing ?? []);
  for (let i = 0; i < 1000; i += 1) {
    const hex = Math.floor(random() * 0x1000000)
      .toString(16)
      .padStart(6, "0");
    const id = `r-${hex}`;
    if (!taken.has(id)) {
      return id;
    }
  }
  return `r-${Date.now().toString(16)}`;
}

export function emptyRule(id) {
  return {
    id,
    name: "新规则",
    enabled: true,
    action: "mark",
    filter: {
      containers: [],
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

function numberOrNull(text) {
  if (text === null || text === undefined) {
    return null;
  }
  const trimmed = String(text).trim();
  if (trimmed === "") {
    return null;
  }
  const n = Number(trimmed);
  return Number.isFinite(n) ? n : trimmed;
}

// 编辑器草稿转成提交给后端的规则：数字字段转为数字（无法转换的原样保留，由后端报错），
// 非区间条件去掉 value2。
export function ruleFromDraft(draft) {
  const filter = draft.filter;
  return {
    id: draft.id,
    name: draft.name,
    enabled: Boolean(draft.enabled),
    action: draft.action,
    filter: {
      containers: [...filter.containers],
      item_types: [...filter.item_types],
      equip_slots: [...filter.equip_slots],
      rarities: [...filter.rarities],
      classes: [...filter.classes],
      level: { min: numberOrNull(filter.level.min), max: numberOrNull(filter.level.max) },
      locked: filter.locked,
      ancient: filter.ancient,
      equip_owner: filter.equip_owner || null,
    },
    stats: draft.stats.map((s) => {
      const out = { stat: s.stat, kind: s.kind || null, op: s.op, value: numberOrNull(s.value) };
      if (s.op === "between") {
        out.value2 = numberOrNull(s.value2);
      }
      return out;
    }),
    min_hits: Number(draft.min_hits),
  };
}

// 深拷贝规则作为草稿；旧规则缺少 `equip_owner` 时补成 `null`（不限）。
export function draftFromRule(rule) {
  const draft = JSON.parse(JSON.stringify(rule));
  if (draft?.filter && draft.filter.equip_owner === undefined) {
    draft.filter.equip_owner = null;
  }
  return draft;
}

// 命中数量步进：限制在 0…条件数之间。
export function clampHits(value, statCount) {
  const n = Number.isFinite(value) ? Math.trunc(value) : 0;
  return Math.max(0, Math.min(statCount, n));
}

// 词条容量表单：`{品质名: 文本}` → `{品质名: 整数}`，空白表示不设；返回 `{capacity, invalid}`。
export function capacityFromInputs(inputs) {
  const capacity = {};
  const invalid = [];
  for (const [name, text] of Object.entries(inputs ?? {})) {
    const trimmed = String(text ?? "").trim();
    if (trimmed === "") {
      continue;
    }
    const n = Number(trimmed);
    if (!Number.isInteger(n) || n < CAPACITY_MIN || n > CAPACITY_MAX) {
      invalid.push(name);
      continue;
    }
    capacity[name] = n;
  }
  return { capacity, invalid };
}

export function moveItem(list, index, delta) {
  const target = index + delta;
  if (index < 0 || index >= list.length || target < 0 || target >= list.length) {
    return [...list];
  }
  const out = [...list];
  const [item] = out.splice(index, 1);
  out.splice(target, 0, item);
  return out;
}

export function logQueryString({ category, query, before, limit } = {}) {
  const params = new URLSearchParams();
  if (category) params.set("category", category);
  if (query) params.set("query", query);
  if (before) params.set("before", before);
  if (limit) params.set("limit", String(limit));
  const text = params.toString();
  return text ? `?${text}` : "";
}

function pad(n, width = 2) {
  return String(n).padStart(width, "0");
}

// RFC 3339 时间显示为本地时间 `YYYY-MM-DD HH:MM:SS`；无法解析时原样返回。
export function formatTime(text) {
  if (!text) {
    return "";
  }
  const date = new Date(text);
  if (Number.isNaN(date.getTime())) {
    return String(text);
  }
  return (
    `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ` +
    `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
  );
}

export function gameStatusText(game) {
  switch (game?.status) {
    case "connected":
      return `已连接（PID ${game.pid}）`;
    case "connecting":
      return "正在连接……";
    case "failed":
      return "连接失败";
    default:
      return "未连接";
  }
}

export function documentWarnings(documents) {
  const out = [];
  const names = { settings: "设置", rules: "规则", affix_combos: "词条组合" };
  for (const [key, label] of Object.entries(names)) {
    const status = documents?.[key];
    if (status === "corrupt") {
      out.push(`${label}文件已损坏，当前使用默认值运行；可在数据目录的备份中恢复。`);
    } else if (status === "too_new") {
      out.push(`${label}文件由更新版本的助手写入，当前使用默认值运行且不会覆盖它。`);
    }
  }
  return out;
}

// ---- 写操作（M7） ----

export const WRITE_MODE_TEXT = { dry_run: "预演", test: "测试写入", apply: "应用" };
const ITEM_OUTCOME_TEXT = {
  planned: "将写入",
  ok: "已完成",
  no_op: "已是目标状态",
  refused: "未执行（检查未通过）",
  failed: "失败",
  rolled_back: "读回不一致，已恢复原值",
  skipped: "已跳过",
  pending: "等待执行",
  listed: "已上架",
  awaiting_mobile_confirmation: "已提交，等待手机确认",
};
const BATCH_OUTCOME_TEXT = { ok: "成功", refused: "有项未执行", failed: "失败", cancelled: "已取消", running: "进行中" };
const PERSISTENCE_TEXT = {
  not_applicable: "无需保存",
  pending: "等待游戏保存",
  persisted: "游戏已开始保存",
  unknown: "保存状态未知",
};

export function itemOutcomeText(outcome) {
  return ITEM_OUTCOME_TEXT[outcome] ?? String(outcome ?? "");
}

export function batchOutcomeText(outcome) {
  return BATCH_OUTCOME_TEXT[outcome] ?? String(outcome ?? "");
}

export function persistenceText(persistence) {
  return PERSISTENCE_TEXT[persistence] ?? String(persistence ?? "");
}

// 发起写入的目标：从快照中取格子的 uid 摘要（没有 uid 时为 null）。
export function writeItem(snapshot, container, index) {
  const block = snapshot?.containers?.find((c) => c.kind === container);
  const slot = block?.slots?.find((s) => s.index === index);
  if (!slot) {
    return null;
  }
  return { container, index, uid_digest: slot.uid_digest ?? null };
}

// 当前预览中的锁定计划：需要执行、动作为锁定且结果为命中的格子。
export function lockPlan(slots) {
  return (slots ?? []).filter((s) => s.planned && s.action === "lock" && s.outcome === "match");
}

// 以最小货币单位表示的金额显示为两位小数，例如 115 → "1.15"。
export function formatMinor(amount) {
  const n = typeof amount === "number" ? amount : NaN;
  if (!Number.isSafeInteger(n) || n < 0) {
    return "—";
  }
  return `${Math.floor(n / 100)}.${String(n % 100).padStart(2, "0")}`;
}

const STEAM_ACTION_TEXT = { sell: "Steam 上架出售", cancel_listing: "Steam 撤销挂单" };
const EXEC_ACTION_TEXT = { deposit: "全部存入", sell: "全部出售", salvage: "全部分解" };
const EXEC_MODE_TEXT = { dry_run: "预演", test: "测试", apply: "应用" };
const EXEC_OUTCOME_TEXT = {
  ok: "成功",
  no_op: "无变化",
  not_started: "未开始执行",
  failed: "失败",
  unknown: "结果未知（请检查游戏）",
  refused: "已拒绝",
};

// 回执标题，例如“应用锁定 1 项 · 成功”“Steam 上架出售 1 项 · 成功”“执行器 · 全部存入（应用）· 成功”。
export const STORAGE_ZONE_CATEGORIES = [
  { key: "material", label: "材料" },
  { key: "consumable", label: "消耗品" },
  { key: "equipment", label: "装备" },
  { key: "rune", label: "符文" },
  { key: "gem", label: "宝石" },
  { key: "commodity", label: "商品" },
];

// 与 deskrawl-core `SlotCategory::from_item_type` 一致：1 材料、2 消耗品、3/4 装备、5 符文、6 宝石、7 商品。
export function zoneCategoryForItemType(itemType) {
  switch (itemType) {
    case 1:
      return "material";
    case 2:
      return "consumable";
    case 3:
    case 4:
      return "equipment";
    case 5:
      return "rune";
    case 6:
      return "gem";
    case 7:
      return "commodity";
    default:
      return null;
  }
}

export function zoneCategoryText(category) {
  return STORAGE_ZONE_CATEGORIES.find((item) => item.key === category)?.label ?? String(category ?? "未分类");
}

export function transferDirectionText(direction) {
  switch (direction) {
    case "deposit":
      return "存入仓库（背包 → 仓库）";
    case "withdraw":
      return "取出仓库（仓库 → 背包）";
    case "reshelve":
      return "仓库内重分区（仓库 → 仓库）";
    default:
      return String(direction ?? "未知方向");
  }
}

// 源容器：deposit 从背包选，withdraw 与 reshelve 从仓库选。
export function transferSourceKind(direction) {
  return direction === "deposit" ? "inventory" : "storage";
}

export function transferOutcomeText(outcome) {
  const map = {
    ok: "成功",
    paused: "已完成计划步骤，剩余待处理（暂停）",
    partial: "部分完成后停止",
    refused: "已拒绝（未搬动）",
    cancelled: "已取消（备份失败）",
    unknown: "结果未知（请检查游戏）",
  };
  return map[outcome] ?? String(outcome ?? "未知");
}

export function pauseReasonText(reason) {
  const map = {
    target_page_full: "目标页已满，剩余物品留在源格",
    readback_mismatch: "读回与计划不一致，已停止后续步骤",
    step_failed: "某一步未完成，已停止后续步骤",
  };
  return map[reason] ?? "";
}

// 分区下拉选项：未解锁页禁选并标明锁定，避免误把分区指向未解锁页。
export function zoneSelectOptions(pages) {
  return (pages ?? []).map((page) => ({
    value: String(page.index),
    label: page.unlocked
      ? `第 ${page.index + 1} 页（空闲 ${page.free} / ${page.free + page.used}）`
      : `第 ${page.index + 1} 页（未解锁）`,
    disabled: !page.unlocked,
  }));
}

// 从快照原始容器与预览名称整理出仓库页可选的格子视图（含分区类别、锁定与堆叠上限）。
export function warehouseContainerSlots(snapshot, previewSlots, kind, pageSize = 50) {
  const block = snapshot?.containers?.find((c) => c.kind === kind && c.available);
  if (!block) return [];
  return (block.slots ?? [])
    .map((slot) => {
      const prev = (previewSlots ?? []).find((p) => p.container === kind && p.index === slot.index);
      const itemType = slot.item?.item_type ?? prev?.item?.definition?.item_type?.value ?? null;
      const category = zoneCategoryForItemType(itemType);
      return {
        index: slot.index,
        count: slot.count,
        name: prev?.name || slot.item?.asset || prev?.asset || "未知物品",
        asset: slot.item?.asset || prev?.asset || null,
        category,
        categoryText: category ? zoneCategoryText(category) : `类型 ${itemType ?? "?"}`,
        locked: Boolean(slot.slot_locked || slot.instance?.locked || slot.item?.slot_locked),
        maxStack: slot.item?.max_stack ?? prev?.item?.definition?.max_stack ?? 1,
        page: Math.floor(slot.index / (pageSize > 0 ? pageSize : 50)),
      };
    })
    .sort((a, b) => a.index - b.index);
}

export function transferPlanSummary(plan) {
  const moves = plan?.moves ?? [];
  const leftovers = plan?.leftovers ?? [];
  const pages = [...new Set(moves.map((m) => m.page))].sort((a, b) => a - b);
  return {
    steps: moves.length,
    movedCount: plan?.moved_count ?? 0,
    leftoverCount: leftovers.reduce((sum, item) => sum + (item.count ?? 0), 0),
    leftoverStacks: leftovers.length,
    mergeSteps: moves.filter((m) => m.merge).length,
    placeSteps: moves.filter((m) => !m.merge).length,
    pages,
  };
}

export function receiptTitle(receipt) {
  if (receipt?.kind === "storage_transfer") {
    return `仓库搬运 · ${transferDirectionText(receipt.direction)} · 已搬 ${receipt.moved_count ?? 0} 件 · ${transferOutcomeText(receipt.outcome)}`;
  }
  if (receipt?.kind === "executor" || receipt?.source === "executor") {
    const action = EXEC_ACTION_TEXT[receipt.action] ?? receipt.action ?? "";
    const mode = EXEC_MODE_TEXT[receipt.mode] ?? receipt.mode ?? "";
    const outcome = EXEC_OUTCOME_TEXT[receipt.outcome] ?? receipt.outcome ?? "未知";
    return `执行器 · ${action}（${mode}）· ${outcome}`;
  }
  if (receipt?.source === "steam") {
    const action = STEAM_ACTION_TEXT[receipt.action] ?? `Steam ${receipt.action ?? ""}`;
    return `${action} ${receipt.items?.length ?? 0} 项 · ${batchOutcomeText(receipt.outcome)}`;
  }
  const action = receipt?.action === "unlock" ? "解锁" : "锁定";
  const mode = WRITE_MODE_TEXT[receipt?.mode] ?? receipt?.mode ?? "";
  const count = receipt?.items?.length ?? 0;
  return `${mode}${action} ${count} 项 · ${batchOutcomeText(receipt?.outcome)}`;
}

// 回执中一项的说明，例如“背包第 1 格 阿尔法之刃：已完成”。
export function receiptItemText(item) {
  if (item.action?.kind === "sell") {
    const a = item.action;
    const text = `assetid ${a.assetid} · 买家支付 ${formatMinor(a.buyer_price)}（实得 ${formatMinor(a.seller_price)}）：${itemOutcomeText(item.outcome)}`;
    return item.error ? `${text}（${item.error}）` : text;
  }
  if (item.action?.kind === "cancel_listing") {
    const text = `挂单 ${item.action.listing_id}：${itemOutcomeText(item.outcome)}`;
    return item.error ? `${text}（${item.error}）` : text;
  }
  const where = `${item.action.container === "storage" ? "仓库" : "背包"}第 ${item.action.index + 1} 格`;
  const name = item.subject?.name || item.subject?.asset || "";
  const text = `${where}${name ? ` ${name}` : ""}：${itemOutcomeText(item.outcome)}`;
  return item.error ? `${text}（${item.error}）` : text;
}

// 预演结果中将要写入的项数。
export function plannedCount(receipt) {
  return (receipt?.items ?? []).filter((i) => i.outcome === "planned").length;
}

// 按格子序号把预览格子排进容器的全部格子位置；空位为 `null`。
export function layoutContainer(container, slots) {
  const count = Math.max(0, Number(container?.slot_count ?? 0));
  const cells = new Array(count).fill(null);
  for (const slot of slots ?? []) {
    if (slot.container === container?.kind && slot.index >= 0 && slot.index < count) {
      cells[slot.index] = slot;
    }
  }
  return cells;
}

// ---- 更新、托盘与老板键（M9a） ----

const UPDATE_STATUS_TEXT = {
  idle: "尚未检查",
  checking: "正在检查……",
  up_to_date: "已是最新版本",
  available: "有新版本可安装",
  unavailable: "最新版本不可安装",
  downloading: "正在下载并校验……",
  installing: "正在安装……",
  restarting: "安装完成，正在重新启动……",
  failed: "失败",
};

export function updateStatusText(status) {
  return UPDATE_STATUS_TEXT[status] ?? String(status ?? "");
}

const UPDATE_BUSY = ["checking", "downloading", "installing", "restarting"];

// 更新面板按钮是否可用及不可用的原因。`offline` 取自 state.offline。
export function updateActions(update, offline) {
  const busy = UPDATE_BUSY.includes(update?.status);
  let reason = "";
  if (offline) {
    reason = "当前处于离线模式，不检查也不下载更新。";
  } else if (!update?.repository) {
    reason = "未设置更新仓库，不检查更新，也不发出请求。";
  }
  return {
    canCheck: !reason && !busy,
    canInstall: !offline && !busy && Boolean(update?.available),
    busy,
    reason,
  };
}

const REPOSITORY_PART = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$/;
const REPOSITORY_NAME = /^[A-Za-z0-9._-]{1,100}$/;

// 仓库名的前端预检（后端会再校验）：空字符串或 `owner/name`。
export function repositoryValid(text) {
  if (text === "") {
    return true;
  }
  const parts = text.split("/");
  if (parts.length !== 2) {
    return false;
  }
  const [owner, name] = parts;
  return REPOSITORY_PART.test(owner) && REPOSITORY_NAME.test(name) && name !== "." && name !== "..";
}

// 托盘与老板键状态的说明行。
export function shellLines(shell) {
  if (!shell?.window) {
    return ["无窗口模式：不创建托盘，不注册老板键。"];
  }
  const lines = [shell.tray ? "托盘图标已创建。" : `托盘图标不可用：${shell.tray_error ?? "原因未知"}`];
  if (!shell.hotkey) {
    lines.push("未设置老板键。");
  } else if (shell.hotkey_registered) {
    lines.push(`老板键 ${shell.hotkey} 已生效。`);
  } else {
    lines.push(`老板键 ${shell.hotkey} 未生效：${shell.hotkey_error ?? "原因未知"}`);
  }
  return lines;
}

// 组合键捕获接口的结果说明。
export function captureText(result) {
  if (result?.hotkey) {
    return `已录制 ${result.hotkey}，保存设置后生效。`;
  }
  return result?.reason === "cancelled" ? "已取消录制。" : "10 秒内没有按下组合键。";
}

// 千分位整数格式化（非有限数或 null 回退 "0"），用于计划经验与金币显示。
export function formatGroupedInt(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "0";
  }
  const n = Math.trunc(value);
  const sign = n < 0 ? "-" : "";
  return sign + String(Math.abs(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

// 严格 #rrggbb 颜色校验，防止把接口返回值拼进 CSS。
export function isSafeHexColor(value) {
  return typeof value === "string" && HEX_COLOR.test(value);
}

// 计划物品数量后缀：qty > 1 显示 ×N，其余不显示。
export function planQtySuffix(qty) {
  return typeof qty === "number" && Number.isFinite(qty) && qty > 1 ? `×${Math.trunc(qty)}` : "";
}

// 非 ready 状态或缺少原因时的中文回退说明。
export function planStatusMessage(data) {
  if (data && typeof data.reason === "string" && data.reason.trim() !== "") {
    return data.reason;
  }
  if (data?.status === "unavailable") {
    return "当前不可预览掉落计划：请使用在线角色进入战斗关卡后查看。";
  }
  if (data?.status === "changing") {
    return "计划数据正在变化，下一轮自动重试。";
  }
  return "暂无掉落预览数据。";
}

// ---- M12b 刷图统计与推荐纯展示辅助 ----

// 中文紧凑数字格式：>= 1e8 显示 x.xx亿，>= 1e4 显示 x.x万，其余千分位整数。
export function formatCompactInt(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "0";
  }
  const n = Math.trunc(value);
  const abs = Math.abs(n);
  const sign = n < 0 ? "-" : "";
  if (abs >= 100_000_000) {
    const v = Math.round((n / 100_000_000) * 100) / 100;
    return `${v}亿`;
  }
  if (abs >= 10_000) {
    const v = Math.round((n / 10_000) * 10) / 10;
    return `${v}万`;
  }
  return sign + formatGroupedInt(Math.abs(n));
}

// 毫秒时长格式化为中文秒/分（负值与非有限数显示占位符）。
export function formatDurationMs(ms) {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) {
    return "—";
  }
  if (ms < 1000) {
    return `${Math.round(ms)} 毫秒`;
  }
  if (ms < 60_000) {
    const sec = Math.round(ms / 100) / 10;
    return `${Number.isInteger(sec) ? sec.toFixed(0) : sec.toFixed(1)} 秒`;
  }
  const wholeSec = Math.floor(ms / 1000);
  const minutes = Math.floor(wholeSec / 60);
  const seconds = wholeSec % 60;
  return seconds > 0 ? `${minutes} 分 ${seconds} 秒` : `${minutes} 分`;
}

// 掉落统计会话状态中文标签。
export function farmSessionStateLabel(state) {
  switch (state) {
    case "idle":
      return "未开始";
    case "running":
      return "统计中";
    case "stopped":
      return "已暂停";
    default:
      return "未知状态";
  }
}

// 经验口径中文名称。
export function xpBasisLabel(basis) {
  switch (basis) {
    case "planned":
      return "计划物化经验";
    case "encounter_template":
      return "遭遇模板估算";
    case "level_formula":
      return "等级公式估算";
    default:
      return "未知口径";
  }
}

// 经验口径徽标语义色（planned=ok 绿，encounter_template=warn 黄，其余 muted 灰）。
export function xpBasisTone(basis) {
  switch (basis) {
    case "planned":
      return "ok";
    case "encounter_template":
      return "warn";
    default:
      return "muted";
  }
}

// 掉落明细筛选与条数截断（按 asset / item_name 子串大小写不敏感过滤，默认最多返回 300 条）。
export function filterFarmAssetRows(rows, query, limit = 300) {
  const list = Array.isArray(rows) ? rows : [];
  const cap = Number.isFinite(limit) && limit >= 0 ? Math.trunc(limit) : 300;
  const q = typeof query === "string" ? query.trim().toLowerCase() : "";
  const matched = q
    ? list.filter((row) => {
        const asset = String(row?.asset ?? "").toLowerCase();
        const name = String(row?.item_name ?? "").toLowerCase();
        return asset.includes(q) || name.includes(q);
      })
    : list;
  return {
    totalMatched: matched.length,
    rows: matched.slice(0, cap),
  };
}

// 地图卡片主指标（按 mode + metric 选择单位时间效率或固定时长完整收益）。
export function farmPrimaryMetric(map, params = {}) {
  const mode = params?.mode === "fixed" ? "fixed" : "efficiency";
  const metric = params?.metric === "gold" ? "gold" : "xp";
  const fixedSecs = typeof params?.fixed_secs === "number" ? params.fixed_secs : 3600;
  if (mode === "fixed" && metric === "gold") {
    return { value: map?.gold_in_fixed ?? 0, text: formatCompactInt(map?.gold_in_fixed), unit: `固定 ${formatDurationMs(fixedSecs * 1000)}金币` };
  }
  if (mode === "fixed") {
    return { value: map?.xp_in_fixed ?? 0, text: formatCompactInt(map?.xp_in_fixed), unit: `固定 ${formatDurationMs(fixedSecs * 1000)}经验` };
  }
  if (metric === "gold") {
    return { value: map?.gold_per_hour ?? 0, text: formatCompactInt(map?.gold_per_hour), unit: "金币/小时" };
  }
  return { value: map?.xp_per_hour ?? 0, text: formatCompactInt(map?.xp_per_hour), unit: "经验/小时" };
}

// 地图推荐查询串构造（全部来自受控控件值）。
export function farmOverviewQuery(params = {}) {
  const parts = [
    `mode=${params.mode === "fixed" ? "fixed" : "efficiency"}`,
    `metric=${params.metric === "gold" ? "gold" : "xp"}`,
    `fixed_secs=${encodeURIComponent(String(params.fixed_secs ?? 3600))}`,
    `default_duration_secs=${encodeURIComponent(String(params.default_duration_secs ?? 120))}`,
    `xp_gain=${encodeURIComponent(String(params.xp_gain ?? 0))}`,
    `include_ineligible=${params.include_ineligible === true ? "true" : "false"}`,
  ];
  return `?${parts.join("&")}`;
}
