import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api";
import { S } from "../strings";
import { errText } from "../errors";
import { normalizeCoverUrl } from "../covers";
import { formatBytes, formatDuration } from "../format";
import { IconBolt, IconClock, IconDb, IconLink, IconMusic, IconPaste, IconText } from "../icons";
import { QueuePanel } from "../components/QueuePanel";
import { TranscriptCard } from "../components/TranscriptCard";
import { seedTranscript, seedTranscriptFromTask } from "../transcript-live";
import type { AsrStatus, NewTranscriptInput, ProbeResult, VideoFormat } from "../types";

/** 默认直接展示的常用清晰度档位；其余收进「更多清晰度」折叠区 */
const PREFERRED_HEIGHTS = [1080, 720, 480];

/** 首页动作模式：下载视频 / 仅音频 / 提取文案（互斥） */
export type HomeMode = "video" | "audio" | "transcript";

export function HomePage(): React.ReactElement {
  const [input, setInput] = useState("");
  const [probing, setProbing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<ProbeResult | null>(null);
  const [chosenFormat, setChosenFormat] = useState<string | null>(null);
  const [mode, setMode] = useState<HomeMode>("video");
  const [queued, setQueued] = useState(false);
  // 入队请求进行中：createTask 往返期间按钮仍可见，必须挡住双击重复入队
  const [creating, setCreating] = useState(false);
  const creatingRef = useRef(false);
  const [clipboardHint, setClipboardHint] = useState(false);
  const lastChecked = useRef("");
  // 解析请求序号：并发请求时只采纳最后一次的结果，防止慢的旧响应覆盖新预览
  const probeSeq = useRef(0);
  // 剪贴板检测用 ref 读取最新输入，监听器只挂载一次（避免每次击键重挂）
  const inputRef = useRef("");
  inputRef.current = input;

  // —— 提取文案（v1.1） ——
  const [transcriptId, setTranscriptId] = useState<string | null>(null);
  const [transcriptBusy, setTranscriptBusy] = useState(false);
  // 待安装组件后继续的入队参数（弹窗确认后使用）
  const [pendingInstall, setPendingInstall] = useState<NewTranscriptInput | null>(null);
  const [installInfo, setInstallInfo] = useState<AsrStatus | null>(null);
  const [installing, setInstalling] = useState(false);

  // 应用重启后恢复「最近一次提取」卡片（含结果与来源）
  useEffect(() => {
    void api
      .transcriptListRecent(1)
      .then((rows) => {
        const t = rows[0];
        if (t) {
          seedTranscriptFromTask(t);
          setTranscriptId(t.id);
        }
      })
      .catch(() => {
        /* 恢复失败不影响主流程 */
      });
  }, []);

  // F-01：剪贴板检测——窗口聚焦时发现视频链接则提示；可在设置中关闭（clipboard_detect=0）
  useEffect(() => {
    const onFocus = (): void => {
      navigator.clipboard
        .readText()
        .then((text) => {
          if (!text || text === lastChecked.current) return;
          if (/https?:\/\/[^\s]+/.test(text) && !inputRef.current.trim()) {
            lastChecked.current = text;
            setClipboardHint(true);
          }
        })
        .catch(() => {}); // 无剪贴板权限时静默忽略
    };
    const attach = (): void => window.addEventListener("focus", onFocus);
    // 设置读取失败时保持默认开启（与未配置过的行为一致）
    void api.getSettings()
      .then((rows) => { if (rows.find(([k]) => k === "clipboard_detect")?.[1] !== "0") attach(); })
      .catch(attach);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  const doProbe = useCallback(
    async (text: string) => {
      const trimmed = text.trim();
      if (!trimmed) return;
      const seq = ++probeSeq.current;
      setProbing(true);
      setError(null);
      setPreview(null);
      setQueued(false);
      try {
        const r = await api.probeUrl(trimmed);
        if (seq !== probeSeq.current) return; // 已有更新的请求发出，丢弃旧结果
        setPreview(r);
        setChosenFormat(null);
      } catch (e) {
        if (seq !== probeSeq.current) return;
        setError(errText(e));
      } finally {
        if (seq === probeSeq.current) setProbing(false);
      }
    },
    [],
  );

  const doDownload = useCallback(async () => {
    if (!preview || creatingRef.current) return;
    creatingRef.current = true;
    setCreating(true);
    try {
      await api.createTask({
        url: preview.url,
        site: preview.site,
        title: preview.info.title || null,
        uploader: preview.info.uploader ?? null,
        cover: preview.info.thumbnail ?? null,
        format_id: mode === "audio" ? null : chosenFormat,
        audio_only: mode === "audio",
        output_dir: null,
      });
      setQueued(true);
      setClipboardHint(false);
    } catch (e) {
      setError(errText(e));
    } finally {
      creatingRef.current = false;
      setCreating(false);
    }
  }, [preview, chosenFormat, mode]);

  /** 创建文案任务（组件已就绪时直接入队） */
  const createTranscript = useCallback(async (input: NewTranscriptInput) => {
    const id = await api.transcriptCreate(input);
    seedTranscript(id);
    setTranscriptId(id);
  }, []);

  /**
   * 点击「提取文案」：先检查本地识别组件；缺失时弹窗确认安装（明确告知体积，
   * 不静默下载几百 MB 模型），安装完成后继续创建任务。
   */
  const startTranscript = useCallback(
    async (input: NewTranscriptInput) => {
      if (transcriptBusy) return;
      setTranscriptBusy(true);
      setError(null);
      try {
        const status = await api.transcriptComponentStatus();
        if (status.install_required) {
          setInstallInfo(status);
          setPendingInstall(input);
          return;
        }
        await createTranscript(input);
      } catch (e) {
        setError(errText(e));
      } finally {
        setTranscriptBusy(false);
      }
    },
    [transcriptBusy, createTranscript],
  );

  const confirmInstall = useCallback(async () => {
    const input = pendingInstall;
    if (!input || installing) return;
    setInstalling(true);
    setError(null);
    try {
      await api.transcriptInstallComponents();
      setInstallInfo(null);
      setPendingInstall(null);
      await createTranscript(input);
    } catch (e) {
      setError(`${S.transcript.installFailed}：${errText(e)}`);
    } finally {
      setInstalling(false);
    }
  }, [pendingInstall, installing, createTranscript]);

  const transcriptInput = useCallback(
    (r: ProbeResult): NewTranscriptInput => ({
      url: r.url,
      site: r.site,
      title: r.info.title || null,
      uploader: r.info.uploader ?? null,
      duration: r.info.duration ?? null,
    }),
    [],
  );

  /** 「粘贴链接」按钮：读剪贴板填入输入框；内容是链接时直接解析 */
  const pasteFromClipboard = useCallback(async () => {
    let text = "";
    try {
      text = (await navigator.clipboard.readText()).trim();
    } catch {
      return; // 无剪贴板权限时静默忽略（与 F-01 检测同策略）
    }
    if (!text) return;
    lastChecked.current = text;
    setInput(text);
    setClipboardHint(false);
    if (/https?:\/\/[^\s]+/.test(text)) void doProbe(text);
  }, [doProbe]);

  /** 格式区与「仅音频」勾选语义等价：模式互斥，仅音频时 video format 不参与 */
  const pickVideo = useCallback((id: string | null) => {
    setChosenFormat(id);
    setMode("video");
  }, []);

  return (
    <div className="home-shell">
      <div className="page home-page home-main">
        <header className="home-head">
          <h1>{S.home.title}</h1>
          <p className="sub">{S.home.subtitle}</p>
        </header>

        <div className="url-row">
          <div className="url-field">
            <IconLink size={16} />
            <input
              aria-label={S.home.placeholder}
              placeholder={S.home.placeholder}
              value={input}
              onChange={(e) => { setInput(e.target.value); setClipboardHint(false); }}
              onKeyDown={(e) => { if (e.key === "Enter" && !probing) void doProbe(input); }}
              autoFocus
            />
            <button type="button" className="paste-btn" onClick={() => void pasteFromClipboard()}>
              <IconPaste size={15} />
              {S.home.pasteLink}
            </button>
          </div>
          <button type="button" className="primary probe-btn" disabled={probing || !input.trim()} onClick={() => void doProbe(input)}>
            <IconBolt size={15} />
            {probing ? S.home.probing : S.home.probe}
          </button>
        </div>

        {clipboardHint && (
          <div className="hint-row">
            <span>{S.home.clipboardHint}</span>
            <button onClick={() => { const t = lastChecked.current; setInput(t); void doProbe(t); setClipboardHint(false); }}>
              {S.home.probe}
            </button>
          </div>
        )}

        {error && <div className="error-box">{error}</div>}
        {queued && <div className="ok-box">{S.home.queuedBanner}</div>}

        {preview && (
          // key 随预览 URL 变化强制重挂载：上一次播放列表的勾选/已入队/折叠状态不得残留到下一次解析
          <PreviewCard
            key={preview.url}
            result={preview}
            formats={computeDisplayFormats(preview.info.formats)}
            chosenFormat={chosenFormat}
            onChoose={pickVideo}
            mode={mode}
            onMode={setMode}
            onDownload={() => void doDownload()}
            onTranscript={() => void startTranscript(transcriptInput(preview))}
            transcriptBusy={transcriptBusy}
            queued={queued}
            creating={creating}
          />
        )}

        {transcriptId && (
          <TranscriptCard
            id={transcriptId}
            onRetry={() => {
              // 用最近一次提交的预览参数重试；预览已被替换时以当前预览为准
              const input = preview ? transcriptInput(preview) : null;
              if (input) void startTranscript(input);
            }}
            onInstall={() => {
              const input = preview ? transcriptInput(preview) : null;
              if (input) {
                setPendingInstall(input);
                setInstallInfo({ whisper_ok: false, whisper_version: null, model_key: "", model_ok: false, model_size_bytes: 0, model_path: "", install_required: true });
              }
            }}
          />
        )}
      </div>

      {/* 任务队列右栏：无条件常驻（用户拍板） */}
      <QueuePanel />

      {pendingInstall && (
        <InstallModal
          size={installInfo?.model_size_bytes ?? 0}
          busy={installing}
          onConfirm={() => void confirmInstall()}
          onCancel={() => { if (!installing) { setPendingInstall(null); setInstallInfo(null); } }}
        />
      )}
    </div>
  );
}

/** 首次使用语音识别的安装确认弹窗：明确告知需要安装额外组件（不静默下载） */
function InstallModal(props: {
  size: number;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}): React.ReactElement {
  const { size, busy, onConfirm, onCancel } = props;
  const sizeText = size > 0 ? formatBytes(size) : "约 550 MB";
  return (
    <div className="modal-mask" role="dialog" aria-modal="true" aria-label={S.transcript.installTitle}>
      <div className="modal">
        <h2>{S.transcript.installTitle}</h2>
        <p>{S.transcript.installBody.replace("{size}", sizeText)}</p>
        {busy && <p className="muted">{S.transcript.installing}</p>}
        <div className="modal-actions">
          <button className="ghost" disabled={busy} onClick={onCancel}>{S.transcript.installCancel}</button>
          <button className="primary" disabled={busy} onClick={onConfirm}>
            {busy ? S.transcript.installing : S.transcript.installConfirm}
          </button>
        </div>
      </div>
    </div>
  );
}

function computeDisplayFormats(formats: VideoFormat[]): VideoFormat[] {
  // 同一展示签名（清晰度 + 容器 + 体积）只保留一条：抖音等站点会返回多条参数不同、
  // 但界面完全无法区分的同清晰度流，重复行纯属噪音。选择时仍传真实 format_id。
  const byKey = new Map<string, VideoFormat>();
  for (const f of formats) {
    if (f.vcodec ? f.vcodec.startsWith("none") : false) continue;
    const key = `${f.height ?? f.format_id}|${f.ext}|${f.filesize_approx ?? f.filesize ?? ""}`;
    if (!byKey.has(key)) byKey.set(key, f);
  }
  return [...byKey.values()].sort((a, b) => (b.height ?? 0) - (a.height ?? 0));
}

/** 清晰度角标文案：2160p 及以上显示 4K，其余显示「高度P」 */
function heightBadge(height: number): string {
  return height >= 2160 ? "4K" : `${height}P`;
}

function PreviewCard(props: {
  result: ProbeResult;
  formats: VideoFormat[];
  chosenFormat: string | null;
  onChoose: (id: string | null) => void;
  mode: HomeMode;
  onMode: (m: HomeMode) => void;
  onDownload: () => void;
  onTranscript: () => void;
  transcriptBusy: boolean;
  queued: boolean;
  creating: boolean;
}): React.ReactElement {
  const { result, formats, chosenFormat, onChoose, mode, onMode, onDownload, onTranscript, transcriptBusy, queued, creating } = props;
  const info = result.info;
  const [selectedEntries, setSelectedEntries] = useState<Set<string>>(new Set());
  const [queuedCount, setQueuedCount] = useState<number | null>(null);
  const [entryError, setEntryError] = useState<string | null>(null);
  const [showMore, setShowMore] = useState(false);
  // 批量入队进行中：ref 同步挡住双击（state 在同一帧内可能未刷新）
  const batchBusyRef = useRef(false);
  const [batchCreating, setBatchCreating] = useState(false);
  const entries = info.is_playlist ? info.entries : [];
  const isPlaylist = entries.length > 0;
  // 播放列表不提供「仅音频 / 提取文案」（保持既有行为）；状态归位避免界面与实际下载参数不一致
  const effectiveMode: HomeMode = isPlaylist ? "video" : mode;
  // 概览信息：最高清晰度格式的体积 / 角标（拿不到就整体省略，不猜数字）
  const topFormat = formats[0] ?? null;
  const topSize = topFormat?.filesize_approx ?? null;
  const topBadge = topFormat?.height != null ? heightBadge(topFormat.height) : null;
  const uploaderName = info.uploader ?? S.siteNames[result.site] ?? result.site;

  // 常用档（1080P/720P/480P）直接展示，其余收进折叠区；常用档不足时从其余格式按清晰度补足，
  // 避免「只有 4K/2K」这类视频把唯一选项藏进折叠区
  const isPreferred = (f: VideoFormat): boolean => f.height != null && PREFERRED_HEIGHTS.includes(f.height);
  const preferred = formats.filter(isPreferred);
  const rest = formats.filter((f) => !isPreferred(f));
  const promoteCount = Math.max(0, 3 - preferred.length);
  const promoted = rest.slice(0, promoteCount);
  const more = rest.slice(promoteCount);
  const primaryFormats = [...preferred, ...promoted].sort((a, b) => (b.height ?? 0) - (a.height ?? 0));

  const downloadEntries = async (): Promise<void> => {
    if (batchBusyRef.current) return;
    batchBusyRef.current = true;
    setBatchCreating(true);
    try {
      const targets = entries.filter((e) => selectedEntries.has(entryKey(e)));
      let ok = 0;
      let lastErr: unknown = null;
      for (const e of targets) {
        try {
          await api.createTask({
            url: e.webpage_url ?? e.url ?? "",
            site: result.site,
            title: e.title || null,
            uploader: e.uploader ?? info.uploader ?? null,
            cover: e.thumbnail ?? null,
            format_id: effectiveMode === "audio" ? null : chosenFormat,
            audio_only: effectiveMode === "audio",
            output_dir: null,
          });
          ok++;
        } catch (err) {
          lastErr = err; // 单条失败不中断剩余条目：前几条已入队的事实要如实汇报
        }
      }
      setQueuedCount(ok);
      setEntryError(lastErr != null ? S.preview.partialFail.replace("{ok}", String(ok)).replace("{fail}", String(targets.length - ok)).replace("{msg}", errText(lastErr)) : null);
    } finally {
      batchBusyRef.current = false;
      setBatchCreating(false);
    }
  };

  const fmtRadio = (f: VideoFormat): React.ReactElement => (
    <label key={f.format_id} className={`opt ${effectiveMode !== "audio" && chosenFormat === f.format_id ? "active" : ""}`}>
      <input
        type="radio"
        name="fmt-video"
        checked={effectiveMode !== "audio" && chosenFormat === f.format_id}
        onChange={() => onChoose(f.format_id)}
      />
      <span className="opt-label">{f.height ? `${f.height}P` : f.format_id}</span>
      <span className="opt-meta">
        {f.ext.toUpperCase()}
        {f.filesize_approx ? ` / ${formatBytes(f.filesize_approx)}` : ""}
      </span>
    </label>
  );

  return (
    <section className="preview">
      <div className="preview-card-head">
        <IconLink size={15} />
        <span>{S.preview.cardTitle}</span>
      </div>

      <div className="preview-head">
        <div className="cover-wrap">
          {info.thumbnail ? <img src={normalizeCoverUrl(info.thumbnail)} alt="" className="cover" referrerPolicy="no-referrer" /> : <div className="cover thumb-empty" aria-hidden />}
          {info.duration != null && Number.isFinite(info.duration) && (
            <span className="dur">{formatDuration(info.duration)}</span>
          )}
        </div>
        <div className="preview-meta">
          <h2 title={info.title}>{info.title}</h2>
          <div className="uploader-row">
            <span className="avatar" aria-hidden>{Array.from(uploaderName)[0] ?? "?"}</span>
            <span className="uploader-name">{uploaderName}</span>
          </div>
          <div className="preview-stats">
            {info.duration != null && Number.isFinite(info.duration) && (
              <span className="stat"><IconClock size={13} />{formatDuration(info.duration)}</span>
            )}
            {topSize != null && (
              <span className="stat"><IconDb size={13} />{formatBytes(topSize)}</span>
            )}
            {topBadge && <span className="quality-badge">{topBadge}</span>}
          </div>
          {result.shortLinkExpanded && <p className="muted small-note">{S.home.shortLinkExpanded.replace("{url}", result.url)}</p>}
          {info.is_playlist && <p className="warn small-note">{S.preview.playlistHint}</p>}
        </div>
      </div>

      {/* 视频 / 仅音频 / 提取文案模式切换（互斥，不同时展开多套选择器）；播放列表保持既有行为 */}
      {!isPlaylist && (
        <div className="fmt-head">
          <div className="mode-switch" role="group" aria-label={S.preview.modeLabel}>
            <button
              type="button"
              className={`mode-btn ${effectiveMode === "video" ? "active" : ""}`}
              aria-pressed={effectiveMode === "video"}
              onClick={() => onMode("video")}
            >
              {S.preview.videoMode}
            </button>
            <button
              type="button"
              className={`mode-btn ${effectiveMode === "audio" ? "active" : ""}`}
              aria-pressed={effectiveMode === "audio"}
              onClick={() => onMode("audio")}
            >
              {S.preview.audioOnlyOption}
            </button>
            <button
              type="button"
              className={`mode-btn ${effectiveMode === "transcript" ? "active" : ""}`}
              aria-pressed={effectiveMode === "transcript"}
              onClick={() => onMode("transcript")}
            >
              {S.preview.transcriptMode}
            </button>
          </div>
        </div>
      )}

      {effectiveMode === "transcript" && !isPlaylist ? (
        <div className="fmt-area">
          <div className="opt active audio-tile transcript-tile" role="status">
            <IconText size={14} />
            <span className="opt-label">{S.preview.transcriptMode}</span>
            <span className="opt-meta">{S.preview.transcriptHint}</span>
          </div>
        </div>
      ) : effectiveMode === "audio" && !isPlaylist ? (
        /* 仅音频模式：展示音频选项（当前引擎能力为提取音轨转 MP3/M4A） */
        <div className="fmt-area">
          <div className="opt active audio-tile" role="status">
            <IconMusic size={14} />
            <span className="opt-label">{S.preview.audioOnlyOption}</span>
            <span className="opt-meta">{S.preview.audioOnlyMeta}</span>
          </div>
        </div>
      ) : (
        <div className="fmt-area">
          <div className="fmt-scroll">
            <div className="fmt-opts" role="radiogroup" aria-label={S.preview.modeLabel}>
              <label className={`opt ${effectiveMode !== "audio" && chosenFormat === null ? "active" : ""}`}>
                <input
                  type="radio"
                  name="fmt-video"
                  checked={effectiveMode !== "audio" && chosenFormat === null}
                  onChange={() => onChoose(null)}
                />
                <span className="opt-label">{S.home.bestQuality}</span>
                <span className="opt-meta">{topFormat?.ext ? topFormat.ext.toUpperCase() : ""}</span>
              </label>
              {primaryFormats.map(fmtRadio)}
            </div>
            {showMore && more.length > 0 && (
              <div className="fmt-opts" role="radiogroup" aria-label={S.preview.moreFormats.replace("{n}", String(more.length))}>
                {more.map(fmtRadio)}
              </div>
            )}
          </div>
          {more.length > 0 && (
            <button type="button" className="more-btn" aria-expanded={showMore} onClick={() => setShowMore((v) => !v)}>
              {showMore
                ? S.preview.fewerFormats
                : S.preview.moreFormats.replace("{n}", String(more.length))}
            </button>
          )}
        </div>
      )}

      {isPlaylist && (
        <>
          <h3 className="entry-head">{S.preview.entryCount.replace("{n}", String(entries.length))}</h3>
          <div className="entry-list">
            {entries.map((e, i) => {
              const key = entryKey(e);
              return (
                <label className="entry-item" key={key}>
                  <input
                    type="checkbox"
                    checked={selectedEntries.has(key)}
                    onChange={(ev) => {
                      const next = new Set(selectedEntries);
                      if (ev.target.checked) next.add(key);
                      else next.delete(key);
                      setSelectedEntries(next);
                    }}
                  />
                  <span>{e.title || key}</span>
                  <span className="muted">#{i + 1}</span>
                </label>
              );
            })}
          </div>
        </>
      )}

      {/* 下载 / 提取文案操作区：格式列表限高滚动后，按钮位置稳定，不随格式数量下移 */}
      <div className="dl-row">
        {isPlaylist ? (
          <button
            className="primary big dl-btn"
            disabled={selectedEntries.size === 0 || queuedCount != null || batchCreating}
            onClick={() => void downloadEntries()}
          >
            {queuedCount != null
              ? S.preview.addedN.replace("{n}", String(queuedCount))
              : S.preview.downloadSelected.replace("{n}", String(selectedEntries.size))}
          </button>
        ) : effectiveMode === "transcript" ? (
          <button className="primary big dl-btn" disabled={transcriptBusy} onClick={onTranscript}>
            <IconText size={15} />
            {transcriptBusy ? S.transcript.starting : S.transcript.start}
          </button>
        ) : (
          <button className="primary big dl-btn" disabled={queued || creating} onClick={onDownload}>
            {queued ? S.home.queuedDone : S.home.downloadNow}
          </button>
        )}
        {entryError && <div className="error-box">{entryError}</div>}
      </div>
    </section>
  );
}

function entryKey(e: VideoInfoLike): string {
  return e.webpage_url ?? e.url ?? e.id;
}

interface VideoInfoLike {
  id: string;
  title: string;
  uploader: string | null;
  thumbnail: string | null;
  webpage_url: string | null;
  url: string | null;
}
