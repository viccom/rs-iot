// frontend-v2/src/api/alarms.ts
// 告警域端点（AUV2-T8 起共用；T7 仅用列表给设备宫格计告警数）。
import { apiFetch } from './http'
import type { Alarm } from './overview'

export type AlarmQuery = Record<string, string | number | boolean | undefined | null> & {
  level?: string
  source?: string
  ack?: boolean | string
  devid?: string
  q?: string
  limit?: number
}

export const fetchAlarms = (query: AlarmQuery = {}) => apiFetch<Alarm[]>('/alarms', { query })

export const ackAlarms = (keys: string[]) =>
  apiFetch<{ status?: string; acknowledged: number; unchanged: number; missing: number }>('/alarms/ack', {
    method: 'POST',
    body: { keys },
  })

export const clearAlarm = (key: string) =>
  apiFetch<{ status?: string }>('/alarms', { method: 'DELETE', query: { key } })
