// frontend-v2/src/api/scripts.ts
// 脚本域端点（AUV2-T10，契约见 rest-api §4.5–§4.6）。
import { apiFetch, apiFetchBlob } from './http'
import type { ScriptSummary, Version } from '../lib/scriptsModel'

export interface ValidateResult {
  ok: boolean
  role?: string
  api_ver?: string
  errors: { line: number; message: string }[]
  warnings?: string[]
}

export interface ScriptContent {
  name: string
  content: string
  size?: number
  mtime?: number
}

export const listScripts = () => apiFetch<{ scripts: ScriptSummary[] | string[] }>('/lua/scripts', { query: { detail: 1 } })

export const getScript = (name: string) => apiFetch<ScriptContent>('/lua/script', { query: { name } })

export const saveScript = (name: string, content: string) =>
  apiFetch<{ status?: string }>('/lua/script/save', { method: 'POST', body: { name, content } })

export const validateScript = (payload: { name?: string; content?: string }) =>
  apiFetch<ValidateResult>('/lua/script/validate', { method: 'POST', body: payload })

export const listVersions = (name: string) => apiFetch<{ versions: Version[] }>('/lua/script/versions', { query: { name } })

export const rollbackScript = (name: string, ts: number) =>
  apiFetch<{ status?: string }>('/lua/script/rollback', { method: 'POST', body: { name, ts } })

export interface InstalledPackage {
  install_name: string
  id: string
  version: string
  channel?: string
  kind?: string
  roles?: string[]
  source?: string
  trust?: string
  artifact_sha256?: string
  installed_at?: number
  modified?: boolean
  referenced_by?: string[]
}

export const listPackages = () => apiFetch<{ packages: InstalledPackage[] }>('/lua/packages')

export const packageDetail = (installName: string) =>
  apiFetch<Record<string, unknown>>(`/lua/packages/${encodeURIComponent(installName)}`)

export const detachPackage = (installName: string) =>
  apiFetch<{ status?: string }>(`/lua/packages/${encodeURIComponent(installName)}/detach`, { method: 'POST' })

export const clonePackage = (installName: string, newName: string) =>
  apiFetch<{ status?: string }>(`/lua/packages/${encodeURIComponent(installName)}/clone`, { method: 'POST', body: { new_name: newName } })

export const rollbackPackage = (installName: string, version: string) =>
  apiFetch<{ status?: string }>(`/lua/packages/${encodeURIComponent(installName)}/rollback`, { method: 'POST', body: { version } })

/** 包同步结果（POST /lua/packages/sync；dry_run 时 would_apply/would_fail 给预检）。 */
export interface SyncOutcome {
  dry_run?: boolean
  applied?: unknown[]
  would_apply?: unknown[]
  skipped?: unknown[]
  failed?: unknown[]
  would_fail?: unknown[]
  warnings?: string[]
  reloaded?: unknown[]
}

export const syncPackages = (body: { packages?: string[]; dry_run?: boolean } = {}) =>
  apiFetch<SyncOutcome>('/lua/packages/sync', { method: 'POST', body })

/** 安装前预检（sync dry_run）：不落盘，返回 would_apply / would_fail / warnings。 */
export const dryRunPackages = (idVersion: string) => syncPackages({ packages: [idVersion], dry_run: true })

/** 本地打包（POST /lua/packages/pack → .luapkg 字节流）。 */
export const packPackage = (body: {
  name: string
  id: string
  version: string
  name_label: string
  description: string
  license: string
  roles?: string[]
}) => apiFetchBlob('/lua/packages/pack', { method: 'POST', body })
