// frontend-v2/src/api/integrations.ts
// 外部集成端点（AUV2-T12，契约见 rest-api §4.22）。
import { apiFetch } from './http'
import type { IntegrationStatus, PanelSpec, SchemaSection } from '../lib/integrationsModel'
import type { LogEntry } from './instances'

export interface Manifest {
  schema_version?: number
  id: string
  name: string
  mark?: string
  category?: string
  description?: string
  runtime?: { mode?: string; binary?: string; detect?: string }
  capabilities?: string[]
  config_schema?: SchemaSection[]
  secrets?: string[]
  probes?: IntegrationStatus['probes']
  actions?: IntegrationStatus['actions']
  panels?: (PanelSpec | string)[]
  logs?: { target?: string }
}

export interface IntegrationDetail {
  manifest: Manifest
  status: IntegrationStatus
  config: Record<string, unknown>
}

export interface IntegrationsPayload {
  integrations: IntegrationStatus[]
}

export const fetchIntegrations = () => apiFetch<IntegrationsPayload>('/integrations')

export const fetchIntegration = (id: string) => apiFetch<IntegrationDetail>(`/integrations/${encodeURIComponent(id)}`)

export const putIntegrationConfig = (id: string, body: Record<string, unknown>) =>
  apiFetch<{ status?: string; config?: Record<string, unknown>; security?: IntegrationStatus['security'] }>(
    `/integrations/${encodeURIComponent(id)}/config`,
    { method: 'PUT', body },
  )

export const runIntegrationAction = (id: string, action: string) =>
  apiFetch<Record<string, unknown>>(`/integrations/${encodeURIComponent(id)}/actions/${encodeURIComponent(action)}`, { method: 'POST' })

export const fetchIntegrationLogs = (id: string, opts: { level?: string; q?: string; limit?: number } = {}) =>
  apiFetch<{ logs: LogEntry[] }>(`/integrations/${encodeURIComponent(id)}/logs`, { query: opts })

export const fetchIntegrationPanel = (id: string, panel: string) =>
  apiFetch<Record<string, unknown>>(`/integrations/${encodeURIComponent(id)}/view/${encodeURIComponent(panel)}`)
