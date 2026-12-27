// frontend-v2/src/api/data.ts
// 数据域端点（AUV2-T7）：摘要/明细/标签/历史批量/统计/写命令。
import { apiFetch } from './http'
import type { RtSummary } from './overview'
import type { HistoryQuery, HistoryPoint, TagMap } from '../lib/dataModel'

export { fetchRoster, fetchModels, fetchDevreg } from './instances'

export const fetchSummary = () => apiFetch<RtSummary>('/rtdata/summary')

/**
 * 单设备实时明细：`GET /rtdatas?dev_id=` 的权威形状是**扁平**的
 * `{ "<devid>.<tag>": <cell> }`（cell = [ts, localTime, value, quality?]）。
 * 旧 mock/网关曾按 `{ [devid]: { <tag>: cell } }` 嵌套返回，这里一并归一为
 * `{ <tag>: cell }`，避免字段带 `dev.` 前缀或直接取不到数据。
 */
export function cellsOfDevice(raw: unknown, devid: string): Record<string, unknown[]> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
  const obj = raw as Record<string, unknown>
  const nested = obj[devid]
  if (nested && typeof nested === 'object' && !Array.isArray(nested)) {
    return nested as Record<string, unknown[]>
  }
  const prefix = `${devid}.`
  const out: Record<string, unknown[]> = {}
  for (const [key, cell] of Object.entries(obj)) {
    if (key.startsWith(prefix)) out[key.slice(prefix.length)] = cell as unknown[]
  }
  return out
}

export const fetchDevices = (devid: string) =>
  apiFetch<Record<string, unknown>>(`/rtdatas`, { query: { dev_id: devid } })

/** 按实例过滤实时数据（GET /rtdatas?inst_id=；按 dev2inst 归属表）。 */
export const fetchRtByInst = (instId: string) =>
  apiFetch<Record<string, Record<string, unknown[]>>>(`/rtdatas`, { query: { inst_id: instId } })

export const fetchTags = () => apiFetch<TagMap>('/tags')

export interface HistoryBatchResult {
  dev_id: string
  tag: string
  points: HistoryPoint[]
  count: number
  error?: string
}

export const fetchHistoryBatch = (queries: HistoryQuery[]) =>
  apiFetch<{ results: HistoryBatchResult[] }>('/history/batch', { method: 'POST', body: { queries } })

export interface HistoryStats {
  count: number
  truncated?: boolean
  last?: unknown
  last_ts?: number
  last_quality?: string
  avg?: number | null
  min?: number | null
  max?: number | null
  sum?: number | null
}

export const fetchHistoryStats = (devid: string, tag: string, start: number, end: number) =>
  apiFetch<{ dev_id: string; tag: string; stats: HistoryStats }>('/history/stats', {
    query: { dev_id: devid, tag, start, end },
  })

export interface CommandResult {
  status?: string
  request_id?: string
  acked?: boolean
  error?: string
}

export const sendCommand = (instance: string, devid: string, data: Record<string, unknown>, ack: boolean) =>
  apiFetch<CommandResult>('/command/send', {
    method: 'POST',
    body: { instance, devid, cmd: 'write', data: JSON.stringify(data), ack },
    // 回执最长 12s：给足 15s 预算
    timeoutMs: 15000,
  })
