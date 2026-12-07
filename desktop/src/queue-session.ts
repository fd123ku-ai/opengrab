/**
 * 队列面板的会话级状态（模块单例，仿 live.ts）：
 * - SESSION_START：本次运行起点（模块加载 ≈ 应用启动）。重启应用后归零，
 *   终态任务卡片不跨运行保留，队列从空开始（完成/失败记录仍留在历史页）；
 * - dismissed：用户点 X 隐藏的终态任务 id。仅影响队列展示，不删除历史记录。
 * 页面切换（组件卸载再挂载）不丢失。
 */

const dismissed = new Set<string>();

/** 本次运行起点（毫秒时间戳） */
export const SESSION_START = Date.now();

/** 点 X 隐藏单个终态任务 */
export function dismissTask(id: string): void {
  dismissed.add(id);
}

/** 批量隐藏（「清空列表」用） */
export function dismissAll(ids: readonly string[]): void {
  for (const id of ids) dismissed.add(id);
}

/** 供纯函数过滤使用的快照（副本，避免外部直接改内部集合） */
export function dismissedSnapshot(): ReadonlySet<string> {
  return new Set(dismissed);
}
