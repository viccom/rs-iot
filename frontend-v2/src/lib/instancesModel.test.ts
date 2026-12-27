// frontend-v2/src/lib/instancesModel.test.ts
// T6 红→绿起点：角色/协议族/筛选、批量生成、schema 回退、InstConfig 组装。
import { describe, expect, it } from 'vitest'
import {
  appsForRole,
  bindDefaults,
  buildRows,
  defaultParams,
  expandBatch,
  familyCounts,
  familyOf,
  findDuplicateDevids,
  filterRows,
  resolveFields,
  roleOf,
  roleOfApp,
  toInstConfig,
  traceStatusText,
  traceRemainingSecs,
  traceKindOf,
  traceSupport,
} from './instancesModel'
import type { RosterEntry } from '../api/overview'
import type { PluginField } from './pluginSchemas'

const inst = (over: Partial<RosterEntry>): RosterEntry => ({
  inst_id: 'i',
  app_code: 'modbusClient',
  app_type: 'south',
  state: 'running',
  app_config: {},
  devices: [],
  ...over,
})

describe('roleOf：五类角色（设计标准 §6.3）', () => {
  it('采集/加工/北向/外部插件/系统', () => {
    expect(roleOf(inst({ app_code: 'modbusClient' }))).toBe('collect')
    expect(roleOf(inst({ app_code: 'luaTransform' }))).toBe('transform')
    expect(roleOf(inst({ app_code: 'luaNorth', app_type: 'north' }))).toBe('north')
    expect(roleOf(inst({ app_code: 'sidecarClient', host_kind: 'external' }))).toBe('external')
    expect(roleOf(inst({ app_code: 'selfMonitor' }))).toBe('system')
  })
})

describe('familyOf：采集协议族（chip 过滤）', () => {
  it('modbus/opcua/siemens/iec/meter/script；无 chip 的插件返回 null', () => {
    expect(familyOf('modbusClient')).toBe('modbus')
    expect(familyOf('opcuaClient')).toBe('opcua')
    expect(familyOf('s7Client')).toBe('siemens')
    expect(familyOf('iec104Client')).toBe('iec')
    expect(familyOf('dlt645Client')).toBe('meter')
    expect(familyOf('dlmsClient')).toBe('meter')
    expect(familyOf('luaClient')).toBe('script')
    expect(familyOf('dataSim')).toBe('script')
    expect(familyOf('eipClient')).toBeNull()
  })
})

describe('filterRows：角色 Tab + 协议族 + 状态 + 关键字', () => {
  const roster = [
    inst({ inst_id: 'mb_gateway', app_code: 'modbusClient', app_config: { endpoint: '10.0.0.5:502', period: 2 } }),
    inst({ inst_id: 'ua_meters', app_code: 'opcuaClient', state: 'stopped', app_config: { endpoint: 'opc.tcp://10.0.0.9:4840' } }),
    inst({ inst_id: 'cx_power', app_code: 'luaTransform' }),
    inst({ inst_id: 'mqtt_out', app_code: 'luaNorth', app_type: 'north' }),
  ]
  const rows = buildRows(roster)

  it('表格行带目标/周期/状态语义', () => {
    expect(rows.find((r) => r.inst_id === 'mb_gateway')!.target).toBe('10.0.0.5:502')
    expect(rows.find((r) => r.inst_id === 'mb_gateway')!.period).toBe('2s')
    expect(rows.find((r) => r.inst_id === 'ua_meters')!.stateLabel).toBe('已停止')
    expect(rows.find((r) => r.inst_id === 'ua_meters')!.tone).toBe('off')
    expect(rows.find((r) => r.inst_id === 'mqtt_out')!.period).toBe('—')
  })

  it('按角色/协议族/状态/关键字组合过滤', () => {
    expect(filterRows(rows, { role: 'collect', family: 'all', state: 'all', q: '' })).toHaveLength(2)
    expect(filterRows(rows, { role: 'collect', family: 'modbus', state: 'all', q: '' }).map((r) => r.inst_id)).toEqual(['mb_gateway'])
    expect(filterRows(rows, { role: 'collect', family: 'all', state: 'stopped', q: '' }).map((r) => r.inst_id)).toEqual(['ua_meters'])
    expect(filterRows(rows, { role: 'collect', family: 'all', state: 'all', q: 'opc.tcp' }).map((r) => r.inst_id)).toEqual(['ua_meters'])
    expect(filterRows(rows, { role: 'north', family: 'all', state: 'all', q: '' }).map((r) => r.inst_id)).toEqual(['mqtt_out'])
    expect(filterRows(rows, { role: 'transform', family: 'all', state: 'all', q: '' })).toHaveLength(1)
  })
})

describe('expandBatch：{n} 递增 + 地址块按步长递增', () => {
  it('devid 用 {n} 展开，stepParams 按步长累加，普通参数不递增', () => {
    const out = expandBatch({
      pattern: 'dev_wm{n}',
      count: 3,
      start: 1,
      params: { hbase: 0, io: 5 },
      stepParams: ['hbase'],
      step: 100,
    })
    expect(out.map((d) => d.devid)).toEqual(['dev_wm1', 'dev_wm2', 'dev_wm3'])
    expect(out.map((d) => d.params.hbase)).toEqual([0, 100, 200])
    expect(out.every((d) => d.params.io === 5)).toBe(true)
  })

  it('count/step 边界：count 0 → 空；start 可非 1', () => {
    expect(expandBatch({ pattern: 'x{n}', count: 0, start: 1, params: {}, stepParams: [], step: 1 })).toEqual([])
    const out = expandBatch({ pattern: 'x{n}', count: 2, start: 10, params: {}, stepParams: [], step: 1 })
    expect(out.map((d) => d.devid)).toEqual(['x10', 'x11'])
  })
})

describe('resolveFields：后端 schema 优先、本地镜像回退、否则 JSON 文本框', () => {
  const remote = { modbusClient: [{ key: 'endpoint', label: 'TCP 端点', type: 'string' as const }] }
  it('后端下发优先；本地有则本地；都没有返回 null', () => {
    expect(resolveFields('modbusClient', remote)![0].label).toBe('TCP 端点')
    expect(resolveFields('opcuaClient', remote)!.some((f) => f.key === 'endpoint')).toBe(true)
    expect(resolveFields('eipClient', remote)).toBeNull()
    expect(resolveFields('modbusClient', null)).not.toBeNull()
  })
})

describe('toInstConfig：表单 → InstConfig（app_type 由角色决定）', () => {
  it('北向填 north，其余 south；保留 devices 与 app_config', () => {
    const north = toInstConfig({
      inst_id: 'mq1',
      inst_name: 'MQTT',
      app_code: 'luaNorth',
      role: 'north',
      auto_start: true,
      app_config: { broker: 'tcp://x:1883' },
      devices: [],
    })
    expect(north.app_type).toBe('north')
    expect(north.app_config).toEqual({ broker: 'tcp://x:1883' })

    const south = toInstConfig({
      inst_id: 'mb1',
      inst_name: '',
      app_code: 'modbusClient',
      role: 'collect',
      auto_start: false,
      app_config: { period: 2 },
      devices: [{ devid: 'devA', bind: { slave_id: '1' } }],
    })
    expect(south.app_type).toBe('south')
    expect(south.devices).toHaveLength(1)
  })
})

describe('FIX1/A1 resolveFields：后端 schema 字段类型归一化', () => {
  it('stringarray → string[]（后端 FieldType rename_all=lowercase），其余原样，不改原对象', () => {
    const remote: Record<string, PluginField[]> = {
      luaTransform: [
        { key: 'subscribe', label: '订阅模式', type: 'stringarray' as unknown as PluginField['type'] },
        { key: 'period', label: '周期', type: 'number' },
      ],
    }
    const fields = resolveFields('luaTransform', remote)!
    expect(fields.map((f) => f.type)).toEqual(['string[]', 'number'])
    expect(remote.luaTransform[0].type as unknown as string).toBe('stringarray')
  })

  it('无后端 schema 时回落本地镜像（本地镜像本身即 string[]）', () => {
    const local = resolveFields('luaTransform', null)!
    expect(local.find((f) => f.key === 'subscribe')?.type).toBe('string[]')
  })
})

describe('FIX1/A2 bindDefaults：按模型新建设备的绑定默认值（原型 bindDefaults）', () => {
  it('collect_group=group1、interval_ms=period×1000；Modbus/645 族带 slave_id（取 app_config，缺省 1）', () => {
    expect(bindDefaults('modbusClient', { period: 2, slave_id: 3 })).toEqual({
      slave_id: '3',
      collect_group: 'group1',
      interval_ms: '2000',
    })
    expect(bindDefaults('dlt645Client', {})).toEqual({ slave_id: '1', collect_group: 'group1', interval_ms: '1000' })
  })

  it('非 Modbus 族不带 slave_id；period 非法时按 1s', () => {
    expect(bindDefaults('opcuaClient', { period: 1 })).toEqual({ collect_group: 'group1', interval_ms: '1000' })
    expect(bindDefaults('luaClient', { period: 'x' })).toEqual({ collect_group: 'group1', interval_ms: '1000' })
  })
})

describe('FIX3 实例列表/表单纯逻辑', () => {
  it('roleOfApp：按 app_code 归角色（新建设备表单插件下拉按角色过滤）', () => {
    expect(roleOfApp('modbusClient')).toBe('collect')
    expect(roleOfApp('luaClient')).toBe('collect')
    expect(roleOfApp('luaTransform')).toBe('transform')
    expect(roleOfApp('luaNorth')).toBe('north')
    expect(roleOfApp('sidecarClient')).toBe('external')
    expect(roleOfApp('selfMonitor')).toBe('system')
  })

  it('appsForRole：采集取 sources 里 collect 类；北向取 sinks；外部为空（自由填 app_code）', () => {
    const sources = ['modbusClient', 'luaTransform', 'selfMonitor', 'opcuaClient', 'dataSim']
    const sinks = ['luaNorth', 'mqttSink']
    expect(appsForRole('collect', sources, sinks)).toEqual(['dataSim', 'luaClient', 'modbusClient', 'opcuaClient', 's7Client'].filter((x) => sources.includes(x)))
    expect(appsForRole('collect', sources, sinks)).toEqual(['dataSim', 'modbusClient', 'opcuaClient'])
    expect(appsForRole('transform', sources, sinks)).toEqual(['luaTransform'])
    expect(appsForRole('system', sources, sinks)).toEqual(['selfMonitor'])
    expect(appsForRole('north', sources, sinks)).toEqual(['luaNorth', 'mqttSink'])
    expect(appsForRole('external', sources, sinks)).toEqual([])
  })

  it('familyCounts：采集协议族 chips 计数（含 all）', () => {
    const rows = buildRows([
      { inst_id: 'a', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [] },
      { inst_id: 'b', app_code: 'opcuaClient', app_type: 'south', state: 'running', devices: [] },
      { inst_id: 'c', app_code: 'luaTransform', app_type: 'south', state: 'running', devices: [] },
    ])
    const c = familyCounts(rows)
    expect(c.all).toBe(2)
    expect(c.modbus).toBe(1)
    expect(c.opcua).toBe(1)
    expect(c.siemens).toBe(0)
  })

  it('findDuplicateDevids：重复 ID 去重列出', () => {
    expect(findDuplicateDevids(['a', 'b', 'a', 'c', 'b', 'b'])).toEqual(['a', 'b'])
    expect(findDuplicateDevids(['a', 'b'])).toEqual([])
  })

  it('buildRows 带 inst_name 与 host_kind（列表副行/外部徽标）', () => {
    const rows = buildRows([
      { inst_id: 'ext1', inst_name: 'Python 桥接', app_code: 'sidecarClient', app_type: 'south', host_kind: 'external', state: 'stopped', devices: [] },
    ])
    expect(rows[0].inst_name).toBe('Python 桥接')
    expect(rows[0].host_kind).toBe('external')
  })
})

describe('FIX5 真实 roster 的内置 self 实例（无 app_code/app_type/host_kind）', () => {
  const self = inst({ inst_id: 'self', app_code: undefined as unknown as string, app_type: undefined as unknown as string, app_config: undefined as unknown as Record<string, unknown>, devices: undefined as unknown as [] })

  it('roleOf → system；familyOf(undefined) → null（不再 toLowerCase 崩渲染）', () => {
    expect(roleOf(self)).toBe('system')
    expect(familyOf(undefined)).toBeNull()
    expect(familyOf(null)).toBeNull()
  })

  it('buildRows/familyCounts/filterRows 对 self 不抛错：app_code 展示为 selfMonitor，归到系统 Tab', () => {
    const rows = buildRows([self, inst({ inst_id: 'mb1' })])
    const r = rows.find((x) => x.inst_id === 'self')!
    expect(r.app_code).toBe('selfMonitor')
    expect(r.role).toBe('system')
    expect(r.inst_name).toContain('自监控')
    expect(familyCounts(rows).all).toBe(1)
    expect(filterRows(rows, { role: 'system', family: 'all', state: 'all', q: '' }).map((x) => x.inst_id)).toEqual(['self'])
    expect(filterRows(rows, { role: 'collect', family: 'modbus', state: 'all', q: '' }).map((x) => x.inst_id)).toEqual(['mb1'])
  })
})

describe('FIX6 targetOf：仅内置自监控使用「本进程 · Ns」', () => {
  it('dataSim 单 period 不误标为本进程；selfMonitor 仍为本进程', () => {
    const rows = buildRows([
      { inst_id: 'sim1', app_code: 'dataSim', app_config: { period: 3 }, state: 'running' },
      { inst_id: 'self', app_config: { period: 1 }, state: 'running' },
    ] as never)
    expect(rows[0].target).toBe('—')
    expect(rows[1].target).toBe('本进程 · 1s')
  })
})

describe('AUV2-H trace 支持判定与剩余秒数', () => {
  it('仅运行中且 trace_capable 的采集实例可激活 trace', () => {
    // traceCapable 由后端 roster.trace_capable 透传（SourceEntry.trace 单一事实源）
    expect(traceSupport('collect', 'running')).toBe('ok')
    expect(traceSupport('collect', 'running', true)).toBe('ok')
    expect(traceSupport('collect', 'stopped')).toBe('not-running')
    expect(traceSupport('transform', 'running')).toBe('no-link')
    expect(traceSupport('system', 'running')).toBe('no-link')
    expect(traceSupport('collect', 'running', false)).toBe('no-raw')
    expect(traceSupport('collect', 'stopped', false)).toBe('no-raw')
  })
  it('traceKindOf：semantic 只在 roster.trace_kind 明确为 semantic 时成立（缺省/旧值按 raw）', () => {
    expect(traceKindOf('semantic')).toBe('semantic')
    expect(traceKindOf('raw')).toBe('raw')
    expect(traceKindOf('none')).toBe('raw')
    expect(traceKindOf(undefined)).toBe('raw')
  })
  it('traceRemainingSecs / traceStatusText', () => {
    expect(traceRemainingSecs(1000 + 12_100, 1000)).toBe(13)
    expect(traceRemainingSecs(1000, 2000)).toBeNull()
    expect(traceRemainingSecs(undefined, 1000)).toBeNull()
    expect(traceStatusText(false, null)).toBe('未激活')
    expect(traceStatusText(true, 42)).toBe('已激活 · 剩余 42s')
    expect(traceStatusText(true, null)).toBe('已激活')
  })
})

describe('RV-38 defaultParams / expandBatch：非数值默认值不被静默转 0', () => {
  it('数值/空/缺失默认值 → 数字；非数值字符串默认值原样保留', () => {
    const model = {
      model_id: 'm@1', vendor: null, model_no: null, category: null, desc: null,
      params: ['hbase', 'io', 'mode', 'missing'],
      param_specs: {
        hbase: { default: '100' },
        io: { default: '' },
        mode: { default: 'auto' },
      },
      tags: [],
    } as never
    expect(defaultParams(model)).toEqual({ hbase: 100, io: 0, mode: 'auto', missing: 0 })
  })
  it('expandBatch 只对数值步长参数递增，非数值字符串步长参数保持不变', () => {
    const out = expandBatch({ pattern: 'd{n}', count: 2, start: 1, params: { hbase: 0, mode: 'auto' }, stepParams: ['hbase', 'mode'], step: 100 })
    expect(out.map((d) => d.params)).toEqual([{ hbase: 0, mode: 'auto' }, { hbase: 100, mode: 'auto' }])
  })
})
