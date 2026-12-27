// frontend/src/stores/pluginSchema.test.ts
// V2G-G5：后端 schema 优先、形状版本不符/请求失败回退本地镜像。
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'
import { usePluginSchemaStore } from './pluginSchema'
import { schemaFor, defaultAppConfig } from '../lib/pluginSchemas'

function stubFetch(resp: { ok: boolean; status: number; body?: unknown }) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => ({
      ok: resp.ok,
      status: resp.status,
      json: async () => resp.body,
      text: async () => JSON.stringify(resp.body ?? ''),
    }) as unknown as Response),
  )
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.stubGlobal('document', { hidden: false, addEventListener: () => {}, removeEventListener: () => {} })
  // apiFetch 经 useAuthStore 读 localStorage（vitest 默认 node 环境无此 API）。
  const store = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  })
})
afterEach(() => vi.unstubAllGlobals())

describe('pluginSchema store（V2G-G5 后端 schema 优先）', () => {
  it('load 拉取后端 schema；schemaFor 优先用后端字段表', async () => {
    stubFetch({
      ok: true,
      status: 200,
      body: {
        sources: ['modbusClient'],
        sinks: [],
        schema_version: 1,
        schemas: [{ app_code: 'modbusClient', fields: [{ key: 'endpoint', label: '后端端点', type: 'string' }] }],
      },
    })
    const s = usePluginSchemaStore()
    await s.load()
    expect(s.loaded).toBe(true)
    expect(s.remoteSchemaFor('modbusClient')?.[0]?.label).toBe('后端端点')
    // schemaFor 传入 remote 时优先后端（本地镜像的 modbus 首字段是 kind）。
    expect(schemaFor('modbusClient', s.remote)[0].key).toBe('endpoint')
    // 未传 remote → 本地镜像（首字段 kind）。
    expect(schemaFor('modbusClient')[0].key).toBe('kind')
    // defaultAppConfig 同样后端优先（后端无 default → 空）。
    expect(defaultAppConfig('modbusClient', s.remote)).toEqual({})
    expect(defaultAppConfig('modbusClient')).toHaveProperty('kind', 'tcp')
  })

  it('schema_version 不识别 → 忽略后端 schema（前端回退本地镜像）', async () => {
    stubFetch({
      ok: true,
      status: 200,
      body: {
        sources: [], sinks: [], schema_version: 999,
        schemas: [{ app_code: 'modbusClient', fields: [{ key: 'x', label: 'x', type: 'string' }] }],
      },
    })
    const s = usePluginSchemaStore()
    await s.load()
    expect(s.remote).toBeNull()
    expect(schemaFor('modbusClient', s.remote)[0].key).toBe('kind')
  })

  it('请求失败/非 JSON → 静默回落本地镜像，不抛错', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => { throw new Error('network') }))
    const s = usePluginSchemaStore()
    await expect(s.load()).resolves.toBeUndefined()
    expect(s.loaded).toBe(false)  // 失败不置 loaded → 下次可重试
    expect(s.remote).toBeNull()
    expect(schemaFor('luaClient', s.remote).length).toBeGreaterThan(0)
  })

  it('重复 load 只打一次后端（loaded 短路）', async () => {
    const fetchSpy = vi.fn(async () => ({
      ok: true, status: 200, json: async () => ({ sources: [], sinks: [], schema_version: 1, schemas: [] }),
    }) as unknown as Response)
    vi.stubGlobal('fetch', fetchSpy)
    const s = usePluginSchemaStore()
    await s.load()
    expect(s.loaded).toBe(true)
    await s.load()
    expect(fetchSpy).toHaveBeenCalledTimes(1)  // 成功后 loaded 短路
  })
})
