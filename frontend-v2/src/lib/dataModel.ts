// frontend-v2/src/lib/dataModel.ts
// 数据页纯逻辑（AUV2-T7）：cell 解析、质量、可写性、归属实例、时间窗/间隔钳制、历史批量查询。
import type { RosterEntry } from '../api/overview'

export type Quality = 'good' | 'uncertain' | 'bad'

export interface CellInfo {
  ts: number
  localTime: string
  value: unknown
  quality: Quality
  reason?: string
}

/** [ts, localTime, value] 或 [ts, localTime, value, [quality, reason?]]；缺失 = good。 */
export function parseCell(cell: unknown): CellInfo | null {
  if (!Array.isArray(cell) || cell.length < 3) return null
  const [ts, localTime, value, q] = cell as [number, string, unknown, unknown?]
  if (typeof ts !== 'number') return null
  let quality: Quality = 'good'
  let reason: string | undefined
  if (Array.isArray(q) && typeof q[0] === 'string') {
    if (q[0] === 'good' || q[0] === 'uncertain' || q[0] === 'bad') quality = q[0]
    if (typeof q[1] === 'string' && q[1]) reason = q[1]
  }
  return { ts, localTime: String(localTime ?? ''), value, quality, reason }
}

/** 设备全部点位（tags effective）：可写性 + 描述/单位（数据页抽屉/卡片与控制页共用；按 field 排序）。 */
export function deviceTags(
  tags: TagMap,
  devid: string,
): { field: string; rw: string; desc: string; unit: string; writable: boolean }[] {
  const prefix = `${devid}.`
  return Object.keys(tags)
    .filter((k) => k.startsWith(prefix))
    .map((k) => {
      const t = tags[k] ?? {}
      const rw = String(t.rw ?? 'r')
      return {
        field: k.slice(prefix.length),
        rw,
        desc: typeof t.desc === 'string' ? t.desc : '',
        unit: typeof t.unit === 'string' ? t.unit : '',
        writable: rw === 'rw',
      }
    })
    .sort((a, b) => a.field.localeCompare(b.field))
}

/** datetime-local（`YYYY-MM-DDTHH:mm[:ss]`，本地时区）→ Unix 秒；空/非法返回 null。 */
export function parseDateTimeLocal(text: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2}))?$/.exec((text ?? '').trim())
  if (!m) return null
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5]), Number(m[6] ?? 0))
  if (Number.isNaN(d.getTime())) return null
  return Math.floor(d.getTime() / 1000)
}

/** Unix 秒 → datetime-local 文本（分钟精度，本地时区；历史自定义时间输入回填）。 */
export function toDateTimeLocal(secs: number): string {
  const d = new Date(secs * 1000)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`
}

export function qualityView(q: Quality, reason?: string): string {
  if (q === 'good') return ''
  return `⚠ ${reason || q}`
}

export type TagMap = Record<string, { rw?: string } & Record<string, unknown>>

/** 可写性唯一事实源：GET /tags effective 的 tag.rw（缺省 r）。 */
export function isWritable(tags: TagMap, devid: string, field: string): boolean {
  return tags[`${devid}.${field}`]?.rw === 'rw'
}

/** 设备归属实例（从 roster 绑定反查；多宿主取第一个）。 */
export function ownerInstOf(roster: Pick<RosterEntry, 'inst_id' | 'devices'>[], devid: string): string | null {
  for (const r of roster) if ((r.devices ?? []).some((d) => d.devid === devid)) return r.inst_id
  return null
}

export type RangePreset = '15m' | '1h' | '24h' | 'today'
export const RANGES: { value: RangePreset; label: string; secs: number }[] = [
  { value: '15m', label: '15 分钟', secs: 900 },
  { value: '1h', label: '1 小时', secs: 3600 },
  { value: '24h', label: '24 小时', secs: 86400 },
  { value: 'today', label: '今天', secs: 0 },
]

export function resolveWindow(preset: RangePreset, nowMs = Date.now()): { start: number; end: number } {
  const end = Math.floor(nowMs / 1000)
  if (preset === 'today') {
    const d = new Date(nowMs)
    d.setHours(0, 0, 0, 0)
    return { start: Math.floor(d.getTime() / 1000), end }
  }
  const secs = RANGES.find((r) => r.value === preset)?.secs || 3600
  return { start: end - secs, end }
}

export const AGGS_LIST: { value: Agg; label: string }[] = [
  { value: 'raw', label: '原始' },
  { value: 'avg', label: 'avg' },
  { value: 'min', label: 'min' },
  { value: 'max', label: 'max' },
  { value: 'sum', label: 'sum' },
  { value: 'count', label: 'count' },
  { value: 'last', label: 'last' },
]

export const INTERVALS = [
  { value: 60, label: '1 分钟' },
  { value: 300, label: '5 分钟' },
  { value: 900, label: '15 分钟' },
  { value: 3600, label: '1 小时' },
]

/** 降采样桶数上限 100000（后端护栏）；超限自动放大到满足上限的最小预设/倍数间隔。 */
export function clampInterval(start: number, end: number, interval: number): { interval: number; clamped: boolean } {
  const span = Math.max(0, end - start)
  if (span / interval <= 100000) return { interval, clamped: false }
  const need = Math.ceil(span / 100000)
  const preset = INTERVALS.map((i) => i.value).find((v) => v >= need)
  return { interval: preset ?? Math.ceil(need / 60) * 60, clamped: true }
}

export type Agg = 'raw' | 'avg' | 'min' | 'max' | 'sum' | 'count' | 'last'

export interface HistoryQuery {
  dev_id: string
  tag: string
  start: number
  end: number
  agg?: string
  interval?: number
  limit: number
}

export function buildHistoryQueries(
  devid: string,
  vars: string[],
  opts: { start: number; end: number; agg: Agg; interval: number; limit: number },
): HistoryQuery[] {
  return vars.map((tag) => {
    const base: HistoryQuery = { dev_id: devid, tag, start: opts.start, end: opts.end, limit: opts.limit }
    if (opts.agg !== 'raw') {
      base.agg = opts.agg
      base.interval = opts.interval
    }
    return base
  })
}

export interface HistoryPoint {
  ts: number
  value: unknown
  quality?: string
}

/** 质量串 "bad:BadTimeout" → {q, reason}。 */
export function splitQuality(q?: string): { quality: Quality; reason?: string } {
  if (!q) return { quality: 'good' }
  const [raw, reason] = q.split(':', 2)
  const quality: Quality = raw === 'bad' || raw === 'uncertain' ? raw : 'good'
  return { quality, reason }
}

/**
 * 多单位序列分轴（原型：左/右轴只承载前两种单位）：按出现顺序取前两种单位（无单位按 '' 计一种），
 * 其余单位的序列不绘出而是进 `skipped`，由调用方在图例/说明里提示——不能静默画到左轴误导读数。
 */
export function splitByUnits<T extends { name: string; unit?: string }>(
  series: T[],
  hidden: readonly string[] = [],
): { units: string[]; plotted: T[]; skipped: T[] } {
  const visible = series.filter((s) => !hidden.includes(s.name))
  const order: string[] = []
  for (const s of visible) {
    const u = s.unit || ''
    if (!order.includes(u)) order.push(u)
  }
  const units = order.slice(0, 2)
  return {
    units,
    plotted: visible.filter((s) => units.includes(s.unit || '')),
    skipped: visible.filter((s) => !units.includes(s.unit || '')),
  }
}

export function numericValue(v: unknown): number | null {
  if (typeof v === 'number' && Number.isFinite(v)) return v
  if (typeof v === 'boolean') return v ? 1 : 0
  return null
}

/** RV-15：历史 raw 查询 limit 取「最旧 n 点」；命中上限说明窗口后半段未返回，需要给用户显式提示。 */
export function isHistoryTruncated(
  results: { points?: unknown[]; count?: number }[],
  limit = 10000,
): boolean {
  return results.some((r) => (r.points?.length ?? 0) >= limit || (typeof r.count === 'number' && r.count > (r.points?.length ?? 0)))
}
