/** 音乐领域模型 — 对应方案 4.2 数据结构 */

export interface TrackCandidate {
  sourcePlaylistId: string;
  /** 播放列表显示序号，从 1 开始；不得用「接口下标 + 1」代替 */
  displayedIndex: number;
  songmid?: string;
  songid?: number;
  title: string;
  artists: string[];
  album?: string;
  durationMs?: number;
  versionLabel?: string;
  playable?: boolean;
}

export type PlaybackState = "playing" | "paused" | "stopped" | "unknown";

export interface NowPlaying {
  track?: TrackCandidate;
  state: PlaybackState;
  positionMs: number;
  /** 回读来源：winrt media session / sidecar / none */
  source: "winrt" | "sidecar" | "none";
  /** 回读时间戳，用于判断数据是否过期 */
  observedAt?: number;
  /** WinRT 媒体会话直接给出的曲目信息（没有歌单序号语义） */
  title?: string;
  artist?: string;
  album?: string;
  durationMs?: number;
}

export interface MusicConnection {
  /** 是否已连接 QQ 音乐客户端并取得真实媒体会话 */
  connected: boolean;
  clientVersion?: string;
  accountMasked?: string;
  /** 排序是否与客户端展示一致，未确认时禁止声称「第一首」 */
  orderVerified: boolean;
  message: string;
}
