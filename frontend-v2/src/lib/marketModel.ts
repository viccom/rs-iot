// frontend-v2/src/lib/marketModel.ts
// 云端市场纯逻辑（AUV2-T11）：两市场不混排、子类型 chips、状态计算与计数。

export interface ScriptItem {
  id: string
  publisher: string
  kind: string
  version: string
  channel: string
  roles: string[]
  size: number
  installed: boolean
  installed_version: string | null
  allowed: boolean
}

export interface ModelItem {
  model_code: string
  model_id: string
  revision: number
  vendor_id: string
  vendor: string
  category_id: string
  category: string
  points: number
  synced: boolean
  name?: string
  desc?: string
}

export type ScriptStatus = '已安装' | '可升级' | '未安装' | '未授权'
export type ModelStatus = '已安装' | '未安装'

export function scriptStatus(s: ScriptItem): ScriptStatus {
  if (!s.allowed) return '未授权'
  if (!s.installed) return '未安装'
  return s.installed_version && s.installed_version !== s.version ? '可升级' : '已安装'
}

export function modelStatus(m: ModelItem): ModelStatus {
  return m.synced ? '已安装' : '未安装'
}

export interface Subtype {
  value: string
  label: string
  count: number
}

export function scriptSubtypes(items: ScriptItem[]): Subtype[] {
  const counts: Record<string, number> = {}
  for (const s of items) for (const r of s.roles ?? []) counts[r] = (counts[r] ?? 0) + 1
  return [
    { value: 'all', label: '全部', count: items.length },
    ...Object.keys(counts).sort().map((r) => ({ value: r, label: r, count: counts[r] })),
  ]
}

export function modelSubtypes(items: ModelItem[]): Subtype[] {
  const counts: Record<string, number> = {}
  for (const m of items) counts[m.category] = (counts[m.category] ?? 0) + 1
  return [
    { value: 'all', label: '全部', count: items.length },
    ...Object.keys(counts).sort().map((c) => ({ value: c, label: c, count: counts[c] })),
  ]
}

export function countBy(statuses: string[]): Record<string, number> {
  const out: Record<string, number> = { 全部: statuses.length }
  for (const s of statuses) out[s] = (out[s] ?? 0) + 1
  return out
}

export function sortItems<T extends { name?: string; id?: string; model_code?: string; version?: string }>(
  items: T[],
  by: 'name' | 'version',
): T[] {
  const label = (x: T) => x.name || x.id || x.model_code || ''
  return [...items].sort((a, b) => (by === 'name' ? label(a).localeCompare(label(b)) : (a.version ?? '').localeCompare(b.version ?? '')))
}
