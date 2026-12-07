import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { api } from "../api";
import { errText, formatTaskError } from "../errors";
import { formatBytes } from "../format";
import { seedTranscriptFromTask, useTranscriptTask } from "../transcript-live";
import {
  IconCheckCircle,
  IconCopy,
  IconFolder,
  IconOpenFile,
  IconRefresh,
  IconSpinner,
  IconText,
  IconX,
} from "../icons";
import type { TranscriptStage } from "../types";

/** 需要「安装/修复组件」动作的错误码（与 Rust ErrorCode 对应） */
const COMPONENT_ERROR_CODES = new Set(["ASR_MODEL_MISSING", "ASR_ENGINE_BROKEN"]);

const KNOWN_STAGES = new Set<string>([
  "checking_subtitle",
  "downloading_subtitle",
  "downloading_audio",
  "preparing_audio",
  "transcribing",
  "saving",
  "completed",
  "failed",
  "canceled",
]);

function stageText(tr: TFunction, stage: string | null): string {
  if (!stage || !KNOWN_STAGES.has(stage)) return tr("transcript.running");
  return tr(`transcript.stageNames.${stage as TranscriptStage}`);
}

/**
 * 文案提取卡片（v1.1）：
 * - 进行中：阶段文案 + 进度（百分比已知时显示条，否则不定进度动画）+ 取消；
 * - 完成：来源（平台字幕 / 语音识别）+ [复制全文][打开文案][打开文件夹][打开字幕]；
 * - 失败：错误信息（含下一步动作）+ [重新提取]（组件类错误附 [安装组件]）。
 */
export function TranscriptCard(props: {
  id: string;
  onRetry: () => void;
  onInstall: () => void;
}): React.ReactElement | null {
  const { t: tr } = useTranslation();
  const { id, onRetry, onInstall } = props;
  const task = useTranscriptTask(id);
  const [copying, setCopying] = useState(false);
  const [copied, setCopied] = useState(false);
  const [actionError, setActionError] = useState<unknown>(null);
  const running = task?.state === "pending" || task?.state === "running";

  // 轮询兜底（3s）：事件为实时来源；若个别事件丢失或界面刚恢复，
  // 从数据库补齐状态/终态与结果，避免卡片停在旧阶段（2026-10-10 实机 bug）。
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => {
      void api
        .transcriptGet(id)
        .then((row) => {
          if (row) seedTranscriptFromTask(row);
        })
        .catch(() => {
          /* 轮询失败不打断界面，等待下一次事件或轮询 */
        });
    }, 3000);
    return () => clearInterval(timer);
  }, [running, id]);

  const copyAll = useCallback(async () => {
    if (!task) return;
    setCopying(true);
    setActionError(null);
    try {
      const text = await api.transcriptReadText(task.id);
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch (e) {
      setActionError(e);
    } finally {
      setCopying(false);
    }
  }, [task]);

  const openFile = useCallback(async (path: string | null) => {
    if (!path) return;
    setActionError(null);
    try {
      await api.openFile(path);
    } catch (e) {
      setActionError(e);
    }
  }, []);

  const revealFile = useCallback(async (path: string | null) => {
    if (!path) return;
    setActionError(null);
    try {
      await api.revealFile(path);
    } catch (e) {
      setActionError(e);
    }
  }, []);

  if (!task) return null;

  const isComponentError = COMPONENT_ERROR_CODES.has(task.errorCode ?? "");
  const failedMessage = formatTaskError(task.errorCode, task.errorMsg, tr("transcript.stageNames.failed"));
  const failedBoxText = task.errorCode
    ? tr("errors.withCode", { message: failedMessage, code: task.errorCode })
    : failedMessage;

  return (
    <section className="preview transcript-card" aria-label={tr("preview.transcriptMode")}>
      <div className="preview-card-head">
        <IconText size={15} />
        <span>{tr("transcript.start")}</span>
        {task.site === "local" && <span className="tc-badge">{tr("transcript.localBadge")}</span>}
        {task.title && (
          <span className="tc-title" title={task.title}>
            {task.title}
          </span>
        )}
      </div>

      {running && (
        <>
          <div className="tc-head">
            <IconSpinner size={16} className="spin" />
            <span>{stageText(tr, task.stage)}</span>
          </div>
          <div className="q-bar-row tc-bar-row">
            <div
              className="progress-track"
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={task.percent != null ? Math.round(task.percent) : undefined}
            >
              <div
                className={`progress-fill ${task.percent == null ? "indeterminate" : ""}`}
                style={task.percent != null ? { width: `${Math.min(100, Math.max(0, task.percent))}%` } : undefined}
              />
            </div>
            {task.percent != null && <span className="q-percent">{`${Math.round(task.percent)}%`}</span>}
          </div>
          {task.downloaded != null && task.total != null && (
            <div className="tc-meta">{`${formatBytes(task.downloaded)} / ${formatBytes(task.total)}`}</div>
          )}
          <div className="tc-actions">
            <button className="ghost" onClick={() => void api.transcriptCancel(task.id).catch((e) => setActionError(e))}>
              <IconX size={14} />
              {tr("transcript.cancel")}
            </button>
          </div>
        </>
      )}

      {task.state === "done" && (
        <>
          <div className="tc-head ok-text">
            <IconCheckCircle size={16} />
            <span>{tr("transcript.doneTitle")}</span>
          </div>
          <div className="tc-source">
            {tr("transcript.sourceLabel")}
            {task.source === "platform_subtitle" ? tr("transcript.sourcePlatform") : tr("transcript.sourceAsr")}
          </div>
          <div className="tc-actions">
            <button className="primary" disabled={copying} onClick={() => void copyAll()}>
              <IconCopy size={14} />
              {copied ? tr("transcript.copied") : tr("transcript.copy")}
            </button>
            <button className="ghost" onClick={() => void openFile(task.txtPath)}>
              <IconOpenFile size={14} />
              {tr("transcript.openTxt")}
            </button>
            <button className="ghost" onClick={() => void revealFile(task.txtPath)}>
              <IconFolder size={14} />
              {tr("transcript.openFolder")}
            </button>
            {task.srtPath && (
              <button className="ghost" onClick={() => void openFile(task.srtPath)}>
                <IconText size={14} />
                {tr("transcript.openSrt")}
              </button>
            )}
          </div>
        </>
      )}

      {(task.state === "failed" || task.state === "canceled") && (
        <>
          <div className="tc-head err-text">
            <IconX size={16} />
            <span>{task.state === "canceled" ? tr("transcript.stageNames.canceled") : tr("transcript.stageNames.failed")}</span>
          </div>
          {task.state === "failed" && <div className="error-box">{failedBoxText}</div>}
          {isComponentError && <p className="muted small-note">{tr("transcript.componentErrorHint")}</p>}
          <div className="tc-actions">
            {isComponentError && (
              <button className="primary" onClick={onInstall}>
                {tr("transcript.installConfirm")}
              </button>
            )}
            <button className="ghost" onClick={onRetry}>
              <IconRefresh size={14} />
              {tr("transcript.retry")}
            </button>
          </div>
        </>
      )}

      {actionError != null && <div className="error-box">{errText(actionError)}</div>}
    </section>
  );
}
