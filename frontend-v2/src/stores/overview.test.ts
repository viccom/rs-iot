// frontend-v2/src/stores/overview.test.ts
// T5 红→绿起点：总览 store 的加载/成功/空态/失败三路径 + spark 累积。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useOverviewStore } from './overview'
import { mockApi } from '../test/apiMock'

const base = () => ({
  '/sysstatus': { body: { status: 'ok', dbsize: 10, history: { enabled: true, engine: 'ok', series: 5 } } },
  '/inst/roster': {
    body: [
      { inst_id: 'mb1', app_code: 'modbusClient', app_type: 'south', state: 'running', app_config: { period: 2 }, devices: [{ devid: 'd1' }] },
      { inst_id: 'mb2', app_code: 'modbusClient', app_type: 'south', state: 'stopped', app_config: { period: 2 }, devices: [] },
    ],
  },
  '/alarms': { body: [{ key: 'k1', level: 'error', source: 's', message: 'm', ts: '2026-12-26T01:00:00Z' }] },
  '/rtdata/summary': { body: { staleness_secs: 30, devices: [{ devid: 'd1', points: 10, online: true, values: {} }] } },
  '/lua/packages': { body: { packages: [] } },
})

describe('overview store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('成功：KPI/链路/告警/实例四处映射就绪，loading 复位', async () => {
    mockApi(base())
    const s = useOverviewStore()
    await s.load()
    expect(s.loading).toBe(false)
    expect(s.error).toBe('')
    const byKey = Object.fromEntries(s.metrics.kpis.map((k) => [k.key, k]))
    expect(byKey.instances.value).toBe('1')
    expect(byKey.instances.unit).toBe('/ 2 运行')
    expect(byKey.points.value).toBe('10')
    expect(byKey.alarms.value).toBe('1')
    expect(s.metrics.chain).toHaveLength(4)
    expect(s.metrics.alarmRows[0].level).toBe('P1')
    expect(s.metrics.instanceRows[0].inst_id).toBe('mb1')
  })

  it('空数据：计数为 0，空态标志可用（不抛错）', async () => {
    mockApi({
      '/sysstatus': { body: { status: 'ok' } },
      '/inst/roster': { body: [] },
      '/alarms': { body: [] },
      '/rtdata/summary': { body: { staleness_secs: 30, devices: [] } },
      '/lua/packages': { body: { packages: [] } },
    })
    const s = useOverviewStore()
    await s.load()
    expect(s.error).toBe('')
    const byKey = Object.fromEntries(s.metrics.kpis.map((k) => [k.key, k]))
    expect(byKey.points.value).toBe('0')
    expect(s.metrics.alarmRows).toEqual([])
    expect(s.metrics.instanceRows).toEqual([])
  })

  it('失败：错误消息可行动（含服务端文案），不残留旧数据为"成功"', async () => {
    mockApi({ ...base(), '/sysstatus': { status: 500, body: 'lux down' } })
    const s = useOverviewStore()
    await s.load()
    expect(s.loading).toBe(false)
    expect(s.error).toContain('lux down')
    expect(s.data).toBeNull()
  })

  it('刷新失败：保留上次成功数据（仅标记 error），不清空已显示总览', async () => {
    mockApi(base())
    const s = useOverviewStore()
    await s.load()
    expect(s.data).not.toBeNull()
    mockApi({ ...base(), '/sysstatus': { status: 500, body: 'lux down' } })
    await s.load(true)
    expect(s.error).toContain('lux down')
    expect(s.data).not.toBeNull()
    expect(s.metrics.kpis.length).toBeGreaterThan(0)
  })

  it('总览活跃告警最多展示 2 条（alarmTotal 保留总数）', async () => {
    mockApi({
      ...base(),
      '/alarms': { body: [
        { key: 'k1', level: 'error', source: 's', message: 'm1', ts: '2026-12-26T01:00:01Z' },
        { key: 'k2', level: 'warn', source: 's', message: 'm2', ts: '2026-12-26T01:00:02Z' },
        { key: 'k3', level: 'info', source: 's', message: 'm3', ts: '2026-12-26T01:00:03Z' },
      ] },
    })
    const s = useOverviewStore()
    await s.load()
    expect(s.metrics.alarmRows).toHaveLength(2)
    expect(s.metrics.alarmRows.map((r) => r.key)).toEqual(['k3', 'k2'])
    expect(s.metrics.alarmTotal).toBe(3)
  })

  it('spark：每次成功加载追加点位总量，最多保留 12 个', async () => {
    mockApi(base())
    const s = useOverviewStore()
    // RV-31：load() 走 5s TTL 缓存；显式刷新用 force=true
    for (let i = 0; i < 14; i++) await s.load(true)
    expect(s.spark).toHaveLength(12)
    expect(s.spark[0]).toBe(10)
  })
})

describe('FIX2 overview store applyInstanceState（SSE state 帧）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('更新 data.roster 的 state 后 metrics 实例 KPI/状态行随之更新', async () => {
    mockApi(base())
    const s = useOverviewStore()
    await s.load()
    s.applyInstanceState('mb1', 'stopped')
    const byKey = Object.fromEntries(s.metrics.kpis.map((k) => [k.key, k]))
    expect(byKey.instances.value).toBe('0')
    expect(byKey.instances.unit).toBe('/ 2 运行')
    expect(s.metrics.instanceRows.find((r) => r.inst_id === 'mb1')!.stateLabel).toBe('已停止')
  })
})
