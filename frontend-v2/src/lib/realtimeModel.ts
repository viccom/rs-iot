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
}

export interface PacketRow {
  ts: string
  dir: string
  len: number
  hex: string
  ascii: string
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

/** LogEntry / SSE packet 帧 → 报文行（方向、字节数=长度、hex、ASCII、时间）。 */
export function packetRow(input: PacketInput): PacketRow {
  const f = input.fields ?? {}
  const dir = String(input.dir ?? f.dir ?? '').toLowerCase()
  const rawHex = String(input.hex ?? f.hex ?? '').trim() || (input.message ?? '').trim()
  const bytes = rawHex ? rawHex.split(/\s+/).filter(Boolean) : []
  return {
    ts: fmtTime(input.ts),
    dir: dir ? dir.toUpperCase() : '—',
    len: bytes.length,
    hex: bytes.join(' '),
    ascii: bytesToAscii(bytes),
  }
}
