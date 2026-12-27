// frontend-v2/src/lib/realtimeModel.ts
// SSE 帧 → 视图模型纯转换（FIX2）：rtdata 帧合并设备 cells、io_trace 报文行、hex→ASCII。
import type { CellInfo, Quality } from './dataModel'
import { fmtTime } from './format'

/** `dev.tag` → `tag`（仅去当前设备前缀；`dev12.flow` 不会被 `dev1` 误剥）。 */
export function stripDevPrefix(key: string, devid: string): string {
  const prefix = `${devid}.`
  return key.startsWith(prefix) ? key.slice(prefix.length) : key
}

export interface RtSample {
  devid: string
  values?: Record<string, unknown>
  quality?: Record<string, { q?: string; reason?: string }>
  ts?: number
}

export interface RtdataFrame {
  kind?: string
  dev_ids?: string[]
  samples?: RtSample[]
  ts?: string
}

/**
 * rtdata 帧 → 当前设备 cells（数据抽屉实时刷新）：命中 activeDev 才更新。
 * 质量缺省 = good（帧只携带非 good 条目）；时间戳取 sample.ts（Unix 秒）。
 */
export function applyRtdataToCells(
  cells: Record<string, CellInfo>,
  activeDev: string,
  frame: RtdataFrame,
): Record<string, CellInfo> {
  if (!activeDev) return cells
  const sample = (frame.samples ?? []).find((x) => x && x.devid === activeDev)
  if (!sample || !sample.values) return cells
  const next = { ...cells }
  const ts = typeof sample.ts === 'number' ? sample.ts : Math.floor(Date.now() / 1000)
  const localTime = fmtTime(ts)
  for (const [rawKey, value] of Object.entries(sample.values)) {
    const field = stripDevPrefix(rawKey, activeDev)
    const q = sample.quality?.[rawKey] ?? sample.quality?.[field]
    const quality: Quality = q?.q === 'bad' || q?.q === 'uncertain' || q?.q === 'good' ? q.q : 'good'
    next[field] = { ts, localTime, value, quality, ...(q?.reason ? { reason: q.reason } : {}) }
  }
  return next
}

export interface PacketInput {
  ts?: string
  message?: string
  fields?: Record<string, unknown> | null
  dir?: string
  hex?: string
  /** 原始帧字节总数（后端结构化字段；> hex 字节数表示已截断）。SSE 帧在顶层，日志快照在 fields 里。 */
  total_len?: number | string
}

export interface PacketRow {
  ts: string
  dir: string
  len: number
  hex: string
  ascii: string
  /** 后端截断过（total_len > 本帧 hex 字节数）：len 显示原始总长，ascii 末尾带 `…`。 */
  truncated: boolean
}

export interface SemanticRow {
  ts: string
  dir: string
  text: string
}

/** 语义 trace 行（`/logs/recent?target=proto_trace` 或 SSE log 帧）→ 表格行（方向 / 内容 / 时间）。
 *
 * `TraceKind::Semantic` 插件（协议库自管传输，拿不到裸字节）激活 trace 后给出的是
 * 解码后的收发语义行：`fields.dir` 为 `tx` / `rx` / `evt`，`message` 为内容。
 */
export function semanticRow(input: PacketInput): SemanticRow {
  const f = input.fields ?? {}
  const dir = String(input.dir ?? f.dir ?? '').toLowerCase()
  return {
    ts: fmtTime(input.ts),
    dir: dir ? dir.toUpperCase() : 'EVT',
    text: input.message ?? '',
  }
}

/** 报文字节（hex 空格分隔或 message 里首个 hex 串）→ ASCII：可打印 0x20..0x7E 原样，其余 `·`。 */
export function bytesToAscii(bytes: string[]): string {
  let out = ''
  for (const b of bytes) {
    const n = parseInt(b, 16)
    out += Number.isFinite(n) && n >= 0x20 && n <= 0x7e ? String.fromCharCode(n) : '·'
  }
  return out
}

/** LogEntry / SSE packet 帧 → 报文行（方向、字节数=长度、hex、ASCII、时间）。
 *
 * 字节 token 只认两位十六进制字节对：后端 hex 字段契约为纯字节对（截断信息走
 * `total_len`），过滤同时兼容旧版 ring buffer 里带 `…(+N bytes)` 文本尾标的条目。
 */
export function packetRow(input: PacketInput): PacketRow {
  const f = input.fields ?? {}
  const dir = String(input.dir ?? f.dir ?? '').toLowerCase()
  const rawHex = String(input.hex ?? f.hex ?? '').trim() || (input.message ?? '').trim()
  const bytes = rawHex ? rawHex.split(/\s+/).filter((t) => /^[0-9A-Fa-f]{2}$/.test(t)) : []
  const total = Number(input.total_len ?? f.total_len)
  const truncated = Number.isFinite(total) && total > bytes.length
  return {
    ts: fmtTime(input.ts),
    dir: dir ? dir.toUpperCase() : '—',
    len: truncated ? total : bytes.length,
    hex: bytes.join(' '),
    ascii: truncated ? `${bytesToAscii(bytes)}…` : bytesToAscii(bytes),
    truncated,
  }
}
