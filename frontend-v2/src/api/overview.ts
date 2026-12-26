// frontend-v2/src/api/overview.ts
// 总览域端点（AUV2-T5，契约见 docs/reference/rest-api.md）：
// GET /sysstatus、/inst/roster、/alarms、/rtdata/summary，外加 /lua/packages（失败可容忍）。
import { apiFetch } from './http'

export interface HistoryStatus {
  feature?: boolean
  enabled?: boolean
  engine?: 'ok' | 'disabled' | 'init_failed' | string
  series?: number
}

export interface SysStatus {
  status?: string
  dbsize?: number
  instances?: Record<string, string>
  history?: HistoryStatus
}

export interface RosterEntry {
  inst_id: string
  inst_name?: string
  app_code: string
  app_type: 'south' | 'north' | string
  state: string
  host_kind?: 'builtin' | 'external' | string
  auto_start?: boolean
  app_config?: { period?: number } & Record<string, unknown>
  devices?: { devid: string; bind?: Record<string, string> }[]
}

export interface Alarm {
  key: string
  level: 'error' | 'warn' | 'info' | string
  source?: string
  devid?: string | null
  message: string
  ts: string
  first_ts?: string
  count?: number
  ack_by?: string | null
  ack_ts?: string | null
}

export interface SummaryDevice {
  devid: string
  points: number
  last_ts?: number
  online: boolean
  values: Record<string, unknown>
}

export interface RtSummary {
  devices: SummaryDevice[]
  staleness_secs: number
}

export interface InstalledPackage {
  install_name: string
  referenced_by?: string[]
}

export interface OverviewData {
  sys: SysStatus
  roster: RosterEntry[]
  alarms: Alarm[]
  summary: RtSummary
  packages: InstalledPackage[]
}

export const fetchSysStatus = () => apiFetch<SysStatus>('/sysstatus')

/** 并发拉取总览数据。包清单失败不阻断总览（来源列退化为"本地"）。 */
export async function fetchOverview(): Promise<OverviewData> {
  const [sys, roster, alarms, summary, pkgs] = await Promise.all([
    apiFetch<SysStatus>('/sysstatus'),
    apiFetch<RosterEntry[]>('/inst/roster'),
    apiFetch<Alarm[]>('/alarms', { query: { limit: 50 } }),
    apiFetch<RtSummary>('/rtdata/summary'),
    apiFetch<{ packages?: InstalledPackage[] }>('/lua/packages').catch(() => ({ packages: [] })),
  ])
  return {
    sys: sys ?? {},
    roster: roster ?? [],
    alarms: alarms ?? [],
    summary: summary ?? { devices: [], staleness_secs: 30 },
    packages: pkgs?.packages ?? [],
  }
}
