// frontend-v2/src/lib/overviewModel.test.ts
// T5 红→绿起点：总览 KPI / 数据链路 / 告警行 / 实例行的映射（纯函数）。
import { describe, expect, it } from 'vitest'
import type { OverviewData } from '../api/overview'
import { buildAlarmRows, buildChain, buildInstanceRows, buildKpis } from './overviewModel'

function data(over: Partial<OverviewData> = {}): OverviewData {
  const raw: Array<[string, string, string, string, number, string[]]> = [
    ['mb_gateway', 'modbusClient', 'south', 'running', 2, ['d1', 'd2']],
    ['ua_meters', 'opcuaClient', 'south', 'running', 2, ['u1', 'u2']],
    ['cx_power', 'luaTransform', 'south', 'running', 1, ['p1', 'p2', 'p3']],
    ['cx_water', 'luaTransform', 'south', 'running', 1, ['w1', 'w2']],
    ['cx_gas', 'luaTransform', 'south', 'running', 1, ['g1', 'g2']],
    ['data_sim', 'dataSim', 'south', 'running', 1, ['s1', 's2']],
    ['mb_backup', 'modbusClient', 'south', 'stopped', 2, ['b1']],
    ['ua_backup', 'opcuaClient', 'south', 'stopped', 2, ['b2']],
  ]
  const roster = raw.map(([inst_id, app_code, app_type, state, period, devs]) => ({
    inst_id,
    app_code,
    app_type,
    state,
    app_config: { period },
    devices: devs.map((devid) => ({ devid })),
  }))
  return {
    sys: { status: 'ok', dbsize: 42, history: { enabled: true, engine: 'ok', series: 154 } },
    roster,
    alarms: [
      { key: 'dev_gm1.flow', level: 'error', source: 'cx_gas', message: '阀门关闭但仍有流量', ts: '2026-12-26T03:00:02Z', count: 4 },
      { key: 'dev_gm2.flow', level: 'error', source: 'cx_gas', message: '阀门关闭但仍有流量', ts: '2026-12-26T03:00:01Z', count: 2 },
      { key: 'dev_em2.mismatch', level: 'warn', source: 'cx_power', message: '功率不一致', ts: '2026-12-26T02:59:59Z', count: 1 },
    ],
    summary: {
      staleness_secs: 30,
      devices: [
        { devid: 'd1', points: 27, online: true, values: {} },
        { devid: 'd2', points: 21, online: false, values: {} },
      ],
    },
    packages: [{ install_name: 'cx-power', referenced_by: ['cx_power'] }],
    ...over,
  }
}

describe('buildKpis', () => {
  it('采集实例：运行数/总数/已停止；点位总数；告警 P1/P3 计数与告警色', () => {
    const kpis = buildKpis(data(), [])
    const byKey = Object.fromEntries(kpis.map((k) => [k.key, k]))
    expect(byKey.instances.value).toBe('6')
    expect(byKey.instances.unit).toBe('/ 8 运行')
    expect(byKey.instances.trend).toBe('2 个已停止')
    expect(byKey.points.value).toBe('48')
    expect(byKey.alarms.value).toBe('3')
    expect(byKey.alarms.trend).toBe('P1 ×2 · P3 ×1')
    expect(byKey.alarms.alert).toBe(true)
  })

  it('采样吞吐 = Σ(运行中南向实例绑定设备点数 / period)，保留 spark', () => {
    const kpis = buildKpis(data(), [10, 20])
    const tp = kpis.find((k) => k.key === 'throughput')!
    // 只算 summary 命中且运行中实例绑定的设备：d1+d2 = 48 点 / 2s = 24
    expect(tp.unit).toBe('点/秒')
    expect(tp.value).toBe('24')
    expect(tp.spark).toEqual([10, 20])
    const points = kpis.find((k) => k.key === 'points')!
    expect(points.spark).toEqual([10, 20])
  })
})

describe('buildChain', () => {
  it('四节点：现场设备(在线数)/采集实例/lux/Chronix，状态语义正确', () => {
    const nodes = buildChain(data())
    expect(nodes.map((n) => n.label)).toEqual(['现场设备', '采集实例', 'lux 实时库', 'Chronix 历史'])
    expect(nodes[0].sub).toBe('2 台设备')
    expect(nodes[0].tone).toBe('warn')
    expect(nodes[1].sub).toBe('6 个运行中')
    expect(nodes[2].sub).toBe('48 点')
    expect(nodes[3].sub).toBe('154 series')
    expect(nodes[3].tone).toBe('ok')
  })

  it('采集实例卡片显示运行数量，不依赖硬编码协议摘要（10+ 插件不截断）', () => {
    const plugins = [
      'modbusClient', 'opcuaClient', 's7Client', 'iec104Client', 'dlt645Client',
      'dataSim', 'sidecarClient', 'finsClient', 'melsecClient', 'eipClient',
      'ethercatClient', 'pmuClient', 'luaClient', 'unknownClient',
    ]
    const roster = plugins.map((app_code, i) => ({
      inst_id: `i${i}`,
      app_code,
      app_type: 'south',
      state: i < 10 ? 'running' : 'stopped',
      app_config: {},
      devices: [],
    }))
    const nodes = buildChain(data({ roster }))
    expect(nodes[1].sub).toBe('10 个运行中')
    expect(nodes[1].badge).toBe('有停止')
    expect(nodes[1].tone).toBe('warn')
  })

  it('历史未启用 → 未启用/off', () => {
    const nodes = buildChain(data({ sys: { status: 'ok', history: { enabled: false, engine: 'disabled' } } }))
    expect(nodes[3].sub).toBe('未启用')
    expect(nodes[3].tone).toBe('off')
  })
})

describe('buildAlarmRows', () => {
  it('等级映射 P1/P3/P4，按时间倒序，默认截 5 条', () => {
    const rows = buildAlarmRows(data().alarms)
    expect(rows.map((r) => r.level)).toEqual(['P1', 'P1', 'P3'])
    expect(rows.map((r) => r.tone)).toEqual(['bad', 'bad', 'warn'])
    expect(rows[0].key).toBe('dev_gm1.flow')
    expect(rows[0].source).toBe('cx_gas')
    expect(buildAlarmRows([...data().alarms, ...data().alarms, ...data().alarms])).toHaveLength(5)
  })
})

describe('buildInstanceRows', () => {
  it('运行中在前，Hub 托管来自包 referenced_by，绑定设备计数', () => {
    const rows = buildInstanceRows(data().roster, data().packages)
    expect(rows[0].state).toBe('running')
    expect(rows.at(-1)!.state).toBe('stopped')
    const cx = rows.find((r) => r.inst_id === 'cx_power')!
    expect(cx.source).toBe('Hub 托管')
    expect(cx.devices).toBe(3)
    expect(rows.find((r) => r.inst_id === 'mb_gateway')!.source).toBe('本地')
  })
})
