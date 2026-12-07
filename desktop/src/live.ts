/**
 * 任务实时状态 store：订阅 Tauri 事件（task://progress / task://state），
 * 页面通过 useSyncExternalStore 消费。状态以事件为准（AGENTS.md：前端不自行推断任务状态）。
 *
 * 实现注意：getSnapshot 必须返回稳定引用，因此 LiveTask 对象创建后原地更新（Object.assign），
 * 严禁在 getSnapshot 内新建对象（会导致 React 无限重渲染）。
 */
import { listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";
import { isTauri } from "./api";
import type { SchedulerEvent, TaskState } from "./types";

export interface LiveTask {
  state: TaskState | "merging";
  percent: number | null;
  speed: number | null;
  eta: number | null;
  downloaded: number | null;
  total: number | null;
  errorCode: string | null;
  errorMsg: string | null;
}

const live = new Map<string, LiveTask>();
const listeners = new Set<() => void>();
/** map 中终态条目上限：超过即清理已完成/失败/取消的条目，长会话不无限增长 */
const TERMINAL_STATES = new Set<string>(["done", "failed", "canceled"]);
const MAX_TERMINAL_ENTRIES = 200;

function entry(id: string): LiveTask {
  let e = live.get(id);
  if (!e) {
    e = { state: "pending", percent: null, speed: null, eta: null, downloaded: null, total: null, errorCode: null, errorMsg: null };
    live.set(id, e);
  }
  return e;
}

function emitChange() {
  for (const fn of listeners) fn();
}

function pruneTerminal() {
  let terminal = 0;
  for (const [id, t] of live) {
    if (TERMINAL_STATES.has(t.state) && ++terminal > MAX_TERMINAL_ENTRIES) {
      live.delete(id);
    }
  }
}

function apply(ev: SchedulerEvent) {
  const cur = entry(ev.id);
  switch (ev.kind) {
    case "progress":
      Object.assign(cur, { state: "running", percent: ev.percent, speed: ev.speed, eta: ev.eta, downloaded: ev.downloaded, total: ev.total });
      break;
    case "merging":
      Object.assign(cur, { state: "merging", percent: 100 });
      break;
    case "state":
      Object.assign(cur, { state: ev.state, errorCode: ev.error_code, errorMsg: ev.error_msg });
      break;
  }
  pruneTerminal();
  emitChange();
}

/** 事件桥启动失败后的重试上限（避免无限重试刷日志） */
const BRIDGE_MAX_RETRIES = 3;
let bridgeRetries = 0;
// 应用级单例：StrictMode 开发态会双调用 useEffect，不设防会注册两份监听
let bridgeStarted = false;

export function startEventBridge(): void {
  if (!isTauri || bridgeStarted) return;
  bridgeStarted = true;
  // listen 失败（webview 未就绪等）：延迟重试，队列页在此期间退化为轮询仍可用
  const onFail = (): void => {
    if (++bridgeRetries <= BRIDGE_MAX_RETRIES) setTimeout(start, 2000);
  };
  const start = (): void => {
    listen<SchedulerEvent>("task://progress", (e) => apply(e.payload)).catch(onFail);
    listen<SchedulerEvent>("task://state", (e) => apply(e.payload)).catch(onFail);
  };
  try {
    start();
  } catch {
    onFail();
  }
}

export function subscribeLive(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** 订阅某任务实时状态；无事件时回退到 DB 中的初始状态（回退值种入 map 保证引用稳定） */
export function useLive(id: string, fallbackState: TaskState, fallbackProgress: number): LiveTask {
  if (!live.has(id)) {
    live.set(id, { state: fallbackState, percent: fallbackProgress, speed: null, eta: null, downloaded: null, total: null, errorCode: null, errorMsg: null });
  }
  return useSyncExternalStore(
    subscribeLive,
    () => live.get(id) as LiveTask,
    () => live.get(id) as LiveTask,
  );
}
