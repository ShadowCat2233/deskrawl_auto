"use strict";

(function () {
  const tokenMeta = document.querySelector('meta[name="assistant-token"]');
  const token = tokenMeta ? tokenMeta.getAttribute("content") : "";
  const statusEl = document.getElementById("status");

  function show(state, text) {
    if (!statusEl) {
      return;
    }
    statusEl.dataset.state = state;
    statusEl.textContent = text;
  }

  async function checkService() {
    if (!token) {
      show("error", "页面缺少会话令牌，请重新打开助手页面。");
      return;
    }
    try {
      const response = await fetch("/api/v1/ping", {
        method: "GET",
        cache: "no-store",
        headers: { "X-Assistant-Token": token },
      });
      if (!response.ok) {
        show("error", "本机服务响应异常（HTTP " + response.status + "）。");
        return;
      }
      const info = await response.json();
      if (info.app !== "deskrawl_auto") {
        show("error", "端口被其他程序占用。");
        return;
      }
      show("ok", "本机服务运行正常（版本 " + info.version + "，进程 " + info.pid + "）。");
    } catch (err) {
      show("error", "无法连接本机服务。");
    }
  }

  document.addEventListener("DOMContentLoaded", checkService);
})();
