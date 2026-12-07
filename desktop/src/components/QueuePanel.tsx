import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { api, isTauri } from "../api";
import { errText, formatTaskError } from "../errors";
import { normalizeCoverUrl } from "../covers";
import { useLive } from "../live";
import { formatBytes, formatEta, formatDuration, formatSpeed } from "../format";
import { ACTIVE_STATES, QUEUE_TERMINAL_STATES, visibleQueueTasks } from "../queue-filter";
import { SESSION_START, dismissAll, dismissTask, dismissedSnapshot } from "../queue-session";
import {
  IconCheckCircle,
  IconClock,
  IconFolder,
  IconPause,
  IconRefresh,
  IconResume,
  IconSpinner,
  IconTrash,
  IconX,
} from "../icons";
import type { Task } from "../types";

/**
 * 任务队列右栏：固定在下载页右侧、无条件常驻（用户拍板：空态也显示占位）。
 * - sticky 跟随滚动，列表超出可视高度时栏内独立滚动；
 * - 无任务时显示空态占位；
 * - 展示口径（见 queue-filter.ts）：进行中任务 + 本次运行内完成/失败的任务卡片（可隐藏），
 *   已取消即时消失。数据来源不变：1.5s 轮询（list_tasks 全量后自行过滤）+ task:// 事件流
 *   （useLive），操作仍走引擎适配层 IPC。
 */
export function QueuePanel(): React.ReactElement {
  const { t } = useTranslation();
  const [allTasks, setAllTasks] = useState<Task[]>([]);
  const [actionError, setActionError] = useState<unknown>(null);
  // 隐藏集合在 queue-session 模块内变更，用 tick 触发可见列表重算
  const [tick, setTick] = useState(0);

  const refresh = useCallback(async () => {
    try {
      setAllTasks(await api.listTasks(true));
    } catch {
      /* 列表刷新失败不打断页面（保持上一次状态） */
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const tasks = useMemo(
    () => visibleQueueTasks(allTasks, { dismissedIds: dismissedSnapshot(), sessionStart: SESSION_START }),
    [allTasks, tick],
  );

  // 轮询自适应降频：有进行中任务时 1.5s；空闲（含大历史记录）时 4s，
  // 降低空转的 IPC/渲染开销。新任务最迟 4s 出现在右栏。
  const hasActive = tasks.some((item) => ACTIVE_STATES.has(item.state));
  useEffect(() => {
    const timer = setInterval(() => void refresh(), hasActive ? 1500 : 4000);
    return () => clearInterval(timer);
  }, [refresh, hasActive]);

  const hideTask = useCallback((id: string) => {
    dismissTask(id);
    setTick((n) => n + 1);
  }, []);

  const clearAll = useCallback(async () => {
    // 清空 = 取消进行中（复用既有 cancelTask）+ 隐藏全部终态卡片；个别失败要可见
    const actives = tasks.filter((item) => ACTIVE_STATES.has(item.state));
    const results = await Promise.allSettled(actives.map((item) => api.cancelTask(item.id)));
    const fail = results.find((r) => r.status === "rejected");
    setActionError(fail && fail.status === "rejected" ? fail.reason : null);
    dismissAll(tasks.filter((item) => QUEUE_TERMINAL_STATES.has(item.state)).map((item) => item.id));
    setTick((n) => n + 1);
    await refresh();
  }, [tasks, refresh]);

  // 无任务时右栏仍常驻，显示空态占位（用户选择：无条件常驻右栏）
  return (
    <aside className="queue-rail" aria-label={t("queue.panelTitle")}>
      <header className="queue-rail-head">
        <h2>{t("queue.panelTitleWithCount", { count: tasks.length })}</h2>
        <button
          type="button"
          className="ghost"
          disabled={tasks.length === 0}
          onClick={() => void clearAll()}
          title={t("queue.clearAll")}
        >
          <IconTrash size={14} />
          {t("queue.clearAll")}
        </button>
      </header>
      {actionError != null && <div className="error-box">{errText(actionError)}</div>}
      {tasks.length === 0 ? (
        <div className="rail-empty">{t("queue.empty")}</div>
      ) : (
        <div className="q-list">
          {tasks.map((item) => (
            <QueueCard key={item.id} task={item} onChanged={refresh} onError={setActionError} onHide={hideTask} />
          ))}
        </div>
      )}
    </aside>
  );
}

function QueueCard({
  task,
  onChanged,
  onError,
  onHide,
}: {
  task: Task;
  onChanged: () => void;
  onError: (err: unknown) => void;
  onHide: (id: string) => void;
}): React.ReactElement {
  const { t } = useTranslation();
  const live = useLive(task.id, task.state, task.progress);
  const state = isTauri ? live.state : task.state;
  const percent = isTauri && live.percent != null ? live.percent : task.progress;

  const act = async (fn: () => Promise<unknown>): Promise<void> => {
    try {
      await fn();
      onChanged();
    } catch (e) {
      // 操作失败（如状态已变化导致不可暂停/继续）必须可见，不能让按钮「点了没反应」
      onError(e);
    }
  };

  const status = buildStatus(t, state, live.speed, live.eta);
  const errMsg =
    state === "failed"
      ? formatTaskError(
          live.errorCode ?? task.error_code,
          live.errorMsg ?? task.error_msg,
          t("queue.stateNames.failed"),
        )
      : null;
  const outPath = state === "done" ? task.output_path : null;
  const statusTone = state === "failed" ? "err-text" : state === "done" ? "ok-text" : "";
  // 未结束任务点 X = 取消下载；已完成/失败点 X = 仅从队列隐藏（保留历史记录）
  const isDismissable = state === "done" || state === "failed";

  return (
    <article className="qcard">
      <div className="q-thumb">
        {task.cover ? <img src={normalizeCoverUrl(task.cover)} alt="" loading="lazy" referrerPolicy="no-referrer" /> : <div className="thumb-empty" aria-hidden />}
        {task.duration != null && Number.isFinite(task.duration) && (
          <span className="dur">{formatDuration(task.duration)}</span>
        )}
      </div>
      <div className="q-body">
        <div className="q-title" title={task.title ?? task.url}>
          {task.title || task.url}
        </div>

        {state === "running" && live.downloaded != null && live.total != null && (
          <div className="q-size">{`${formatBytes(live.downloaded)} / ${formatBytes(live.total)}`}</div>
        )}

        <div className="q-bar-row">
          <div
            className="progress-track"
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(percent)}
          >
            <div
              className={`progress-fill ${state === "merging" ? "merging" : ""}`}
              style={{ width: `${Math.min(100, Math.max(0, percent))}%` }}
            />
          </div>
          <span className="q-percent">{`${Math.round(Math.min(100, Math.max(0, percent)))}%`}</span>
        </div>

        <div className="q-status-row">
          <span
            className={`q-status ${statusTone}`}
            title={errMsg ?? (state === "failed" ? undefined : status.text)}
          >
            <status.Icon size={13} className={status.spin ? "spin" : ""} />
            <span className="q-status-text">{errMsg ?? status.text}</span>
          </span>
          <div className="q-actions">
            {(state === "running" || state === "pending") && (
              <button type="button" className="icon-btn" title={t("queue.pause")} aria-label={t("queue.pause")} onClick={() => void act(() => api.pauseTask(task.id))}>
                <IconPause size={14} />
              </button>
            )}
            {(state === "paused" || state === "canceled" || state === "failed") && (
              <button type="button" className="icon-btn" title={t("queue.resume")} aria-label={t("queue.resume")} onClick={() => void act(() => api.resumeTask(task.id))}>
                <IconResume size={14} />
              </button>
            )}
            {state === "failed" && (
              <button type="button" className="icon-btn" title={t("queue.retry")} aria-label={t("queue.retry")} onClick={() => void act(() => api.retryTask(task.id))}>
                <IconRefresh size={14} />
              </button>
            )}
            {outPath && (
              <button type="button" className="icon-btn" title={t("history.openFile")} aria-label={t("history.openFile")} onClick={() => void act(() => api.openFile(outPath))}>
                <IconFolder size={14} />
              </button>
            )}
            {isDismissable ? (
              <button type="button" className="icon-btn" title={t("queue.dismiss")} aria-label={t("queue.dismiss")} onClick={() => onHide(task.id)}>
                <IconX size={14} />
              </button>
            ) : (
              <button type="button" className="icon-btn" title={t("queue.cancel")} aria-label={t("queue.cancel")} onClick={() => void act(() => api.cancelTask(task.id))}>
                <IconX size={14} />
              </button>
            )}
          </div>
        </div>
      </div>
    </article>
  );
}

/** 状态行文案与图标（不含失败详情；失败详情由 errMsg 覆盖） */
function buildStatus(
  t: TFunction,
  state: Task["state"] | "merging",
  speed: number | null,
  eta: number | null,
): { Icon: (props: { size?: number; className?: string }) => React.ReactElement; text: string; spin: boolean } {
  switch (state) {
    case "running": {
      const hasSpeed = speed != null && Number.isFinite(speed);
      const hasEta = eta != null && Number.isFinite(eta);
      let text: string;
      if (hasSpeed && hasEta) {
        text = t("queue.statusRunningFull", { speed: formatSpeed(speed), eta: formatEta(eta) });
      } else if (hasSpeed) {
        text = t("queue.statusRunningSpeed", { speed: formatSpeed(speed) });
      } else if (hasEta) {
        text = t("queue.statusRunningEta", { eta: formatEta(eta) });
      } else {
        text = t("queue.statusRunning");
      }
      return { Icon: IconClock, text, spin: false };
    }
    case "merging":
      return { Icon: IconSpinner, text: t("queue.merging"), spin: true };
    case "pending":
      return { Icon: IconSpinner, text: t("queue.pendingEllipsis"), spin: true };
    case "paused":
      return { Icon: IconPause, text: t("queue.stateNames.paused"), spin: false };
    case "done":
      return { Icon: IconCheckCircle, text: t("queue.stateNames.done"), spin: false };
    case "failed":
      return { Icon: IconRefresh, text: t("queue.stateNames.failed"), spin: false };
    case "canceled":
      return { Icon: IconX, text: t("queue.stateNames.canceled"), spin: false };
  }
}
