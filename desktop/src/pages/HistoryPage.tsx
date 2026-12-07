import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { S } from "../strings";
import { errText } from "../errors";
import { normalizeCoverUrl } from "../covers";
import { formatBytes, formatDuration } from "../format";
import { IconFolder, IconOpenFile, IconRefresh, IconSearch, IconTrash } from "../icons";
import type { Task } from "../types";

/** 文件类型筛选 */
type TypeFilter = "all" | "video" | "audio";
/** 排序方式 */
type SortKey = "recent" | "oldest" | "title";

export function HistoryPage(): React.ReactElement {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [keyword, setKeyword] = useState("");
  const [typeFilter, setTypeFilter] = useState<TypeFilter>("all");
  const [sortKey, setSortKey] = useState<SortKey>("recent");

  const refresh = useCallback(async () => {
    try {
      const all = await api.listTasks(true);
      setTasks(all.filter((t) => ["done", "failed", "canceled"].includes(t.state)));
    } catch {
      /* 保持上一次状态 */
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const redownload = useCallback(
    async (t: Task) => {
      // 重新下载：复用原 URL 与格式，重新走一遍队列（保持原逻辑简单可预期）
      try {
        await api.createTask({
          url: t.url,
          site: t.site ?? "other",
          title: t.title,
          uploader: t.uploader,
          cover: t.cover,
          format_id: t.format_id,
          audio_only: t.audio_only,
          output_dir: t.output_dir,
        });
        await refresh();
      } catch (e) {
        setActionError(errText(e));
      }
    },
    [refresh],
  );

  /** 搜索 + 类型筛选 + 排序（纯展示层处理，不改变任何下载/存储行为） */
  const visible = useMemo(() => {
    const kw = keyword.trim().toLowerCase();
    const filtered = tasks.filter((t) => {
      if (typeFilter === "video" && t.audio_only) return false;
      if (typeFilter === "audio" && !t.audio_only) return false;
      if (!kw) return true;
      return [t.title, t.output_path, t.url, t.uploader].some((v) => (v ?? "").toLowerCase().includes(kw));
    });
    const sorted = [...filtered];
    sorted.sort((a, b) => {
      if (sortKey === "title") return (a.title ?? a.url).localeCompare(b.title ?? b.url, "zh-Hans-CN");
      const ta = a.finished_at ?? a.created_at;
      const tb = b.finished_at ?? b.created_at;
      return sortKey === "recent" ? tb - ta : ta - tb;
    });
    return sorted;
  }, [tasks, keyword, typeFilter, sortKey]);

  /** 按「今天 / 更早」分组 */
  const groups = useMemo(() => {
    const todayStart = startOfToday();
    const today: Task[] = [];
    const earlier: Task[] = [];
    for (const t of visible) {
      ((t.finished_at ?? t.created_at) >= todayStart ? today : earlier).push(t);
    }
    return [
      { key: "today", label: S.history.groupToday, items: today },
      { key: "earlier", label: S.history.groupEarlier, items: earlier },
    ].filter((g) => g.items.length > 0);
  }, [visible]);

  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>{S.history.title}</h1>
          <p className="sub">{S.history.subtitle.replace("{n}", String(tasks.length))}</p>
        </div>
        <div className="toolbar">
          <label className="search">
            <IconSearch size={16} />
            <input
              type="search"
              placeholder={S.history.searchPlaceholder}
              value={keyword}
              onChange={(e) => setKeyword(e.target.value)}
              aria-label={S.history.searchPlaceholder}
            />
          </label>
          <select
            className="select"
            value={typeFilter}
            onChange={(e) => setTypeFilter(e.target.value as TypeFilter)}
            aria-label={S.history.filterLabel}
          >
            <option value="all">{S.history.filterAll}</option>
            <option value="video">{S.history.filterVideo}</option>
            <option value="audio">{S.history.filterAudio}</option>
          </select>
          <select
            className="select"
            value={sortKey}
            onChange={(e) => setSortKey(e.target.value as SortKey)}
            aria-label={S.history.sortLabel}
          >
            <option value="recent">{S.history.sortRecent}</option>
            <option value="oldest">{S.history.sortOldest}</option>
            <option value="title">{S.history.sortTitle}</option>
          </select>
        </div>
      </header>

      {actionError && <div className="error-box">{actionError}</div>}

      {tasks.length === 0 ? (
        <div className="empty">{S.history.empty}</div>
      ) : visible.length === 0 ? (
        <div className="empty">{S.history.noMatch}</div>
      ) : (
        groups.map((g) => (
          <section key={g.key}>
            <div className="group-head">
              <span>{g.label}</span>
              <span className="count">{`（${g.items.length}）`}</span>
            </div>
            <div className="rec-list">
              {g.items.map((t) => (
                <RecordRow
                  key={t.id}
                  task={t}
                  confirming={confirmId === t.id}
                  onAskDelete={() => setConfirmId(t.id)}
                  onCancelAsk={() => setConfirmId(null)}
                  onDelete={(withFile) => {
                    // 删除（含文件删除）失败必须可见：文件可能被占用/移动
                    api.deleteTask(t.id, withFile)
                      .then(refresh)
                      .catch((e) => setActionError(errText(e)));
                    setConfirmId(null);
                  }}
                  onRedownload={() => void redownload(t)}
                  onError={(e) => setActionError(errText(e))}
                />
              ))}
            </div>
          </section>
        ))
      )}
    </div>
  );
}

function RecordRow(props: {
  task: Task;
  confirming: boolean;
  onAskDelete: () => void;
  onCancelAsk: () => void;
  onDelete: (withFile: boolean) => void;
  onRedownload: () => void;
  onError: (e: unknown) => void;
}): React.ReactElement {
  const { task: t, confirming, onAskDelete, onCancelAsk, onDelete, onRedownload, onError } = props;
  const outPath = t.state === "done" ? t.output_path : null;
  const meta = buildMeta(t);

  return (
    <article className="rec">
      <div className="rec-thumb">
        {t.cover ? <img src={normalizeCoverUrl(t.cover)} alt="" loading="lazy" referrerPolicy="no-referrer" /> : <div className="thumb-empty" aria-hidden />}
        {t.duration != null && Number.isFinite(t.duration) && (
          <span className="dur">{formatDuration(t.duration)}</span>
        )}
      </div>

      <div className="rec-body">
        <div className="rec-title-row">
          <span className="rec-title" title={t.title ?? t.url}>{t.title || t.url}</span>
          <span className={`tag ${t.state}`}>{S.queue.stateNames[t.state] ?? t.state}</span>
        </div>
        {meta.length > 0 && (
          <div className="rec-meta">
            {meta.map((m, i) => (
              <span className="rec-meta-item" key={`${m}-${i}`}>
                {i > 0 && <span className="dot">·</span>}
                {m}
              </span>
            ))}
          </div>
        )}
        {outPath && (
          <div className="rec-path" title={outPath}>{outPath}</div>
        )}
        {t.state === "failed" && (
          <div className="rec-path err-text">{t.error_msg ?? t.error_code ?? ""}</div>
        )}
      </div>

      <div className="rec-actions">
        {outPath && (
          <>
            <button className="primary" onClick={() => void api.openFile(outPath).catch(onError)}>
              <IconOpenFile size={15} />
              {S.history.openFile}
            </button>
            <button onClick={() => void api.revealFile(outPath).catch(onError)}>
              <IconFolder size={15} />
              {S.history.openFolder}
            </button>
            <button onClick={onRedownload}>
              <IconRefresh size={15} />
              {S.history.redownload}
            </button>
          </>
        )}
        {confirming ? (
          <>
            <button className="danger" onClick={() => onDelete(true)}>{S.history.deleteWithFile}</button>
            <button className="danger" onClick={() => onDelete(false)}>{S.history.delete}</button>
            <button onClick={onCancelAsk}>{S.queue.cancel}</button>
          </>
        ) : (
          <button className="danger" onClick={onAskDelete}>
            <IconTrash size={15} />
            {S.history.delete}
          </button>
        )}
      </div>
    </article>
  );
}

/** 元信息：格式 · 清晰度 · 体积（缺数据的项自动省略） */
function buildMeta(t: Task): string[] {
  const out: string[] = [];
  const ext = fileExt(t.output_path);
  if (ext) out.push(ext);
  const height = /(\d{3,4})p/i.exec(t.format_id ?? "")?.[1];
  if (height) out.push(`${height}P`);
  if (t.total_bytes != null && t.total_bytes > 0) out.push(formatBytes(t.total_bytes));
  return out;
}

function fileExt(path: string | null): string | null {
  if (!path) return null;
  const base = path.split(/[\\/]/).pop() ?? "";
  const i = base.lastIndexOf(".");
  if (i <= 0 || i === base.length - 1) return null;
  return base.slice(i + 1).toUpperCase();
}

function startOfToday(): number {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}
