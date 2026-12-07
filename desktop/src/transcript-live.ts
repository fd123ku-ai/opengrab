/**
 * 文案任务实时状态 store（v1.1）：
 * 订阅 `transcript://state`（阶段/终态）与 `transcript://progress`（百分比），
 * 页面通过 useSyncExternalStore 消费。状态以事件为准（AGENTS.md：前端不自行推断任务状态）。
 *
 * 实现注意：**每次变化必须换成新对象**（不可变更新，见 transcript-state.ts）。
 * useSyncExternalStore 用 Object.is 比较快照引用，原地修改会让 React 跳过重渲染
 * （2026-10-10 实机 bug：卡片永远停在首帧「提取中…」）。
 * 归约逻辑为纯函数，单测覆盖。
 */
import { listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";
import { isTauri } from "./api";
import { newLiveTranscript, reduceTranscriptEvent, seedFromTask, type LiveTranscript } from "./transcript-state";
import type { TranscriptEvent, TranscriptTask } from "./types";

export type { LiveTranscript } from "./transcript-state";
export { newLiveTranscript, reduceTranscriptEvent, seedFromTask } from "./transcript-state";

const live = new Map<string, LiveTranscript>();
const listeners = new Set<() => void>();

function emitChange(): void {
  for (const fn of listeners) fn();
}

export function applyTranscriptEvent(ev: TranscriptEvent): void {
  reduceTranscriptEvent(live, ev);
  emitChange();
}

/** 入队成功后种子化（事件到达前卡片显示「等待中」，同时带入标题/来源标记） */
export function seedTranscript(id: string, meta?: { title?: string | null; site?: string | null }): void {
  const existing = live.get(id);
  if (!existing) {
    live.set(id, newLiveTranscript(id, meta));
    emitChange();
  } else if (meta && ((meta.title && !existing.title) || (meta.site && !existing.site))) {
    live.set(id, {
      ...existing,
      title: existing.title ?? meta.title ?? null,
      site: existing.site ?? meta.site ?? null,
    });
    emitChange();
  }
}

export function seedTranscriptFromTask(t: TranscriptTask): void {
  seedFromTask(live, t);
  emitChange();
}

export function subscribeTranscript(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** 订阅某文案任务；不存在时返回 null（组件按 null 渲染空态） */
export function useTranscriptTask(id: string | null): LiveTranscript | null {
  return useSyncExternalStore(
    subscribeTranscript,
    () => (id ? live.get(id) ?? null : null),
    () => (id ? live.get(id) ?? null : null),
  );
}

// 事件桥（应用级单例；失败重试策略与 live.ts 一致）
const BRIDGE_MAX_RETRIES = 3;
let bridgeRetries = 0;
let bridgeStarted = false;

export function startTranscriptEventBridge(): void {
  if (!isTauri || bridgeStarted) return;
  bridgeStarted = true;
  const onFail = (): void => {
    if (++bridgeRetries <= BRIDGE_MAX_RETRIES) setTimeout(start, 2000);
  };
  const start = (): void => {
    listen<TranscriptEvent>("transcript://state", (e) => applyTranscriptEvent(e.payload)).catch(onFail);
    listen<TranscriptEvent>("transcript://progress", (e) => applyTranscriptEvent(e.payload)).catch(onFail);
  };
  try {
    start();
  } catch {
    onFail();
  }
}
