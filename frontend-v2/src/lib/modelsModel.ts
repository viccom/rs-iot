// frontend-v2/src/lib/modelsModel.ts
// 设备模型/设备注册纯逻辑（AUV2-T9）：来源徽标、引用计数、复刻去 provenance、可编辑判定。
import type { DeviceEntry, DeviceModel } from './devmeta'
import { isPlatformManaged, revisionOf } from './devmeta'

export interface ModelRow {
  model_id: string
  name: string
  source: '平台托管' | '本地'
  managed: boolean
  revision: number | null
  points: number
  refs: number
  protocol: string
}

/** `GET /sync/status` 条目（`src/model/sync.rs:129` ManagedModelStatus；响应 `{models:[...]}`）。 */
export interface ManagedModelStatus {
  model_id: string
  source?: string
  source_id?: string
  source_version?: string
  source_revision?: number
  projection?: string
  synced_at?: number
  content_hash?: string
  source_url?: string
}

export interface SyncInfo {
  connected: boolean
  projection: string
  lastSync: number | null
  managed: number
}

/**
 * 从 `/sync/status` 的真实响应派生同步状态条（FIX2/C1）：REST 只回 `{models:[...]}`，
 * 没有顶层 connected/projection/last_sync——这里按条目汇总：
 * connected = 请求成功；projection = 首个条目的 projection；lastSync = 最大 synced_at。
 */
export function deriveSyncInfo(ok: boolean, models: ManagedModelStatus[] | undefined | null): SyncInfo {
  const list = models ?? []
  let last = 0
  for (const m of list) if (typeof m.synced_at === 'number' && m.synced_at > last) last = m.synced_at
  const projection = list.find((m) => m.projection)?.projection ?? ''
  return { connected: ok, projection, lastSync: last || null, managed: list.length }
}

export function buildModelRows(
  models: Record<string, DeviceModel>,
  devreg: Record<string, DeviceEntry>,
  sync?: ManagedModelStatus[],
): ModelRow[] {
  const refs: Record<string, number> = {}
  for (const d of Object.values(devreg)) refs[d.model] = (refs[d.model] ?? 0) + 1
  const syncMap: Record<string, ManagedModelStatus> = {}
  for (const s of sync ?? []) syncMap[s.model_id] = s
  return Object.values(models)
    .map((m) => ({
      model_id: m.model_id,
      name: m.name ?? m.model_id,
      source: isPlatformManaged(m) ? ('平台托管' as const) : ('本地' as const),
      managed: isPlatformManaged(m),
      revision: syncMap[m.model_id]?.source_revision ?? revisionOf(m.model_id),
      points: m.tags?.length ?? 0,
      refs: refs[m.model_id] ?? 0,
      protocol: m.protocol ?? '—',
    }))
    .sort((a, b) => Number(a.managed) - Number(b.managed) || a.model_id.localeCompare(b.model_id))
}

/** 复刻为本地：新 model_id（默认 <source>-local）、去 provenance；不可改源。 */
export function clonePayload(model: DeviceModel, newId?: string): DeviceModel {
  const id = newId || `${model.model_id}-local`
  return { ...model, model_id: id, provenance: null }
}

/** 编辑提交前的最小校验（devmeta.validateModel 的轻包装，返回首条错误）。 */
export function firstError(errors: string[]): string {
  return errors[0] ?? ''
}

export interface DevregRow {
  devid: string
  model: string
  params: string
  desc: string
  /** 归属实例（从 roster 设备绑定反查；FIX4）。 */
  inst: string
  /** 最近采到（Unix 秒，来自 rtdata/summary；缺省 undefined）。 */
  last_ts?: number
}

export function buildDevregRows(
  devreg: Record<string, DeviceEntry>,
  roster: { inst_id: string; devices?: { devid: string }[] }[] = [],
  summary: { devid: string; last_ts?: number }[] = [],
): DevregRow[] {
  const instOf: Record<string, string> = {}
  for (const r of roster) for (const d of r.devices ?? []) if (!instOf[d.devid]) instOf[d.devid] = r.inst_id
  const tsOf: Record<string, number | undefined> = {}
  for (const s of summary) tsOf[s.devid] = s.last_ts
  return Object.values(devreg)
    .map((d) => ({
      devid: d.devid,
      model: d.model,
      params: JSON.stringify(d.params ?? {}),
      desc: d.desc ?? '',
      inst: instOf[d.devid] ?? '—',
      last_ts: tsOf[d.devid],
    }))
    .sort((a, b) => a.devid.localeCompare(b.devid))
}

/** 模型表单下拉选项（原型 MFCATS / MFPROTOS；已有自定义值由表单自行并入）。 */
export const MODEL_CATEGORIES = ['electric-meter', 'water-meter', 'gas-meter', 'plc', 'sensor', 'power-quality', 'other']
export const MODEL_PROTOCOLS = ['Modbus TCP', 'Modbus RTU', 'OPC UA', 'S7', 'DL/T645', 'Lua 自定义']

/** 可批量升级的候选：同 model_code 不同 revision（platform 约定 model_id = code@rev）。 */
export function upgradeCandidates(devreg: Record<string, DeviceEntry>, models: Record<string, DeviceModel>): number {
  const codes = new Set<string>()
  for (const d of Object.values(devreg)) {
    const code = d.model.split('@')[0]
    codes.add(code)
  }
  let n = 0
  for (const code of codes) {
    const revs = Object.keys(models).filter((id) => id.split('@')[0] === code)
    if (revs.length > 1) n++
  }
  return n
}
