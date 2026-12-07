/**
 * 队列面板可见性过滤（纯函数，便于单元测试）：
 * - 进行中（等待/下载/暂停）始终显示；
 * - 已完成/失败在「本次运行内结束」时保留为卡片（回执 + 打开文件/重试入口），重启后清空（记录仍在历史页）；
 * - 已取消即时消失（用户主动行为，不留在队列）；
 * - 用户点 X 隐藏的（dismissed）不再显示；
 * - 终态卡片超过上限时最旧的先挤出，防止长期不清理无限堆积。
 */
import type { Task, TaskState } from "./types";

/** 未结束状态（后端 list_tasks(false) 的口径） */
export const ACTIVE_STATES: ReadonlySet<TaskState> = new Set(["pending", "running", "paused"]);

/** 队列中保留展示的终态（已取消不保留） */
export const QUEUE_TERMINAL_STATES: ReadonlySet<TaskState> = new Set(["done", "failed"]);

/** 终态卡片上限 */
export const MAX_TERMINAL_CARDS = 30;

export interface QueueVisibilityOptions {
  /** 用户已隐藏（点 X）的任务 id */
  dismissedIds: ReadonlySet<string>;
  /** 本次运行起点：只有此后结束的终态任务才保留在队列 */
  sessionStart: number;
}

function endedAt(t: Task): number {
  // finished_at 由后端在 done/failed/canceled 时写入（scheduler.rs）；异常缺失时回退创建时间
  return t.finished_at ?? t.created_at;
}

export function visibleQueueTasks(tasks: readonly Task[], opts: QueueVisibilityOptions): Task[] {
  const active: Task[] = [];
  const terminal: Task[] = [];
  for (const t of tasks) {
    if (opts.dismissedIds.has(t.id)) continue;
    if (ACTIVE_STATES.has(t.state)) {
      active.push(t);
    } else if (QUEUE_TERMINAL_STATES.has(t.state) && endedAt(t) >= opts.sessionStart) {
      terminal.push(t);
    }
  }
  // 终态卡按结束时间升序展示（新的排在列表末尾），超出上限时最旧的先被挤出
  terminal.sort((a, b) => endedAt(a) - endedAt(b));
  return [...active, ...terminal.slice(Math.max(0, terminal.length - MAX_TERMINAL_CARDS))];
}
