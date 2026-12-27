// frontend-v2/src/lib/integrationsModel.test.ts
import { describe, expect, it } from 'vitest'
import { actionView, colLabel, configPayload, configFormKeys, configSubmitKeys, flattenFields, kvRowsOf, panelLabel, panelList, panelType, sanitizeConfigValues, stateView, tableColumns, tableRowsOf, tunnelSubdomain } from './integrationsModel'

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
  it('RV-02：白名单过滤脱敏回显键（*_configured）只保留 schema 字段 + secrets + clear_*', () => {
    const manifest = {
      id: 'mole',
      config_schema: [{ section: '连接', fields: [{ key: 'server', label: '服务端', type: 'string' }] }],
      secrets: ['server_token'],
    }
    expect(configFormKeys(manifest)).toEqual(['server', 'server_token'])
    expect([...configSubmitKeys(manifest)]).toEqual(['server', 'server_token', 'clear_server_token'])
    expect(configSubmitKeys(manifest).has('server_token_configured')).toBe(false)
    const raw = { server: 'wss://a', server_token: '', server_token_configured: true, stray: 1 }
    expect(sanitizeConfigValues(raw, manifest)).toEqual({ server: 'wss://a', server_token: '' })
    expect(configPayload(raw, { clear_server_token: true }, configSubmitKeys(manifest))).toEqual({
      server: 'wss://a',
      clear_server_token: true,
    })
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

describe('FIX2 集成面板：manifest.panels 是 PanelSpec[]，按声明式类型渲染数据', () => {
  it('panelList/panelLabel/panelType 兼容对象与字符串两种入口', () => {
    const panels = [
      { id: 'tunnels', label: '隧道', type: 'table', endpoint: '/api/v1/integrations/{id}/view/tunnels' },
      { id: 'config', label: '生效配置', type: 'kv', endpoint: '/x' },
    ]
    expect(panelList(panels).map((x) => x.id)).toEqual(['tunnels', 'config'])
    expect(panelLabel(panels[0])).toBe('隧道')
    expect(panelType(panels[0])).toBe('table')
    expect(panelType(panels[1])).toBe('kv')
    expect(panelLabel('tunnels')).toBe('tunnels')
    expect(panelType('tunnels')).toBe('table')
    expect(panelList(undefined)).toEqual([])
  })

  it('tableRowsOf：识别 tunnels/peers/routes/items 与首个数组值；object-map 归一为行', () => {
    expect(tableRowsOf({ tunnels: [{ name: 'a', domain: 'x' }], state: 'ok' })).toEqual([{ name: 'a', domain: 'x' }])
    expect(tableRowsOf({ peers: [{ name: 'p1' }], instance: 'default.toml' })).toEqual([{ name: 'p1' }])
    expect(tableRowsOf({ rows: [1] })).toEqual([])
    expect(tableRowsOf({ peers: { p1: { ip: '10.0.0.1' } }, instance: 'i' })).toEqual([{ name: 'p1', ip: '10.0.0.1' }])
    expect(tableRowsOf(null)).toEqual([])
    expect(tableRowsOf({ config_toml: '[instance]' })).toEqual([])
  })

  it('tableColumns 按键并集保序；colLabel 给常见列中文名', () => {
    const rows = [{ name: 'a', domain: 'x', extra: 1 }, { name: 'b', state: 'ok' }]
    expect(tableColumns(rows)).toEqual(['name', 'domain', 'extra', 'state'])
    expect(colLabel('name')).toBe('名称')  // 隧道面板列名在视图侧覆写为「隧道」
    expect(colLabel('unknown_col')).toBe('unknown_col')
  })

  it('kvRowsOf：标量转可读文本，跳过对象/数组', () => {
    expect(kvRowsOf({ instance: 'default.toml', config_toml: '[instance]', enabled: true, nested: {} })).toEqual([
      { key: 'instance', value: 'default.toml' },
      { key: 'config_toml', value: '[instance]' },
      { key: 'enabled', value: 'true' },
    ])
  })

  it('tunnelSubdomain：优先 expected_host_prefix，其次第一条隧道 domain', () => {
    expect(tunnelSubdomain({ expected_host_prefix: 'rsiot-eiot1.px.metme.top', tunnels: [] })).toBe('rsiot-eiot1.px.metme.top')
    expect(tunnelSubdomain({ tunnels: [{ name: 'a', domain: 'rsiot-x.px.metme.top' }] })).toBe('rsiot-x.px.metme.top')
    expect(tunnelSubdomain(null)).toBe('')
  })
})
