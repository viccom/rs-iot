// frontend-v2/src/stores/instances.test.ts
// T6 红→绿起点：实例 store 加载（roster/plugins/models/devreg）、保存返回一次性 token、删除级联、错误。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useInstancesStore } from './instances'
import { mockApi } from '../test/apiMock'

const roster = [
  { inst_id: 'mb1', app_code: 'modbusClient', app_type: 'south', state: 'running', app_config: { period: 2 }, devices: [{ devid: 'd1' }] },
  { inst_id: 'ext1', app_code: 'sidecarClient', app_type: 'south', host_kind: 'external', state: 'stopped', app_config: {}, devices: [] },
]

const base = () => ({
  '/inst/roster': { body: roster },
  '/plugins': { body: { sources: ['modbusClient'], sinks: [], schema_version: 1, schemas: [{ app_code: 'modbusClient', fields: [{ key: 'period', label: '采集周期(秒)', type: 'number', default: 2 }] }] } },
  '/devmodels': { body: {} },
  '/devreg': { body: {} },
})

describe('instances store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('加载：roster/plugins schema/models/devreg 均就绪，schema 后端优先', async () => {
    mockApi(base())
    const s = useInstancesStore()
    await s.load()
    expect(s.error).toBe('')
    expect(s.rows).toHaveLength(2)
    expect(s.schemaFor('modbusClient')![0].label).toBe('采集周期(秒)')
    expect(s.roleCounts.collect).toBe(1)
    expect(s.roleCounts.external).toBe(1)
  })

  it('保存外部实例：透传一次性 plugin_token', async () => {
    mockApi({ ...base(), '/inst/set': { body: { status: 'ok', plugin_token: 'tok-1' } } })
    const s = useInstancesStore()
    const token = await s.save('ext1', { inst_id: 'ext1', app_code: 'sidecarClient', app_type: 'south' })
    expect(token).toBe('tok-1')
  })

  it('删除返回 status=deleted 并刷新列表', async () => {
    const fetchMock = mockApi({ ...base(), '/inst/delete': { body: { status: 'deleted' } } })
    const s = useInstancesStore()
    await s.remove('mb1')
    expect(fetchMock.mock.calls.some((c) => String(c[0]).includes('/inst/delete'))).toBe(true)
  })

  it('启停失败：错误可读（含服务端 message）', async () => {
    mockApi({ ...base(), '/startinst': { status: 409, body: { error: { code: 'already_running', message: '实例已在运行' } } } })
    const s = useInstancesStore()
    const err = (await s.start('mb1').catch((e) => e as Error)) as Error
    expect(err.message).toBe('实例已在运行')
  })
})

describe('FIX2 instances store applyState（SSE state 帧）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('按 inst_id 更新 roster 的运行态，rows 随之变化；未知实例不新增', async () => {
    mockApi(base())
    const s = useInstancesStore()
    await s.load()
    s.applyState({ inst_id: 'mb1', state: 'stopped' })
    expect(s.roster.find((r) => r.inst_id === 'mb1')!.state).toBe('stopped')
    expect(s.rows.find((r) => r.inst_id === 'mb1')!.stateLabel).toBe('已停止')
    s.applyState({ inst_id: 'nope', state: 'running' })
    expect(s.roster).toHaveLength(2)
  })
})
