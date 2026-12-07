/**
 * 内联线性图标：统一 24 网格、1.7px 描边、圆角端点，颜色继承 currentColor。
 * 只做展示，不含任何交互逻辑。
 */

export interface IconProps {
  size?: number;
  className?: string;
}

function make(children: React.ReactNode): (props: IconProps) => React.ReactElement {
  return function Icon({ size = 16, className }: IconProps): React.ReactElement {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={1.7}
        strokeLinecap="round"
        strokeLinejoin="round"
        className={className}
        aria-hidden="true"
        focusable="false"
      >
        {children}
      </svg>
    );
  };
}

/** 下载 */
export const IconDownload = make(
  <>
    <path d="M12 3.5v11" />
    <path d="m7.5 10 4.5 4.5 4.5-4.5" />
    <path d="M4.5 20.5h15" />
  </>,
);

/** 链接（输入框前缀 / 解析结果预览标题） */
export const IconLink = make(
  <>
    <path d="M10 13.2a4.6 4.6 0 0 0 6.94.5l2.6-2.6a4.6 4.6 0 0 0-6.5-6.5l-1.5 1.48" />
    <path d="M14 10.8a4.6 4.6 0 0 0-6.94-.5l-2.6 2.6a4.6 4.6 0 0 0 6.5 6.5l1.5-1.48" />
  </>,
);

/** 粘贴（剪贴板） */
export const IconPaste = make(
  <>
    <path d="M16 4.2h2a2 2 0 0 1 2 2V19a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6.2a2 2 0 0 1 2-2h2" />
    <rect x="8.4" y="2.4" width="7.2" height="3.6" rx="1.1" />
  </>,
);

/** 解析（闪电） */
export const IconBolt = make(<path d="M13.2 2.6 3.8 14h7l-1 7.4L19.8 10h-7l.4-7.4z" />);

/** 复制（文案复制全文） */
export const IconCopy = make(
  <>
    <rect x="9" y="9" width="11" height="11" rx="2" />
    <path d="M6 15H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v1" />
  </>,
);

/** 文案（文档线条） */
export const IconText = make(
  <>
    <path d="M6 3.5h9.5L20 8v12.5H6z" />
    <path d="M14.5 3.5V8H20" />
    <path d="M9 12.5h7M9 16h5" />
  </>,
);

/** 视频格式（摄像机） */
export const IconVideo = make(
  <>
    <rect x="2.5" y="6" width="13.5" height="12" rx="2.2" />
    <path d="m21.5 8.6-5.5 3.4 5.5 3.4z" />
  </>,
);

/** 音频格式（音符） */
export const IconMusic = make(
  <>
    <path d="M9.6 17.6V5.4L21 3.6v12.2" />
    <circle cx="6.5" cy="17.9" r="3.1" />
    <circle cx="17.9" cy="16" r="3.1" />
  </>,
);

/** 暂停 */
export const IconPause = make(
  <>
    <rect x="6.2" y="4.6" width="4" height="14.8" rx="1.3" />
    <rect x="13.8" y="4.6" width="4" height="14.8" rx="1.3" />
  </>,
);

/** 继续（实心播放） */
export const IconResume = make(<path d="M7.5 5.1v13.8L18.6 12z" fill="currentColor" stroke="none" />);

/** 关闭（小号操作按钮用） */
export const IconX = make(
  <>
    <path d="m6.4 6.4 11.2 11.2" />
    <path d="m17.6 6.4-11.2 11.2" />
  </>,
);

/** 加载圈（解析中 / 等待中，配合 .spin 旋转） */
export const IconSpinner = make(<path d="M12 3.2a8.8 8.8 0 1 0 8.8 8.8" />);

/** 完成（圆圈对勾） */
export const IconCheckCircle = make(
  <>
    <circle cx="12" cy="12" r="8.6" />
    <path d="m8.4 12.3 2.4 2.4 4.8-5.4" />
  </>,
);

/** 体积（数据库） */
export const IconDb = make(
  <>
    <ellipse cx="12" cy="5.6" rx="7.6" ry="2.9" />
    <path d="M4.4 5.6v12.8c0 1.6 3.4 2.9 7.6 2.9s7.6-1.3 7.6-2.9V5.6" />
    <path d="M4.4 12c0 1.6 3.4 2.9 7.6 2.9s7.6-1.3 7.6-2.9" />
  </>,
);

/** 历史 */
export const IconClock = make(
  <>
    <circle cx="12" cy="12" r="8.3" />
    <path d="M12 7.4V12l3 1.8" />
  </>,
);

/** 设置 */
export const IconSettings = make(
  <>
    <circle cx="12" cy="12" r="3.1" />
    <path d="M12 2.8v2.1M12 19.1v2.1M4.3 7.4l1.8 1.1M17.9 15.5l1.8 1.1M4.3 16.6l1.8-1.1M17.9 8.5l1.8-1.1" />
  </>,
);

/** 品牌标记（实心播放三角） */
export const IconPlay = make(<path d="M9 6.4v11.2L18.2 12z" fill="currentColor" stroke="none" />);

/** 搜索 */
export const IconSearch = make(
  <>
    <circle cx="10.8" cy="10.8" r="6.4" />
    <path d="m15.6 15.6 4.1 4.1" />
  </>,
);

/** 打开文件 */
export const IconOpenFile = make(
  <>
    <path d="M13.6 4.2H7.2A2.2 2.2 0 0 0 5 6.4v11.2a2.2 2.2 0 0 0 2.2 2.2h9.6a2.2 2.2 0 0 0 2.2-2.2v-6.8" />
    <path d="M14.6 4h5.4v5.4" />
    <path d="M19.4 4.6 12.6 11.4" />
  </>,
);

/** 打开所在文件夹 */
export const IconFolder = make(
  <path d="M3.5 6.6c0-.9.7-1.6 1.6-1.6h3.4c.5 0 1 .2 1.3.6l1.1 1.4h6c.9 0 1.6.7 1.6 1.6v8.2c0 .9-.7 1.6-1.6 1.6H5.1c-.9 0-1.6-.7-1.6-1.6z" />,
);

/** 重新下载 */
export const IconRefresh = make(
  <>
    <path d="M20.2 12a8.2 8.2 0 1 1-2.6-6" />
    <path d="M20.4 4.2v4.9h-4.9" />
  </>,
);

/** 删除记录 */
export const IconTrash = make(
  <>
    <path d="M4.4 6.6h15.2" />
    <path d="M9.6 6.6V5.2c0-.6.5-1 1-1h2.8c.6 0 1 .4 1 1v1.4" />
    <path d="M6.6 6.6l.9 12.4c.1.8.7 1.4 1.5 1.4h6.1c.8 0 1.4-.6 1.5-1.4l.9-12.4" />
  </>,
);

// —— 自绘标题栏的窗口按钮（Win 风格细线，图标尺寸更小、描边更细）——

function makeWin(children: React.ReactNode): (props: IconProps) => React.ReactElement {
  return function WinIcon({ size = 11, className }: IconProps): React.ReactElement {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={1.5}
        strokeLinecap="round"
        strokeLinejoin="round"
        className={className}
        aria-hidden="true"
        focusable="false"
      >
        {children}
      </svg>
    );
  };
}

/** 最小化 */
export const IconWinMinimize = makeWin(<path d="M4 12h16" />);

/** 最大化 */
export const IconWinMaximize = makeWin(<rect x="5" y="5" width="14" height="14" rx="1.2" />);

/** 还原（最大化状态下） */
export const IconWinRestore = makeWin(
  <>
    <rect x="4.5" y="8" width="11.5" height="11.5" rx="1.2" />
    <path d="M8 8V5.7c0-.7.5-1.2 1.2-1.2h9.1c.7 0 1.2.5 1.2 1.2v9.1c0 .7-.5 1.2-1.2 1.2H16" />
  </>,
);

/** 关闭 */
export const IconWinClose = makeWin(
  <>
    <path d="m5.5 5.5 13 13" />
    <path d="m18.5 5.5-13 13" />
  </>,
);
