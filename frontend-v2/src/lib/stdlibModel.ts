// frontend-v2/src/lib/stdlibModel.ts
// Lua 标准库纯逻辑（AUV2-C）：版本标签、同步结果摘要、来源徽标。
import type { StdlibSyncOutcome } from '../api/scripts'

export function stdlibVersionLabel(version: string | null | undefined): string {
  return version ? `v${version}` : 'seed 内置'
}

export function stdlibSourceTone(source: string): 'ok' | 'off' {
  return source === 'synced' ? 'ok' : 'off'
}

/** 同步结果摘要（POST /lua/stdlib/sync → report / reloaded / warnings）。 */
export function stdlibSyncSummary(r: StdlibSyncOutcome | null | undefined): string {
  const rep = r?.report ?? {}
  const parts = [
    `added ${rep.added ?? 0}`,
    `updated ${rep.updated ?? 0}`,
    `removed ${rep.removed ?? 0}`,
  ]
  if (rep.version) parts.push(`version v${rep.version}`)
  const reloaded = (r?.reloaded ?? []).map((x) => `${x.inst_id ?? '?'}${x.result ? `(${x.result})` : ''}`)
  const warn = r?.warnings?.length ? ` · 警告 ${r.warnings.length} 条：${r.warnings.join('；')}` : ''
  return `report ${parts.join(' / ')} · reloaded ${reloaded.length ? reloaded.join(', ') : '无'}${warn}`
}
