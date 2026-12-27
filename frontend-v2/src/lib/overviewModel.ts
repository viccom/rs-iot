// frontend-v2/src/lib/overviewModel.ts
// 总览映射（AUV2-T5）：后端数据 → KPI/链路/告警行/实例行（纯函数，可单测）。
import type { Alarm, InstalledPackage, OverviewData, RosterEntry } from '../api/overview'
import { fmtCompact, fmtInt, fmtTime } from './format'

export type Tone = 'ok' | 'warn' | 'bad' | 'info' | 'off'

export interface KpiView {
  key: 'instances' | 'points' | 'alarms' | 'throughput'
  label: string
  icon: string
  value: string
  unit?: string
  trend?: string
  alert?: boolean
  spark?: number[]
}

export interface ChainNode {
  label: string
  icon: string
  sub: string
  tone: Tone
  badge: string
}

export interface AlarmRow {
  key: string
  level: 'P1' | 'P3' | 'P4'
  tone: 'bad' | 'warn' | 'info'
  message: string
  source: string
  devid?: string
  time: string
}

export interface InstanceRow {
  inst_id: string
  app_code: string
  source: '本地' | 'Hub 托管'
  devices: number
  state: string
  stateLabel: string
  tone: Tone
}

const SOUTH = 'south'

function southInstances(roster: RosterEntry[]): RosterEntry[] {
  return roster.filter((r) => r.app_type === SOUTH)
}

function running(rows: RosterEntry[]): RosterEntry[] {
  return rows.filter((r) => r.state === 'running')
}

/** 采样吞吐估算：运行中南向实例绑定设备（在 summary 内）的点数 / period 秒之和。
 *  多宿主共写同一设备会重复计入——这是估算口径，UI 标注"估算"。 */
export function estimateThroughput(data: OverviewData): number {
  const pointsByDev = new Map(data.summary.devices.map((d) => [d.devid, d.points]))
  let total = 0
  for (const inst of running(southInstances(data.roster))) {
    const period = Number(inst.app_config?.period)
    const secs = Number.isFinite(period) && period > 0 ? period : 1
    const devs = new Set((inst.devices ?? []).map((d) => d.devid))
    let pts = 0
    for (const devid of devs) pts += pointsByDev.get(devid) ?? 0
    total += pts / secs
  }
  return Math.round(total)
}

export function buildKpis(data: OverviewData, spark: number[] = []): KpiView[] {
  const south = southInstances(data.roster)
  const run = running(south).length
  const stopped = south.length - run
  const points = data.summary.devices.reduce((n, d) => n + (Number.isFinite(d.points) ? d.points : 0), 0)
  const p1 = data.alarms.filter((a) => a.level === 'error').length
  const p3 = data.alarms.filter((a) => a.level === 'warn').length
  const p4 = data.alarms.filter((a) => a.level === 'info').length
  const alarmTrend = [p1 ? `P1 ×${p1}` : '', p3 ? `P3 ×${p3}` : '', p4 ? `P4 ×${p4}` : '']
    .filter(Boolean)
    .join(' · ')

  return [
    {
      key: 'instances',
      label: '采集实例',
      icon: 'box',
      value: fmtInt(run),
      unit: `/ ${south.length} 运行`,
      trend: stopped > 0 ? `${stopped} 个已停止` : '',
    },
    { key: 'points', label: '实时点位', icon: 'radio', value: fmtInt(points), spark },
    {
      key: 'alarms',
      label: '活跃告警',
      icon: 'bell',
      value: fmtInt(data.alarms.length),
      trend: alarmTrend,
      alert: p1 > 0,
    },
    {
      key: 'throughput',
      label: '采样吞吐',
      icon: 'zap',
      value: fmtCompact(estimateThroughput(data)),
      unit: '点/秒',
      spark,
    },
  ]
}

/** 采集协议族摘要（原型「Modbus + OPC UA」）：按 app_code 前缀归类，只取真正的采集器（排除 lua 加工/仿真外的订阅型）。 */
const PROTOCOL_LABELS: [RegExp, string][] = [
  [/^modbus/i, 'Modbus'],
  [/^opcua/i, 'OPC UA'],
  [/^s7/i, 'S7'],
  [/^iec/i, 'IEC 60870'],
  [/^(dlt645|dlms)/i, '电表规约'],
  [/^dataSim/i, '仿真'],
  [/^sidecar/i, 'Sidecar'],
  [/^lua/i, 'Lua'],
]
export function collectorProtocolSummary(rows: RosterEntry[]): string {
  const out: string[] = []
  for (const r of rows) {
    const code = (r.app_code ?? '').toLowerCase()
    if (code.startsWith('lua')) continue // luaTransform 是订阅型加工，不算采集器
    const hit = PROTOCOL_LABELS.find(([re]) => re.test(code))?.[1]
    if (hit && !out.includes(hit)) out.push(hit)
  }
  return out.length ? out.slice(0, 3).join(' + ') : `${rows.length} 个实例`
}

export function buildChain(data: OverviewData): ChainNode[] {
  const devices = data.summary.devices
  const online = devices.filter((d) => d.online).length
  const south = southInstances(data.roster)
  const run = running(south).length
  const points = devices.reduce((n, d) => n + d.points, 0)
  const h = data.sys.history

  const devTone: Tone = devices.length === 0 ? 'off' : online === devices.length ? 'ok' : 'warn'
  const instTone: Tone = south.length === 0 ? 'off' : run === south.length ? 'ok' : 'warn'
  const histTone: Tone = !h?.enabled ? 'off' : h.engine === 'ok' ? 'ok' : 'warn'

  return [
    {
      label: '现场设备',
      icon: 'cpu',
      sub: `${devices.length} 台设备`,
      tone: devTone,
      badge: devTone === 'ok' ? '在线' : devTone === 'off' ? '无设备' : '部分离线',
    },
    {
      label: '采集实例',
      icon: 'box',
      sub: collectorProtocolSummary(south),
      tone: instTone,
      badge: instTone === 'ok' ? '运行中' : instTone === 'off' ? '未配置' : '有停止',
    },
    {
      label: 'lux 实时库',
      icon: 'database',
      sub: `${fmtInt(points)} 点`,
      tone: points > 0 ? 'ok' : 'off',
      badge: points > 0 ? '正常' : '无数据',
    },
    {
      label: 'Chronix 历史',
      icon: 'archive',
      sub: h?.enabled ? `${fmtInt(h.series ?? 0)} series` : '未启用',
      tone: histTone,
      badge: !h?.enabled ? '未启用' : h.engine === 'ok' ? '写入中' : '引擎异常',
    },
  ]
}

const LEVEL_MAP: Record<string, { level: AlarmRow['level']; tone: AlarmRow['tone'] }> = {
  error: { level: 'P1', tone: 'bad' },
  warn: { level: 'P3', tone: 'warn' },
  info: { level: 'P4', tone: 'info' },
}

export function buildAlarmRows(alarms: Alarm[], limit = 5): AlarmRow[] {
  return [...alarms]
    .sort((a, b) => (a.ts < b.ts ? 1 : a.ts > b.ts ? -1 : 0))
    .slice(0, limit)
    .map((a) => {
      const m = LEVEL_MAP[a.level] ?? { level: 'P4' as const, tone: 'info' as const }
      return {
        key: a.key,
        level: m.level,
        tone: m.tone,
        message: a.message,
        source: a.source ?? '',
        devid: a.devid ?? undefined,
        time: fmtTime(a.ts),
      }
    })
}

export function buildInstanceRows(roster: RosterEntry[], packages: InstalledPackage[]): InstanceRow[] {
  const hubRefs = new Set<string>()
  for (const p of packages) for (const inst of p.referenced_by ?? []) hubRefs.add(inst)

  const stateView = (state: string): { label: string; tone: Tone } => {
    if (state === 'running') return { label: '运行中', tone: 'ok' }
    if (state === 'stopped') return { label: '已停止', tone: 'off' }
    return { label: state || '未知', tone: 'warn' }
  }

  return [...roster]
    .sort((a, b) => {
      const rank = (s: string) => (s === 'running' ? 0 : s === 'stopped' ? 2 : 1)
      return rank(a.state) - rank(b.state) || a.inst_id.localeCompare(b.inst_id)
    })
    .map((r) => {
      const sv = stateView(r.state)
      return {
        inst_id: r.inst_id,
        app_code: r.app_code,
        source: hubRefs.has(r.inst_id) ? ('Hub 托管' as const) : ('本地' as const),
        devices: r.devices?.length ?? 0,
        state: r.state,
        stateLabel: sv.label,
        tone: sv.tone,
      }
    })
}
