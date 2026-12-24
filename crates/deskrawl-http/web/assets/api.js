// 本机接口调用：每个请求都带会话令牌；错误统一转成 ApiError。

import { SseParser, backoffDelay, errorFromResponse } from "./logic.js";

const tokenMeta = document.querySelector('meta[name="assistant-token"]');
const TOKEN = tokenMeta ? tokenMeta.getAttribute("content") || "" : "";

const expiredListeners = new Set();

export class ApiError extends Error {
  constructor(info) {
    super(info.message);
    this.info = info;
  }
}

export function onSessionExpired(listener) {
  expiredListeners.add(listener);
}

function expire() {
  for (const listener of expiredListeners) {
    listener();
  }
}

export function hasToken() {
  return TOKEN !== "";
}

async function request(method, path, body) {
  const headers = { "X-Assistant-Token": TOKEN };
  const init = { method, headers, cache: "no-store" };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  let response;
  try {
    response = await fetch(`/api/v1${path}`, init);
  } catch (err) {
    throw new ApiError({
      status: 0,
      code: "network",
      message: "无法连接本机服务，助手可能已经退出。",
      detail: "",
      errors: [],
      sessionExpired: false,
    });
  }
  return response;
}

async function parse(response) {
  const text = await response.text();
  let body = null;
  if (text) {
    try {
      body = JSON.parse(text);
    } catch (err) {
      body = null;
    }
  }
  if (!response.ok) {
    const info = errorFromResponse(response.status, body);
    if (info.sessionExpired) {
      expire();
    }
    throw new ApiError(info);
  }
  return body;
}

export async function get(path) {
  return parse(await request("GET", path));
}

export async function post(path, body = {}) {
  return parse(await request("POST", path, body));
}

// 取文件（规则导出），返回 Blob。
export async function download(path) {
  const response = await request("GET", path);
  if (!response.ok) {
    await parse(response);
  }
  return response.blob();
}

// 订阅 /api/v1/events。EventSource 不能附加令牌请求头，因此用 fetch 读取事件流；
// 断开后按指数退避重连（最长 30 秒）。返回停止函数。
export function subscribe(onEvent, onStatus) {
  let stopped = false;
  let attempt = 0;
  let controller = null;
  let timer = null;

  async function run() {
    controller = new AbortController();
    try {
      const response = await fetch("/api/v1/events", {
        headers: { "X-Assistant-Token": TOKEN, Accept: "text/event-stream" },
        cache: "no-store",
        signal: controller.signal,
      });
      if (!response.ok) {
        await parse(response);
        return;
      }
      attempt = 0;
      onStatus("open");
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      const parser = new SseParser();
      for (;;) {
        const { value, done } = await reader.read();
        if (done) {
          break;
        }
        for (const event of parser.push(value)) {
          let data = null;
          try {
            data = JSON.parse(event.data);
          } catch (err) {
            continue;
          }
          onEvent(event.event, data);
        }
      }
    } catch (err) {
      if (err instanceof ApiError && err.info.sessionExpired) {
        stopped = true;
        return;
      }
    } finally {
      if (!stopped) {
        const delay = backoffDelay(attempt);
        attempt += 1;
        onStatus("retry", delay);
        timer = setTimeout(run, delay);
      }
    }
  }

  run();
  return () => {
    stopped = true;
    clearTimeout(timer);
    if (controller) {
      controller.abort();
    }
  };
}
