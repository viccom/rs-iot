// frontend/src/lib/collectGroups.test.ts
// T1.5：采集组展示行派生单测（排序 + 非法值降级 + 缺字段降级）。
import { describe, expect, it } from 'vitest'
import { collectGroupRows } from './collectGroups'
import type { InstanceHealth } from '../types'

function health(extra: Partial<InstanceHealth> = {}): InstanceHealth {
  return {
    status: 'running',
    tick_count: 1,
    fail_count: 0,
    last_activity_ts: 0,
    last_activity_duration_ms: 0,
    last_err: '',
    ...extra,
  }
}

describe('collectGroupRows', () => {
  it('无 collect_groups 或 health 缺失 → 空数组（旧后端降级）', () => {
    expect(collectGroupRows(null)).toEqual([])
    expect(collectGroupRows(undefined)).toEqual([])
    expect(collectGroupRows(health())).toEqual([])
  })

  it('按组名排序并映射字段', () => {
    const rows = collectGroupRows(
      health({
        collect_groups: {
          slow: { interval_ms: 1000, tick_count: 2, fail_count: 1, last_duration_ms: 9 },
          fast: { interval_ms: 200, tick_count: 10, fail_count: 0, last_duration_ms: 3 },
        },
      }),
    )
    expect(rows).toEqual([
      { name: 'fast', intervalMs: 200, tickCount: 10, failCount: 0, lastDurationMs: 3 },
      { name: 'slow', intervalMs: 1000, tickCount: 2, failCount: 1, lastDurationMs: 9 },
    ])
  })

  it('缺失/非法字段按 0 降级', () => {
    const rows = collectGroupRows(
      health({
        collect_groups: {
          g: { interval_ms: Number.NaN, tick_count: -1, fail_count: 0, last_duration_ms: 5 },
        },
      }),
    )
    expect(rows[0]).toEqual({
      name: 'g',
      intervalMs: 0,
      tickCount: -1,
      failCount: 0,
      lastDurationMs: 5,
    })
  })
})
