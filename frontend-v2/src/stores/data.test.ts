// frontend-v2/src/stores/data.test.ts
// T7 红→绿起点：数据 store 加载/明细解析/下置解析归属与地址/历史批量/错误。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useDataStore } from './data'
import { mockApi } from '../test/apiMock'

const base = () => ({
  '/rtdata/summary': { body: { staleness_secs: 30, devices: [{ devid: 'devA', points: 2, last_ts: 1, online: true, values: { temp: 1 } }] } },
  '/tags': { body: { 'devA.temp': { rw: 'r' }, 'devA.sp': { rw: 'rw' } } },
  '/inst/roster': { body: [{ inst_id: 'mb1', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [{ devid: 'devA' }] }] },
  '/devmodels': { body: { 'm1': { model_id: 'm1', vendor: null, model_no: null, category: null, desc: null, params: [], tags: [{ name: 'sp', data_type: 'f32', addr: 'holding:10:f32:ABCD', props: {} }, { name: 'temp', data_type: 'f32', addr: 'holding:20:f32:ABCD', props: {} }] } } },
  '/devreg': { body: { devA: { devid: 'devA', model: 'm1', params: {}, overrides: {}, desc: null } } },
  // 真实契约：GET /rtdatas?dev_id= 返回扁平 {"<devid>.<tag>": cell}（不是嵌套 {devA:{temp}}）
  '/rtdatas': { body: { 'devA.temp': [1700000000, '10:00:00', 12.5], 'devA.sp': [1700000000, '10:00:01', null, ['bad', 'BadTimeout']] } },
  '/history/batch': { body: { results: [{ dev_id: 'devA', tag: 'temp', points: [{ ts: 1, value: 1 }, { ts: 2, value: 3 }], count: 2 }] } },
  '/command/send': { body: { status: 'ok', request_id: 'r1', acked: true } },
})

describe('data store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('加载摘要/标签/roster/模型/设备', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.load()
    expect(s.error).toBe('')
    expect(s.summary).toHaveLength(1)
    expect(s.totalPoints).toBe(2)
    expect(s.ownerOf('devA')).toBe('mb1')
  })

  it('明细解析四元组质量', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.loadDevice('devA')
    expect(s.cells.temp.quality).toBe('good')
    expect(s.cells.sp.quality).toBe('bad')
    expect(s.cells.sp.reason).toBe('BadTimeout')
  })

  it('明细按 GET /rtdatas?dev_id= 的扁平契约解析（devA.temp → temp）', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.loadDevice('devA')
    expect(Object.keys(s.cells).sort()).toEqual(['sp', 'temp'])
    expect(s.cells.temp.value).toBe(12.5)
    expect(s.cells.sp.quality).toBe('bad')
  })

  it('明细兼容旧的嵌套形状（{devA:{temp}}）——向后兼容分支', async () => {
    mockApi({
      ...base(),
      '/rtdatas': { body: { devA: { temp: [1700000000, '10:00:00', 12.5], sp: [1700000000, '10:00:01', null, ['bad', 'BadTimeout']] } } },
    })
    const s = useDataStore()
    await s.loadDevice('devA')
    expect(Object.keys(s.cells).sort()).toEqual(['sp', 'temp'])
    expect(s.cells.temp.value).toBe(12.5)
  })

  it('loadDevice 切设备先清空旧 cells（失败也不残留上一台设备字段）', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.loadDevice('devA')
    expect(Object.keys(s.cells).length).toBeGreaterThan(0)
    // 换到不存在/失败的设备：请求返回空对象，cells 应被清空而非保留 devA
    mockApi({ ...base(), '/rtdatas': { body: {} } })
    await s.loadDevice('devB')
    expect(s.cells).toEqual({})
  })

  it('下置：解析归属实例与模型地址后走 command/send', async () => {
    const fetchMock = mockApi(base())
    const s = useDataStore()
    await s.load()
    const r = await s.write('devA', 'sp', 42, true)
    expect(r?.acked).toBe(true)
    const call = fetchMock.mock.calls.find((c) => String(c[0]).includes('/command/send'))!
    const body = JSON.parse(String((call[1] as RequestInit | undefined)?.body))
    expect(body.instance).toBe('mb1')
    expect(JSON.parse(body.data)).toEqual({ tag: 'sp', value: 42 })
  })

  it('下置：模型无地址时给明确错误（不盲发）', async () => {
    mockApi({ ...base(), '/devmodels': { body: { m1: { model_id: 'm1', vendor: null, model_no: null, category: null, desc: null, params: [], tags: [] } } } })
    const s = useDataStore()
    await s.load()
    const err = (await s.write('devA', 'sp', 1, false).catch((e) => e)) as Error
    expect(err.message).toContain('协议地址')
  })

  it('历史批量结果与错误', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.runHistory([{ dev_id: 'devA', tag: 'temp', start: 0, end: 10, limit: 100 }])
    expect(s.historyResults[0].count).toBe(2)
    expect(s.historyError).toBe('')
  })

  it('刷新失败：保留上次成功摘要快照（仅标记 error）', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.load()
    expect(s.summary).toHaveLength(1)
    mockApi({ ...base(), '/rtdata/summary': { status: 500, body: 'summary down' } })
    await s.load(true)
    expect(s.error).toContain('summary down')
    expect(s.summary).toHaveLength(1)
  })
})

describe('FIX2 data store applyRtFrame（SSE rtdata 帧 → 当前设备 cells）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('loadDevice 之后 rtdata 帧命中当前设备则更新 cells；未打开设备时忽略', async () => {
    mockApi(base())
    const s = useDataStore()
    await s.load()
    s.applyRtFrame({ samples: [{ devid: 'devA', values: { temp: 99 }, ts: 1700000100 }] })
    expect(s.cells).toEqual({})
    await s.loadDevice('devA')
    s.applyRtFrame({ samples: [{ devid: 'devA', values: { temp: 99, 'devA.sp': 7 } }], ts: '2026-12-26T03:00:00Z' })
    expect(s.cells.temp.value).toBe(99)
    expect(s.cells.sp.value).toBe(7)
  })
})
