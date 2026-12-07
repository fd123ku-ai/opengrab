/**
 * 队列可见性过滤回归测试（Node 内置 test runner，无额外依赖）。
 *
 * 锁定的设计规则（用户 2026-09-30 拍板）：
 * - 队列 = 进行中任务 + 本次运行内完成/失败的终态卡片（回执）；
 * - 已取消即时消失；重启应用后队列从空开始（终态记录只留在历史页）；
 * - 点 X 隐藏（dismissed）不再显示；终态卡片超过上限时最旧的先挤出。
 *
 * 运行：npm run test:unit
 */
import test from "node:test";
import assert from "node:assert/strict";
import { ACTIVE_STATES, MAX_TERMINAL_CARDS, visibleQueueTasks } from "../src/queue-filter.ts";
import type { Task } from "../src/types.ts";

const SESSION_START = 10_000;

function mk(partial: Partial<Task> & Pick<Task, "id" | "state">): Task {
  return {
    url: "https://example.com/v",
    site: "bilibili",
    title: null,
    uploader: null,
    cover: null,
    format_id: null,
    audio_only: false,
    output_dir: null,
    output_path: null,
    progress: 0,
    total_bytes: null,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: 5_000,
    finished_at: null,
    ...partial,
  };
}

function ids(tasks: readonly Task[]): string[] {
  return tasks.map((t) => t.id);
}

test("进行中任务始终显示（不受 sessionStart 影响）", () => {
  const tasks = [
    mk({ id: "p", state: "pending", created_at: 100 }),
    mk({ id: "r", state: "running", created_at: 200 }),
    mk({ id: "pa", state: "paused", created_at: 300 }),
  ];
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(), sessionStart: SESSION_START });
  assert.deepEqual(ids(visible).sort(), ["p", "pa", "r"]);
  for (const t of visible) assert.ok(ACTIVE_STATES.has(t.state));
});

test("已完成/失败仅在本次运行内结束（finished_at >= sessionStart）才保留", () => {
  const tasks = [
    mk({ id: "done-new", state: "done", finished_at: 11_000 }),
    mk({ id: "done-old", state: "done", finished_at: 9_000 }),
    mk({ id: "fail-new", state: "failed", finished_at: 12_000 }),
    mk({ id: "fail-old", state: "failed", finished_at: 8_000 }),
  ];
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(), sessionStart: SESSION_START });
  // 旧终态不跨运行保留：重启后队列干净（记录仍在历史页）
  assert.deepEqual(ids(visible), ["done-new", "fail-new"]);
});

test("已取消任务即时消失，即使刚结束", () => {
  const tasks = [mk({ id: "c", state: "canceled", finished_at: 11_000 })];
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(), sessionStart: SESSION_START });
  assert.equal(visible.length, 0);
});

test("点 X 隐藏（dismissed）的终态卡片不再显示", () => {
  const tasks = [
    mk({ id: "a", state: "done", finished_at: 11_000 }),
    mk({ id: "b", state: "done", finished_at: 12_000 }),
  ];
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(["a"]), sessionStart: SESSION_START });
  assert.deepEqual(ids(visible), ["b"]);
});

test("终态卡片超过上限时最旧的先被挤出，进行中任务不受影响", () => {
  const tasks: Task[] = [
    mk({ id: "active", state: "running", created_at: 20_000 }),
  ];
  for (let i = 0; i < MAX_TERMINAL_CARDS + 5; i++) {
    tasks.push(mk({ id: `t${i}`, state: "done", finished_at: 11_000 + i }));
  }
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(), sessionStart: SESSION_START });
  // 进行中 + 最新 30 条终态
  assert.equal(visible.length, 1 + MAX_TERMINAL_CARDS);
  assert.ok(visible.some((t) => t.id === "active"));
  assert.ok(!visible.some((t) => t.id === "t0")); // 最旧的被挤出
  assert.ok(visible.some((t) => t.id === `t${MAX_TERMINAL_CARDS + 4}`)); // 最新的保留
  // 展示顺序：终态卡按结束时间升序排在列表末尾
  const terminal = visible.filter((t) => t.state === "done");
  assert.deepEqual(ids(terminal), Array.from({ length: MAX_TERMINAL_CARDS }, (_, i) => `t${i + 5}`));
});

test("finished_at 异常缺失时回退 created_at 判断", () => {
  const tasks = [
    // 本次运行内创建并失败但 finished_at 缺失（异常数据）：按创建时间仍应显示
    mk({ id: "fail-fallback", state: "failed", created_at: 11_000, finished_at: null }),
    // 运行前创建的：不显示
    mk({ id: "fail-stale", state: "failed", created_at: 100, finished_at: null }),
  ];
  const visible = visibleQueueTasks(tasks, { dismissedIds: new Set(), sessionStart: SESSION_START });
  assert.deepEqual(ids(visible), ["fail-fallback"]);
});
