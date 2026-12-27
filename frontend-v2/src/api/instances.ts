// frontend-v2/src/api/instances.ts
// 实例域端点（AUV2-T6）：roster/plugins/devmodels/devreg/set/delete/start/stop/logs/trace。
import { apiFetch } from './http'
import type { RosterEntry } from './overview'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import type { PluginField } from '../lib/pluginSchemas'

export interface PluginsPayload {
  sources: string[]
  sinks: string[]
  schema_version: number
  schemas: { app_code: string; fields: PluginField[] }[]
}

export interface LogEntry {
  ts?: string
  level?: string
  target?: string
  message?: string
  fields?: Record<string, unknown>
}

export const fetchRoster = () => apiFetch<RosterEntry[]>('/inst/roster')

/** `GET /inst/stats?inst_id=` → `{inst_id, app_code, host_kind, state, health}`（缺 inst_id 返回数组）。 */
export interface InstStats {
  inst_id: string
  app_code: string
  host_kind?: string
  state: string
  health?: {
    status?: string
    tick_count?: number
    fail_count?: number
    last_activity_ts?: number
    last_activity_duration_ms?: number
    last_err?: string | null
    extra?: Record<string, unknown>
  } | null
}

export const fetchInstStats = (instId: string) =>
  apiFetch<InstStats | InstStats[]>('/inst/stats', { query: { inst_id: instId } })

export const fetchPlugins = () => apiFetch<PluginsPayload>('/plugins')

export const fetchModels = () => apiFetch<Record<string, DeviceModel>>('/devmodels')

export const fetchDevreg = () => apiFetch<Record<string, DeviceEntry>>('/devreg')

export const saveInstance = (instId: string, object: unknown) =>
  apiFetch<{ status?: string; plugin_token?: string }>('/inst/set', {
    method: 'POST',
    body: { inst_id: instId, object },
  })

export const deleteInstance = (instId: string) =>
  apiFetch<{ status?: string }>('/inst/delete', { method: 'POST', body: { inst_id: instId } })

export const startInstance = (instId: string) =>
  apiFetch<{ status?: string }>('/startinst', { method: 'POST', body: { inst_id: instId } })

export const stopInstance = (instId: string) =>
  apiFetch<{ status?: string }>('/stopinst', { method: 'POST', body: { inst_id: instId } })

export const reloadInstance = (instId: string) =>
  apiFetch<{ status?: string }>('/lua/reload', { method: 'POST', query: { inst_id: instId } })

export const saveDevice = (device: DeviceEntry) =>
  apiFetch<{ status?: string; devid?: string }>('/devreg/set', { method: 'POST', body: device })

export const deleteDevice = (devid: string) =>
  apiFetch<{ status?: string }>('/devreg/delete', { method: 'POST', body: { devid } })

export const fetchRecentLogs = (instId: string, limit = 200) =>
  apiFetch<LogEntry[]>('/logs/recent', { query: { inst_id: instId, limit } })

export const fetchPacketLogs = (instId: string, limit = 200) =>
  apiFetch<LogEntry[]>('/logs/recent', { query: { inst_id: instId, target: 'io_trace', limit } })

/** 语义 trace 行的 target（后端 `io_trace::SEMANTIC_TARGET`）。 */
export const SEMANTIC_TRACE_TARGET = 'proto_trace'

/** 语义 trace 行：TraceKind::Semantic 插件（库自管传输、无裸报文）激活后，收发语义日志进该 target。 */
export const fetchSemanticTrace = (instId: string, limit = 500) =>
  apiFetch<LogEntry[]>('/logs/recent', { query: { inst_id: instId, target: SEMANTIC_TRACE_TARGET, limit } })

export const activateTrace = (instId: string, durationSecs = 60) =>
  apiFetch<{ status?: string; deadline_ms?: number }>('/inst/trace', {
    method: 'POST',
    body: { inst_id: instId, duration_secs: durationSecs },
  })

export const fetchTraceActive = () => apiFetch<{ active?: string[] }>('/inst/trace')

export const stopTrace = (instId: string) =>
  apiFetch<{ status?: string }>('/inst/trace', { method: 'DELETE', query: { inst_id: instId } })
