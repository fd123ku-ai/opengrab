/**
 * 类型镜像：与 Rust 端结构一一对应（db::Task、engine::ytdlp::VideoInfo、scheduler::SchedulerEvent）。
 * 契约变化必须两端同步（shared/ 契约同步规则）。
 */

export type Site = "bilibili" | "douyin" | "youtube" | "other";

export type TaskState = "pending" | "running" | "paused" | "done" | "failed" | "canceled";

export interface VideoFormat {
  format_id: string;
  ext: string;
  height: number | null;
  fps: number | null;
  vcodec: string | null;
  acodec: string | null;
  filesize: number | null;
  filesize_approx: number | null;
  tbr: number | null;
  note: string | null;
}

/** 平台字幕轨条目（v1.1 提取文案；与 Rust SubtitleTrack 对应） */
export interface SubtitleTrack {
  ext: string | null;
  url: string | null;
  name: string | null;
}

export interface VideoInfo {
  id: string;
  title: string;
  uploader: string | null;
  duration: number | null;
  thumbnail: string | null;
  webpage_url: string | null;
  url: string | null;
  formats: VideoFormat[];
  is_playlist: boolean;
  entries: VideoInfo[];
  /** 平台人工字幕（语言 tag → 格式列表；v1.1） */
  subtitles: Record<string, SubtitleTrack[]>;
  /** 平台自动字幕（语言 tag → 格式列表；v1.1） */
  automatic_captions: Record<string, SubtitleTrack[]>;
}

export interface ProbeResult {
  url: string;
  site: Site;
  shortLinkExpanded: boolean;
  info: VideoInfo;
}

export interface Task {
  id: string;
  url: string;
  site: string | null;
  title: string | null;
  uploader: string | null;
  cover: string | null;
  format_id: string | null;
  /**
   * 成品时长（秒）。可选：后端当前不落库该字段，缺失时界面不展示时长角标。
   * 仅作展示增强，不参与任何下载/调度逻辑。
   */
  duration?: number | null;
  audio_only: boolean;
  output_dir: string | null;
  output_path: string | null;
  state: TaskState;
  progress: number;
  total_bytes: number | null;
  engine: string | null;
  error_code: string | null;
  error_msg: string | null;
  created_at: number;
  finished_at: number | null;
}

export interface NewTaskInput {
  url: string;
  site: string;
  title: string | null;
  uploader: string | null;
  cover: string | null;
  format_id: string | null;
  audio_only: boolean;
  output_dir: string | null;
}

export interface SelfCheckReport {
  ytdlp_ok: boolean;
  ytdlp_version: string | null;
  ffmpeg_ok: boolean;
  engine_path: string | null;
  message: string;
}

/** 调度器事件（task://progress / task://state） */
export type SchedulerEvent =
  | {
      kind: "progress";
      id: string;
      percent: number | null;
      speed: number | null;
      eta: number | null;
      downloaded: number | null;
      total: number | null;
    }
  | { kind: "merging"; id: string }
  | {
      kind: "state";
      id: string;
      state: TaskState;
      error_code: string | null;
      error_msg: string | null;
    };

export interface UpdateCheck {
  current_version: string | null;
  latest_version: string;
  has_update: boolean;
}

// ---------- 提取文案（v1.1） ----------

export type TranscriptSource = "platform_subtitle" | "speech_recognition";

export type TranscriptStage =
  | "checking_subtitle"
  | "downloading_subtitle"
  | "downloading_audio"
  | "preparing_audio"
  | "transcribing"
  | "saving"
  | "completed"
  | "failed"
  | "canceled";

/** transcript_tasks 表行（与 Rust TranscriptTask 对应） */
export interface TranscriptTask {
  id: string;
  url: string;
  site: string | null;
  title: string | null;
  uploader: string | null;
  duration: number | null;
  state: TaskState;
  stage: TranscriptStage | null;
  source: TranscriptSource | null;
  txt_path: string | null;
  srt_path: string | null;
  error_code: string | null;
  error_msg: string | null;
  created_at: number;
  finished_at: number | null;
}

export interface NewTranscriptInput {
  url: string;
  site: string;
  title: string | null;
  uploader: string | null;
  duration: number | null;
}

export interface NewLocalTranscriptInput {
  file_path: string;
}

export interface PickedLocalFile {
  path: string;
  name: string;
}

/** 文案任务事件（transcript://state / transcript://progress） */
export type TranscriptEvent =
  | { kind: "stage"; id: string; stage: TranscriptStage }
  | {
      kind: "progress";
      id: string;
      stage: TranscriptStage;
      percent: number | null;
      downloaded: number | null;
      total: number | null;
    }
  | {
      kind: "state";
      id: string;
      state: TaskState;
      stage: TranscriptStage | null;
      source: TranscriptSource | null;
      txt_path: string | null;
      srt_path: string | null;
      error_code: string | null;
      error_msg: string | null;
    };

/** 本地语音识别组件状态（transcript_component_status） */
export interface AsrStatus {
  whisper_ok: boolean;
  whisper_version: string | null;
  model_key: string;
  model_ok: boolean;
  model_size_bytes: number;
  model_path: string;
  install_required: boolean;
}
