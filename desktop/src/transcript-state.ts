/**
 * 文案任务实时状态的纯归约逻辑（v1.1）：
 * 事件 → LiveTranscript、DB 行 → LiveTranscript。无任何运行时依赖，便于 Node 单测。
 * 事件桥与 React 订阅在 transcript-live.ts（有 Tauri/React 依赖）。
 *
 * 关键约束（2026-10-10 实机 bug 修复）：**不可变更新**。
 * `useSyncExternalStore` 依赖 `Object.is` 比较快照引用，原地 Object.assign 会让
 * React 认为「没变化」而跳过重渲染（实机表现为卡片永远停在首帧「提取中…」）。
 * 因此每次归约都必须返回并写回**新对象**；旧对象保持不变。
 */
import type { TaskState, TranscriptEvent, TranscriptTask } from "./types";

export interface LiveTranscript {
  id: string;
  title: string | null;
  site: string | null;
  state: TaskState;
  stage: string | null;
  percent: number | null;
  downloaded: number | null;
  total: number | null;
  source: string | null;
  txtPath: string | null;
  srtPath: string | null;
  errorCode: string | null;
  errorMsg: string | null;
}

/** 空条目工厂 */
export function newLiveTranscript(id: string, meta?: { title?: string | null; site?: string | null }): LiveTranscript {
  return {
    id,
    title: meta?.title ?? null,
    site: meta?.site ?? null,
    state: "pending",
    stage: null,
    percent: null,
    downloaded: null,
    total: null,
    source: null,
    txtPath: null,
    srtPath: null,
    errorCode: null,
    errorMsg: null,
  };
}

/** 把事件应用到 base 的**副本**并返回新对象（不修改 base） */
function applyEvent(base: LiveTranscript, ev: TranscriptEvent): LiveTranscript {
  const next: LiveTranscript = { ...base };
  switch (ev.kind) {
    case "stage":
      next.state = "running";
      next.stage = ev.stage;
      break;
    case "progress":
      next.state = "running";
      next.stage = ev.stage;
      next.percent = ev.percent;
      next.downloaded = ev.downloaded;
      next.total = ev.total;
      break;
    case "state":
      next.state = ev.state;
      next.stage = ev.stage ?? next.stage;
      next.source = ev.source;
      next.txtPath = ev.txt_path;
      next.srtPath = ev.srt_path;
      next.errorCode = ev.error_code;
      next.errorMsg = ev.error_msg;
      if (ev.state === "done") {
        next.percent = 100;
      }
      break;
  }
  return next;
}

/**
 * 归约：把事件应用到 map 中的条目并把**新对象**写回 map，返回新对象。
 * - stage：进入 running（阶段事件本身代表任务在跑）
 * - progress：更新阶段与百分比
 * - state：终态/结果整体覆盖
 */
export function reduceTranscriptEvent(map: Map<string, LiveTranscript>, ev: TranscriptEvent): LiveTranscript {
  const base = map.get(ev.id) ?? newLiveTranscript(ev.id);
  const next = applyEvent(base, ev);
  map.set(ev.id, next);
  return next;
}

/**
 * 从 DB 行同步（界面恢复、以及卡片运行期间的轮询兜底）。
 * - 终态：整体覆盖，done 时百分比归 100；
 * - 运行中：只同步状态/阶段/来源/路径/错误，**不动 percent/downloaded/total**
 *   （进度归事件所有，轮询不得把已显示的百分比清空）。
 */
export function seedFromTask(map: Map<string, LiveTranscript>, t: TranscriptTask): LiveTranscript {
  const prev = map.get(t.id) ?? newLiveTranscript(t.id);
  const next: LiveTranscript = {
    ...prev,
    title: t.title ?? prev.title,
    site: t.site ?? prev.site,
    state: t.state,
    stage: t.stage ?? prev.stage,
    source: t.source ?? prev.source,
    txtPath: t.txt_path ?? prev.txtPath,
    srtPath: t.srt_path ?? prev.srtPath,
    errorCode: t.error_code,
    errorMsg: t.error_msg,
  };
  if (t.state === "done") {
    next.percent = 100;
  }
  map.set(t.id, next);
  return next;
}
