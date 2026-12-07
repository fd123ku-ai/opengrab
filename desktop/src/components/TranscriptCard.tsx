import { useCallback, useEffect, useState } from "react";
import { api } from "../api";
import { S } from "../strings";
import { errText } from "../errors";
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

/** 需要「安装/修复组件」动作的错误码（与 Rust ErrorCode 对应） */
const COMPONENT_ERROR_CODES = new Set(["ASR_MODEL_MISSING", "ASR_ENGINE_BROKEN"]);

function stageText(stage: string | null): string {
  if (!stage) return S.transcript.running;
  return S.transcript.stageNames[stage as keyof typeof S.transcript.stageNames] ?? S.transcript.running;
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
  const { id, onRetry, onInstall } = props;
  const t = useTranscriptTask(id);
  const [copying, setCopying] = useState(false);
  const [copied, setCopied] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const running = t?.state === "pending" || t?.state === "running";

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
    if (!t) return;
    setCopying(true);
    setActionError(null);
    try {
      const text = await api.transcriptReadText(t.id);
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch (e) {
      setActionError(errText(e));
    } finally {
      setCopying(false);
    }
  }, [t]);

  const openFile = useCallback(async (path: string | null) => {
    if (!path) return;
    setActionError(null);
    try {
      await api.openFile(path);
    } catch (e) {
      setActionError(errText(e));
    }
  }, []);

  const revealFile = useCallback(async (path: string | null) => {
    if (!path) return;
    setActionError(null);
    try {
      await api.revealFile(path);
    } catch (e) {
      setActionError(errText(e));
    }
  }, []);

  if (!t) return null;

  const isComponentError = COMPONENT_ERROR_CODES.has(t.errorCode ?? "");

  return (
    <section className="preview transcript-card" aria-label={S.preview.transcriptMode}>
      <div className="preview-card-head">
        <IconText size={15} />
        <span>{S.transcript.start}</span>
      </div>

      {running && (
        <>
          <div className="tc-head">
            <IconSpinner size={16} className="spin" />
            <span>{stageText(t.stage)}</span>
          </div>
          <div className="q-bar-row tc-bar-row">
            <div
              className="progress-track"
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={t.percent != null ? Math.round(t.percent) : undefined}
            >
              <div
                className={`progress-fill ${t.percent == null ? "indeterminate" : ""}`}
                style={t.percent != null ? { width: `${Math.min(100, Math.max(0, t.percent))}%` } : undefined}
              />
            </div>
            {t.percent != null && <span className="q-percent">{`${Math.round(t.percent)}%`}</span>}
          </div>
          {t.downloaded != null && t.total != null && (
            <div className="tc-meta">{`${formatBytes(t.downloaded)} / ${formatBytes(t.total)}`}</div>
          )}
          <div className="tc-actions">
            <button className="ghost" onClick={() => void api.transcriptCancel(t.id).catch((e) => setActionError(errText(e)))}>
              <IconX size={14} />
              {S.transcript.cancel}
            </button>
          </div>
        </>
      )}

      {t.state === "done" && (
        <>
          <div className="tc-head ok-text">
            <IconCheckCircle size={16} />
            <span>{S.transcript.doneTitle}</span>
          </div>
          <div className="tc-source">
            {S.transcript.sourceLabel}
            {t.source === "platform_subtitle" ? S.transcript.sourcePlatform : S.transcript.sourceAsr}
          </div>
          <div className="tc-actions">
            <button className="primary" disabled={copying} onClick={() => void copyAll()}>
              <IconCopy size={14} />
              {copied ? S.transcript.copied : S.transcript.copy}
            </button>
            <button className="ghost" onClick={() => void openFile(t.txtPath)}>
              <IconOpenFile size={14} />
              {S.transcript.openTxt}
            </button>
            <button className="ghost" onClick={() => void revealFile(t.txtPath)}>
              <IconFolder size={14} />
              {S.transcript.openFolder}
            </button>
            {t.srtPath && (
              <button className="ghost" onClick={() => void openFile(t.srtPath)}>
                <IconText size={14} />
                {S.transcript.openSrt}
              </button>
            )}
          </div>
        </>
      )}

      {(t.state === "failed" || t.state === "canceled") && (
        <>
          <div className="tc-head err-text">
            <IconX size={16} />
            <span>{t.state === "canceled" ? S.transcript.stageNames.canceled : S.transcript.stageNames.failed}</span>
          </div>
          {t.state === "failed" && (
            <div className="error-box">
              {t.errorMsg ?? S.transcript.stageNames.failed}
              {t.errorCode ? `（${t.errorCode}）` : ""}
            </div>
          )}
          {isComponentError && <p className="muted small-note">{S.transcript.componentErrorHint}</p>}
          <div className="tc-actions">
            {isComponentError && (
              <button className="primary" onClick={onInstall}>
                {S.transcript.installConfirm}
              </button>
            )}
            <button className="ghost" onClick={onRetry}>
              <IconRefresh size={14} />
              {S.transcript.retry}
            </button>
          </div>
        </>
      )}

      {actionError && <div className="error-box">{actionError}</div>}
    </section>
  );
}
