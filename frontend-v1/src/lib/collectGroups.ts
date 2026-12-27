// frontend/src/lib/collectGroups.ts
// 采集组健康行派生（T1.5）：stat `extra.collect_groups` → 按组名排序的展示行。
// 纯函数便于单测；旧后端无该字段时返回空数组（优雅降级）。
import type { InstanceHealth } from '../types'

/** 单组展示行（缺失/非法字段按 0 降级）。 */
export interface CollectGroupRow {
  name: string
  intervalMs: number
  tickCount: number
  failCount: number
  lastDurationMs: number
}

/** 采集组行（按组名排序）；无 `collect_groups` 返回空数组。 */
export function collectGroupRows(health?: InstanceHealth | null): CollectGroupRow[] {
  const groups = health?.collect_groups
  if (!groups) return []
  return Object.entries(groups)
    .map(([name, g]) => ({
      name,
      intervalMs: num(g?.interval_ms),
      tickCount: num(g?.tick_count),
      failCount: num(g?.fail_count),
      lastDurationMs: num(g?.last_duration_ms),
    }))
    .sort((a, b) => a.name.localeCompare(b.name))
}

function num(v: unknown): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : 0
}
