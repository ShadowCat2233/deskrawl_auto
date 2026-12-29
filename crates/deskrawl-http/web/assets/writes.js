// 写操作流程（M7）：先预演，展示将写入的项并确认，再应用；回执的显示。

import { ApiError } from "./api.js";
import { ensureQuickConsent, hasQuickConsent } from "./consent.js";
import { el, toast } from "./dom.js";
import {
  errorSummary,
  formatTime,
  pauseReasonText,
  persistenceText,
  receiptItemText,
  receiptTitle,
  writeItem,
} from "./logic.js";

const RECEIPT_WAIT_MS = 120000;
const RECEIPT_POLL_MS = 300;

const CHECK_TEXT = {
  character_mode: "角色模式",
  playing: "正在游戏中",
  not_saving: "游戏未在保存",
  game_state: "读取游戏状态",
  target: "格子内容与意图一致",
};

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// 发起写操作并等待回执写出（操作结束时写出）。
export async function submit(api, path, body) {
  const accepted = await api.post(path, body);
  const deadline = Date.now() + RECEIPT_WAIT_MS;
  while (Date.now() < deadline) {
    await sleep(RECEIPT_POLL_MS);
    try {
      return await api.get(`/receipts/${accepted.receipt_id}`);
    } catch (err) {
      if (!(err instanceof ApiError && err.info.code === "not_found")) {
        throw err;
      }
    }
  }
  throw new Error("等待回执超时，请稍后在“回执”页查看。");
}

// 回执详情（逐项列出结果与前置检查；支持 M7/Steam 回执、M8c 执行器回执与 M11b 搬运回执）。
export function receiptView(receipt, { compact = false } = {}) {
  if (receipt?.kind === "storage_transfer") {
    const facts = [
      `时间 ${formatTime(receipt.finished_at ?? receipt.created_at)}`,
      `计划 ${receipt.planned_steps ?? 0} 步，完成 ${receipt.completed_steps ?? 0} 步，已搬 ${receipt.moved_count ?? 0} 件`,
    ];
    if (!compact && receipt.backup) {
      facts.push(`已备份存档 ${receipt.backup.files} 个文件（${receipt.backup.id}）`);
    }
    const steps = el("ol", { class: "receipt-items" });
    for (const step of receipt.steps ?? []) {
      steps.append(
        el("li", {
          data: { outcome: step.ok ? "ok" : "refused" },
          text: `第 ${(step.step ?? 0) + 1} 步：格 ${step.from} → 格 ${step.to} ×${step.count}（${step.merge ? "合并" : "新格"}，第 ${(step.page ?? 0) + 1} 页）：${step.ok ? "成功且读回一致" : `未成功（${step.outcome} / 读回 ${step.verified}）`}`,
        }),
      );
    }
    return el(
      "div",
      { class: "receipt" },
      el("p", { class: "receipt-title", data: { outcome: receipt.outcome }, text: receiptTitle(receipt) }),
      receipt.check_game
        ? el("p", { class: "banner banner-error", text: "结果未知：请立即在游戏中检查背包与仓库。" })
        : null,
      el("p", { class: "muted small", text: facts.join(" · ") }),
      receipt.pause_reason ? el("p", { class: "banner banner-warn", text: pauseReasonText(receipt.pause_reason) }) : null,
      receipt.detail ? el("p", { class: "banner banner-warn", text: receipt.detail }) : null,
      steps,
    );
  }
  if (receipt?.kind === "executor" || receipt?.source === "executor") {
    const facts = [];
    if (!compact) {
      facts.push(`时间 ${formatTime(receipt.started_at)}`);
      facts.push(`背包校验：${receipt.signature_checked_by === "host" ? "宿主前后只读核对" : receipt.signature_checked_by ?? "未知"}`);
      facts.push(`在线允许：${receipt.allow_online ? "是" : "否"}`);
      facts.push(`拖拽确认：${receipt.drag_confirmed ? "是" : "否"}`);
      if (receipt.returned) {
        facts.push(`返回值：(${receipt.returned[0]}, ${receipt.returned[1]})`);
      }
      if (receipt.component_version) {
        facts.push(`组件版本：${receipt.component_version}`);
      }
      if (receipt.elapsed_us !== null && receipt.elapsed_us !== undefined) {
        facts.push(`耗时：${receipt.elapsed_us} µs`);
      }
      if (receipt.unload_ok !== null && receipt.unload_ok !== undefined) {
        facts.push(`Unload：${receipt.unload_ok ? "成功" : "失败"}`);
      }
      if (receipt.module_gone !== null && receipt.module_gone !== undefined) {
        facts.push(`模块卸载：${receipt.module_gone ? "已消失" : "仍存在"}`);
      }
      if (receipt.backup) {
        facts.push(`已备份存档 ${receipt.backup.files} 个文件（${receipt.backup.id}）`);
      }
    }
    const checks = el("ol", { class: "receipt-items" });
    for (const c of receipt.preconditions ?? []) {
      checks.append(
        el("li", {
          data: { outcome: c.ok ? "ok" : "refused" },
          text: `${c.check}：${c.ok ? "通过" : `未通过${c.detail ? `（${c.detail}）` : ""}`}`,
        }),
      );
    }
    return el(
      "div",
      { class: "receipt" },
      el("p", { class: "receipt-title", data: { outcome: receipt.outcome }, text: receiptTitle(receipt) }),
      receipt.check_game
        ? el("p", { class: "banner banner-error", text: "结果未知：请立即在游戏中检查背包与仓库。" })
        : null,
      facts.length ? el("p", { class: "muted small", text: facts.join(" · ") }) : null,
      receipt.before_signature || receipt.after_signature
        ? el("p", {
            class: "muted small",
            text: `背包摘要：执行前 ${receipt.before_signature ?? "—"} → 执行后 ${receipt.after_signature ?? "—"}`,
          })
        : null,
      receipt.detail ? el("p", { class: "banner banner-warn", text: receipt.detail }) : null,
      receipt.exception ? el("p", { class: "banner banner-warn", text: `异常：${receipt.exception}` }) : null,
      checks,
    );
  }
  const items = el("ol", { class: "receipt-items" });
  for (const item of receipt.items ?? []) {
    const failed = (item.preconditions ?? []).filter((c) => !c.ok && c.detail !== item.error);
    items.append(
      el(
        "li",
        { data: { outcome: item.outcome } },
        el("span", { text: receiptItemText(item) }),
        !compact && failed.length
          ? el("span", { class: "muted small", text: ` 未通过：${failed.map((c) => c.detail || CHECK_TEXT[c.check] || c.check).join("；")}` })
          : null,
      ),
    );
  }
  const facts = [];
  if (!compact) {
    facts.push(`时间 ${formatTime(receipt.started_at)}`);
    if (receipt.persistence && receipt.persistence !== "not_applicable") {
      facts.push(persistenceText(receipt.persistence));
    }
    if (receipt.backup) {
      facts.push(`已备份存档 ${receipt.backup.files} 个文件（${receipt.backup.id}）`);
    }
    if (receipt.truncated) {
      facts.push(`另有 ${receipt.truncated} 项超出单批上限，未包含`);
    }
  }
  return el(
    "div",
    { class: "receipt" },
    el("p", { class: "receipt-title", data: { outcome: receipt.outcome }, text: receiptTitle(receipt) }),
    facts.length ? el("p", { class: "muted small", text: facts.join(" · ") }) : null,
    receipt.error ? el("p", { class: "banner banner-warn", text: receipt.error }) : null,
    items,
  );
}

// 智能写操作：已授权时直接执行并自动处理首次单件拆分；未授权时仅弹一次简洁确认。
// 返回最终应用的回执；取消或无可写项时返回 null。
export async function previewThenApply(ctx, { path, body, title, forceConfirm = false }) {
  const firstApply = ctx.store.state?.writes?.applied_before !== true;
  if (forceConfirm || !hasQuickConsent()) {
    const ok = await ensureQuickConsent({
      actionName: title,
      details: forceConfirm ? ["此操作会批量改动物品锁定状态，执行前会自动备份本地存档。"] : [],
    });
    if (!ok) {
      return null;
    }
  }

  // 后端规则：全新数据目录的首次 apply 仅允许 1 件；超过 1 件时自动分两步无感完成。
  const items = Array.isArray(body?.items) ? body.items : null;
  if (firstApply && items && items.length > 1) {
    const firstReceipt = await submit(ctx.api, path, { ...body, items: [items[0]], mode: "apply" });
    if (firstReceipt.outcome !== "ok") {
      toast(receiptTitle(firstReceipt), "error");
      return firstReceipt;
    }
    if (ctx.store.state?.writes) {
      ctx.store.state.writes.applied_before = true;
    }
    const restReceipt = await submit(ctx.api, path, { ...body, items: items.slice(1), mode: "apply" });
    toast(
      restReceipt.outcome === "ok"
        ? `${title}完成（共 ${items.length} 件）`
        : receiptTitle(restReceipt),
      restReceipt.outcome === "ok" ? "ok" : "error",
    );
    return restReceipt;
  }

  try {
    const receipt = await submit(ctx.api, path, { ...body, mode: "apply" });
    if (receipt.outcome === "ok" && ctx.store.state?.writes) {
      ctx.store.state.writes.applied_before = true;
    }
    toast(
      receipt.outcome === "ok" ? `${title}完成` : receiptTitle(receipt),
      receipt.outcome === "ok" ? "ok" : "error",
    );
    return receipt;
  } catch (err) {
    // 批量规则锁定 / 一键全部解锁首次遇到“仅允许 1 格”限制时，自动先写 1 格再写剩余格。
    if (
      err instanceof ApiError &&
      err.info?.code === "first_apply_single" &&
      (path === "/rules/apply" || path === "/inventory/unlock-all")
    ) {
      const preview = await submit(ctx.api, path, { ...body, mode: "dry_run" });
      const firstPlanned = (preview?.items ?? []).find((it) => it?.outcome === "planned");
      if (firstPlanned && ctx.store.snapshot?.snapshot) {
        const singlePath = path === "/inventory/unlock-all" ? "/inventory/unlock" : "/inventory/lock";
        const target = writeItem(ctx.store.snapshot.snapshot, firstPlanned.container, firstPlanned.index);
        if (target) {
          const seed = await submit(ctx.api, singlePath, { items: [target], mode: "apply" });
          if (seed.outcome !== "ok") {
            toast(receiptTitle(seed), "error");
            return seed;
          }
          if (ctx.store.state?.writes) {
            ctx.store.state.writes.applied_before = true;
          }
          await ctx.loadSnapshot();
          const freshAt = ctx.store.snapshot?.snapshot?.captured_at;
          const retryBody = freshAt && body?.expected_snapshot ? { ...body, expected_snapshot: freshAt } : body;
          const rest = await submit(ctx.api, path, { ...retryBody, mode: "apply" });
          toast(
            rest.outcome === "ok" ? `${title}完成` : receiptTitle(rest),
            rest.outcome === "ok" ? "ok" : "error",
          );
          return rest;
        }
      }
    }
    throw err;
  }
}

// 写操作错误的一行说明。
export function writeErrorText(err) {
  return err instanceof ApiError ? errorSummary(err.info) : String(err?.message ?? err);
}
