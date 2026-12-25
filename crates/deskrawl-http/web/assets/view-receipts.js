// 回执页（M7）：写操作批次列表与详情。

import { button, el, replace } from "./dom.js";
import { formatTime, receiptTitle } from "./logic.js";
import { receiptView } from "./writes.js";

const PAGE = 20;

export function createReceipts(ctx, root) {
  const { api } = ctx;
  let receipts = [];
  let more = false;
  let selected = null;
  let loading = false;

  const listHost = el("div", { class: "receipt-list-host" });
  const detail = el("aside", { class: "detail", attrs: { "aria-live": "polite", "aria-label": "回执详情" } });
  replace(
    root,
    el(
      "div",
      { class: "toolbar" },
      button("刷新", () => load(false), { iconName: "refresh" }),
      el("p", {
        class: "muted small",
        text: "每次锁定或解锁、执行器批量动作、Steam 上架或撤单都会生成回执，保存在数据目录 logs\\receipts 中，不会自动删除。回执只含 uid 摘要、assetid 与价格，不含内存地址或 Steam 会话。",
      }),
    ),
    el("div", { class: "inventory-layout" }, listHost, detail),
  );

  async function load(append) {
    if (loading) return;
    loading = true;
    try {
      const before = append && receipts.length ? receipts[receipts.length - 1].id : null;
      const query = `?limit=${PAGE}${before ? `&before=${encodeURIComponent(before)}` : ""}`;
      const page = (await api.get(`/receipts${query}`)).receipts;
      receipts = append ? [...receipts, ...page] : page;
      more = page.length === PAGE;
      if (selected) {
        selected = receipts.find((r) => r.id === selected.id) ?? selected;
      }
      render();
    } catch (err) {
      ctx.reportError(err, "读取回执失败：");
    } finally {
      loading = false;
    }
  }

  function render() {
    if (!receipts.length) {
      replace(listHost, el("p", { class: "muted", text: "还没有回执。" }));
    } else {
      const list = el("ul", { class: "receipt-list" });
      for (const receipt of receipts) {
        const isSelected = selected?.id === receipt.id;
        list.append(
          el(
            "li",
            {},
            el(
              "button",
              {
                type: "button",
                class: ["receipt-row", isSelected && "is-selected"],
                data: { outcome: receipt.outcome ?? "corrupt" },
                attrs: { "aria-pressed": isSelected ? "true" : "false" },
                on: {
                  click: () => {
                    selected = receipt;
                    render();
                  },
                },
              },
              el("span", { text: receipt.corrupt ? `回执损坏：${receipt.id}` : receiptTitle(receipt) }),
              el("span", { class: "muted small", text: formatTime(receipt.started_at) || receipt.id }),
            ),
          ),
        );
      }
      replace(
        listHost,
        list,
        more ? button("加载更多", () => load(true), { kind: "ghost" }) : null,
      );
    }
    if (!selected) {
      replace(detail, el("p", { class: "muted", text: "选择一份回执查看详情。" }));
    } else if (selected.corrupt) {
      replace(detail, el("p", { class: "banner banner-warn", text: `回执文件无法解析：${selected.corrupt}` }));
    } else {
      replace(
        detail,
        el("h2", { class: "detail-title", text: `回执 ${selected.id}` }),
        receiptView(selected),
      );
    }
  }

  ctx.onChange((change) => {
    if (change === "receipts" && !root.hidden) {
      load(false);
    }
  });
  render();
  return { show: () => load(false) };
}
