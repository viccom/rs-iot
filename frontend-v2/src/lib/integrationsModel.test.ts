// frontend-v2/src/lib/integrationsModel.test.ts
import { describe, expect, it } from 'vitest'
import { actionView, configPayload, flattenFields, stateView } from './integrationsModel'

describe('stateView：集成状态语义', () => {
  it('running/not_configured/offline 等映射中文与色调', () => {
    expect(stateView('running')).toEqual({ label: '运行中', tone: 'ok' })
    expect(stateView('degraded')).toEqual({ label: '降级', tone: 'warn' })
    expect(stateView('offline')).toEqual({ label: '离线', tone: 'bad' })
    expect(stateView('not_configured')).toEqual({ label: '未配置', tone: 'off' })
    expect(stateView('auth_failed')).toEqual({ label: '鉴权失败', tone: 'bad' })
  })
})

describe('flattenFields：manifest config_schema', () => {
  it('按 section 摊平字段，保留 help/options/required', () => {
    const schema = [
      { section: '连接', fields: [{ key: 'server', label: '服务端', type: 'string', required: true, default: 'wss://x' }] },
      { section: '隧道', fields: [{ key: 'subdomain', label: '子域名', type: 'string', help: '前缀' }] },
    ]
    const flat = flattenFields(schema)
    expect(flat.map((f) => f.key)).toEqual(['server', 'subdomain'])
    expect(flat[0].section).toBe('连接')
    expect(flat[0].default).toBe('wss://x')
    expect(flat[1].help).toBe('前缀')
  })
})

describe('configPayload：secret 只写、留空保持、显式清除', () => {
  it('空 secret 不出现在载荷；clear_* 显式传 true', () => {
    const p = configPayload({ server: 'wss://a', server_token: '', node_token: 'tok', subdomain: 'edge' }, { clear_server_token: true })
    expect(p).toEqual({ server: 'wss://a', node_token: 'tok', subdomain: 'edge', clear_server_token: true })
  })
})

describe('actionView：动作可用性与危险动作', () => {
  it('available=false 时给出原因；危险动作标记', () => {
    expect(actionView({ id: 'start', label: '启动', available: false, reason: '未配置服务端' })).toEqual({
      id: 'start',
      label: '启动',
      available: false,
      reason: '未配置服务端',
      danger: false,
    })
    expect(actionView({ id: 'stop', label: '停止', available: true, danger: true } as never).danger).toBe(true)
  })
})
