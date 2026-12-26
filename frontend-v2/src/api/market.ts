// frontend-v2/src/api/market.ts
// 云端市场端点（AUV2-T11）：Hub 脚本目录/安装、DMP 模型目录/拉取、已安装清单。
import { apiFetch } from './http'
import type { ModelItem, ScriptItem } from '../lib/marketModel'
import type { InstalledPackage } from './scripts'

export interface ScriptCatalog {
  channel?: string
  generated_at?: number
  items: ScriptItem[]
}

export interface ModelCatalog {
  projection?: string
  schema?: string
  items: ModelItem[]
}

export const fetchScriptCatalog = () => apiFetch<ScriptCatalog>('/lua/packages/catalog')

export const fetchModelCatalog = (projection?: string) =>
  apiFetch<ModelCatalog>('/devmodel/catalog', { query: projection ? { projection } : {} })

export const installScript = (idVersion: string) =>
  apiFetch<{ applied?: string[]; failed?: unknown[]; warnings?: string[] }>('/lua/packages/sync', {
    method: 'POST',
    body: { packages: [idVersion] },
  })

export const pullModels = (payload: { projection?: string; models?: string[] }) =>
  apiFetch<{ applied?: number; skipped?: number; conflicts?: unknown[] }>('/devmodel/pull', { method: 'POST', body: payload })

export const listInstalledPackages = () => apiFetch<{ packages: InstalledPackage[] }>('/lua/packages')

export const cloneScriptPackage = (installName: string, newName: string) =>
  apiFetch<{ status?: string }>(`/lua/packages/${encodeURIComponent(installName)}/clone`, { method: 'POST', body: { new_name: newName } })

export const cloneModel = (model: Record<string, unknown>) => apiFetch<{ status?: string; model_id?: string }>('/devmodel/clone', { method: 'POST', body: model })
