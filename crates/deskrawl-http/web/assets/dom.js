// DOM 构造工具。文本一律经 textContent / 文本节点插入，不拼接 HTML。

const SVG_NS = "http://www.w3.org/2000/svg";

// el("button", {class: "x", text: "保存", on: {click: fn}, attrs: {...}, data: {...}}, ...children)
export function el(tag, options = {}, ...children) {
  const node = document.createElement(tag);
  apply(node, options);
  append(node, children);
  return node;
}

function apply(node, options) {
  for (const [key, value] of Object.entries(options)) {
    if (value === undefined || value === null || value === false) {
      continue;
    }
    switch (key) {
      case "class":
        node.className = Array.isArray(value) ? value.filter(Boolean).join(" ") : value;
        break;
      case "text":
        node.textContent = String(value);
        break;
      case "on":
        for (const [event, handler] of Object.entries(value)) {
          node.addEventListener(event, handler);
        }
        break;
      case "data":
        for (const [name, v] of Object.entries(value)) {
          if (v !== undefined && v !== null) {
            node.dataset[name] = String(v);
          }
        }
        break;
      case "attrs":
        for (const [name, v] of Object.entries(value)) {
          if (v !== undefined && v !== null && v !== false) {
            node.setAttribute(name, v === true ? "" : String(v));
          }
        }
        break;
      default:
        // 纵深防御：禁止经通用属性通道误写危险 DOM 属性或内联事件属性。
        if (key.endsWith("HTML") || key === "srcdoc" || key.startsWith("on")) {
          throw new Error(`禁止设置不安全的 DOM 属性：${key}`);
        }
        node[key] = value;
    }
  }
}

export function append(node, children) {
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) {
      continue;
    }
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

export function clear(node) {
  while (node.firstChild) {
    node.firstChild.remove();
  }
  return node;
}

export function replace(node, ...children) {
  clear(node);
  return append(node, children);
}

// 原创线条图标，24×24 视图框，颜色取 currentColor。
const ICONS = {
  lock: ["M7 11V8a5 5 0 0 1 10 0v3", "M5 11h14v10H5z", "M12 15v2"],
  unlock: ["M7 11V8a5 5 0 0 1 9.6-2", "M5 11h14v10H5z"],
  check: ["M5 12.5l4.5 4.5L19 7.5"],
  question: ["M9.2 9a3 3 0 1 1 4.3 2.7c-.9.5-1.5 1.2-1.5 2.3", "M12 18h.01"],
  plug: ["M9 3v5", "M15 3v5", "M6 8h12v3a6 6 0 0 1-12 0z", "M12 17v4"],
  refresh: ["M20 12a8 8 0 1 1-2.3-5.6", "M20 4v5h-5"],
  bag: ["M5 8h14l-1 13H6z", "M9 8V6a3 3 0 0 1 6 0v2"],
  chest: ["M3 10h18v10H3z", "M3 10l2-5h14l2 5", "M10 13h4v3h-4z"],
  list: ["M9 6h11", "M9 12h11", "M9 18h11", "M4 6h.01", "M4 12h.01", "M4 18h.01"],
  shield: ["M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z", "M8.5 12l2.5 2.5 4.5-5"],
  scroll: ["M7 4h11v13a3 3 0 0 1-3 3H6", "M7 4a2 2 0 0 0-2 2v2h2", "M6 20a3 3 0 0 1-3-3h9", "M10 9h5", "M10 13h5"],
  gear: [
    "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
    "M12 2v3", "M12 19v3", "M2 12h3", "M19 12h3",
    "M4.9 4.9l2.1 2.1", "M17 17l2.1 2.1", "M4.9 19.1L7 17", "M17 7l2.1-2.1",
  ],
  up: ["M12 19V5", "M6 11l6-6 6 6"],
  down: ["M12 5v14", "M6 13l6 6 6-6"],
  plus: ["M12 5v14", "M5 12h14"],
  minus: ["M5 12h14"],
  trash: ["M4 7h16", "M9 7V4h6v3", "M6 7l1 13h10l1-13"],
  edit: ["M4 20h4L19 9l-4-4L4 16z", "M13.5 6.5l4 4"],
  eye: ["M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z", "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"],
  folder: ["M3 6h6l2 2h10v11H3z"],
  download: ["M12 4v11", "M7 10l5 5 5-5", "M5 20h14"],
  upload: ["M12 20V9", "M7 14l5-5 5 5", "M5 4h14"],
  warn: ["M12 3l10 18H2z", "M12 10v5", "M12 18h.01"],
  close: ["M6 6l12 12", "M18 6L6 18"],
  mark: ["M6 3h12v18l-6-4-6 4z"],
  search: ["M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16z", "M21 21l-4.35-4.35"],
  chart: ["M4 19V5", "M4 19h16", "M8 15v-4", "M12 15V8", "M16 15v-2"],
  layers: ["M12 3l9 5-9 5-9-5z", "M3 13l9 5 9-5", "M3 17l9 5 9-5"],
  cpu: ["M7 7h10v10H7z", "M10 3v4", "M14 3v4", "M10 17v4", "M14 17v4", "M3 10h4", "M17 10h4", "M3 14h4", "M17 14h4"],
  store: ["M4 9l1-5h14l1 5", "M4 9h16v11H4z", "M9 20v-6h6v6"],
  sparkles: ["M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z"],
  wrench: ["M14.7 6.3a4 4 0 0 0-5.4 5.4L4 17l3 3 5.3-5.3a4 4 0 0 0 5.4-5.4l-2.3 2.3-2.5-2.5z"],
  receipt: ["M6 3h12v18l-3-2-3 2-3-2-3 2z", "M9 8h6", "M9 12h6"],
  home: ["M3 10.5L12 3l9 7.5", "M5 9.5V20h5v-6h4v6h5V9.5"],
};

export function icon(name, extraClass = "") {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("focusable", "false");
  svg.setAttribute("class", `icon ${extraClass}`.trim());
  for (const d of ICONS[name] ?? []) {
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

// 带图标与可读标签的按钮；`label` 同时作为 aria-label（仅图标时）。
export function button(label, handler, options = {}) {
  const { iconName, iconOnly = false, kind = "", disabled = false, title } = options;
  const node = el("button", {
    type: "button",
    class: ["btn", kind && `btn-${kind}`, iconOnly && "btn-icon"],
    disabled,
    title: title ?? (iconOnly ? label : undefined),
    attrs: iconOnly ? { "aria-label": label } : {},
    on: handler ? { click: handler } : {},
  });
  if (iconName) {
    node.append(icon(iconName));
  }
  if (!iconOnly) {
    node.append(el("span", { text: label }));
  }
  return node;
}

export function field(labelText, control, hint) {
  const id = control.id || `f-${Math.random().toString(36).slice(2, 10)}`;
  control.id = id;
  return el(
    "div",
    { class: "field" },
    el("label", { attrs: { for: id }, text: labelText }),
    control,
    hint ? el("p", { class: "hint", text: hint }) : null,
  );
}

export function select(options, value, onChange, attrs = {}) {
  const node = el("select", { attrs, on: onChange ? { change: (e) => onChange(e.target.value) } : {} });
  for (const option of options) {
    const opt = el("option", { value: option.value, text: option.label });
    if (option.value === value) {
      opt.selected = true;
    }
    node.append(opt);
  }
  return node;
}

let dialogSeq = 0;

// 模态确认框（<dialog>）。返回 Promise<boolean>。
export function confirmDialog({ title, body = [], confirmText = "确认", danger = false }) {
  return new Promise((resolve) => {
    const titleId = `dialog-title-${++dialogSeq}`;
    const dialog = el("dialog", { class: "dialog", attrs: { "aria-labelledby": titleId } });
    const finish = (result) => {
      dialog.close();
      dialog.remove();
      resolve(result);
    };
    dialog.addEventListener("cancel", (event) => {
      event.preventDefault();
      finish(false);
    });
    append(dialog, [
      el("h2", { id: titleId, text: title }),
      el("div", { class: "dialog-body" }, ...body.map((line) => (line instanceof Node ? line : el("p", { text: line })))),
      el(
        "div",
        { class: "dialog-actions" },
        button("取消", () => finish(false)),
        button(confirmText, () => finish(true), { kind: danger ? "danger" : "primary" }),
      ),
    ]);
    document.body.append(dialog);
    dialog.showModal();
  });
}

let toastTimer = null;

export function toast(message, kind = "info") {
  const host = document.getElementById("toast");
  if (!host) {
    return;
  }
  host.dataset.kind = kind;
  host.textContent = message;
  host.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    host.hidden = true;
  }, kind === "error" ? 8000 : 4000);
}
