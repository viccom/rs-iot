// frontend-v2/src/lib/instancesModel.ts
// 实例页纯逻辑（AUV2-T6）：角色分类、协议族、筛选、批量生成、schema 回退、InstConfig 组装。
import type { RosterEntry } from '../api/overview'
import type { DeviceEntry, DeviceModel } from './devmeta'
import { PLUGIN_SCHEMAS, type PluginField } from './pluginSchemas'
import type { Tone } from './overviewModel'

export type Role = 'collect' | 'transform' | 'north' | 'external' | 'system'

export const ROLE_TABS: { value: Role; label: string }[] = [
  { value: 'collect', label: '采集' },
  { value: 'transform', label: '加工' },
  { value: 'north', label: '北向' },
  { value: 'external', label: '外部插件' },
  { value: 'system', label: '系统' },
]

/** 角色旁的角色说明条（原型文案）。 */
export const ROLE_NOTES: Record<Role, string> = {
  collect: '',
  transform: '加工实例是订阅型 Source：按 subscribe 模式消费实时数据，不绑定设备；脚本在「模型与脚本 / 脚本」编辑，这里只配实例与参数。',
  north: '北向实例把实时数据发布到 MQTT 等外部系统；连接层在宿主，实例只配 broker、批量节奏与脚本。',
  external: '外部插件经 bridge（sidecarClient）接入，任意语言。保存时签发一次性 token——只显示一次，重新保存即轮换，旧 token 立即失效。',
  system: '系统实例由进程内置（selfMonitor），不参与设备绑定，也不建议删除。',
}

export type Family = 'all' | 'modbus' | 'opcua' | 'siemens' | 'iec' | 'meter' | 'script'

export const FAMILIES: { value: Family; label: string }[] = [
  { value: 'all', label: '全部' },
  { value: 'modbus', label: 'Modbus' },
  { value: 'opcua', label: 'OPC UA' },
  { value: 'siemens', label: '西门子' },
  { value: 'iec', label: 'IEC 60870' },
  { value: 'meter', label: '电表规约' },
  { value: 'script', label: '脚本 / 仿真' },
]

export function roleOf(r: RosterEntry): Role {
  if (r.host_kind === 'external') return 'external'
  // 内置自监控实例在 roster 里只有 inst_id="self" + state（无 app_code/app_type/host_kind）
  if (r.app_code === 'selfMonitor' || (!r.app_code && r.inst_id === 'self')) return 'system'
  if (r.app_code === 'luaTransform') return 'transform'
  if (r.app_type === 'north') return 'north'
  return 'collect'
}

/** app_code → 角色（新建表单按角色过滤插件下拉；roster 的 roleOf 仍以 app_type/host_kind 为准）。 */
export function roleOfApp(appCode: string): Role {
  if (appCode === 'selfMonitor') return 'system'
  if (appCode === 'luaTransform') return 'transform'
  if (appCode === 'luaNorth') return 'north'
  if (appCode === 'sidecarClient') return 'external'
  return 'collect'
}

/** 某角色可选的插件清单：北向取 sinks（全部）；其余从 sources 里按 roleOfApp 过滤；外部返回空（自由填 app_code）。 */
export function appsForRole(role: Role, sources: string[], sinks: string[]): string[] {
  if (role === 'external') return []
  if (role === 'north') return [...(sinks ?? [])].sort()
  return [...(sources ?? [])].filter((a) => roleOfApp(a) === role).sort()
}

/** 无对应 chip 的插件（fins/melsec/eip/ethercat/pmu…）返回 null，只在「全部」可见。 */
export function familyOf(appCode: string | undefined | null): Family | null {
  if (!appCode) return null
  const c = appCode.toLowerCase()
  if (c.startsWith('modbus')) return 'modbus'
  if (c.startsWith('opcua')) return 'opcua'
  if (c.startsWith('s7')) return 'siemens'
  if (c.startsWith('iec')) return 'iec'
  if (c.startsWith('dlt645') || c.startsWith('dlms')) return 'meter'
  if (c.startsWith('lua') || c === 'datasim' || c === 'sidecarclient') return 'script'
  return null
}

export interface InstRow {
  inst_id: string
  inst_name: string
  app_code: string
  host_kind?: string
  role: Role
  target: string
  period: string
  state: string
  stateLabel: string
  tone: Tone
}

const STATE_VIEW: Record<string, { label: string; tone: Tone }> = {
  running: { label: '运行中', tone: 'ok' },
  stopped: { label: '已停止', tone: 'off' },
  degraded: { label: '降级', tone: 'warn' },
  starting: { label: '启动中', tone: 'info' },
  stopping: { label: '停止中', tone: 'info' },
}

function targetOf(cfg: Record<string, unknown> | undefined, appCode = ''): string {
  if (!cfg) return '—'
  // 「本进程 · Ns」只适用于内置自监控（app_config 只有 period）；dataSim 等也有单 period 但走进程内模拟，不套用
  if ((appCode === 'selfMonitor' || appCode === '') && cfg.period !== undefined && Object.keys(cfg).length === 1) return `本进程 · ${cfg.period}s`
  for (const key of ['endpoint', 'serial', 'serial_port', 'broker', 'url', 'script', 'catalog_url']) {
    const v = cfg[key]
    if (typeof v === 'string' && v) return v
  }
  return '—'
}

export function buildRows(roster: RosterEntry[]): InstRow[] {
  return roster.map((r) => {
    const sv = STATE_VIEW[r.state] ?? { label: r.state || '未知', tone: 'warn' as Tone }
    const period = Number((r.app_config as Record<string, unknown> | undefined)?.period)
    return {
      inst_id: r.inst_id,
      inst_name: r.inst_name ?? (r.inst_id === 'self' ? '自监控（内置）' : ''),
      // 内置 self 实例无 app_code：展示为 selfMonitor
      app_code: r.app_code || 'selfMonitor',
      host_kind: r.host_kind,
      role: roleOf(r),
      target: targetOf(r.app_config as Record<string, unknown> | undefined, r.app_code || 'selfMonitor'),
      period: Number.isFinite(period) && period > 0 ? `${period}s` : '—',
      state: r.state,
      stateLabel: sv.label,
      tone: sv.tone,
    }
  })
}

/** 采集协议族 chips 计数（含 all；仅统计 collect 角色）。 */
export function familyCounts(rows: InstRow[]): Record<Family, number> {
  const out: Record<Family, number> = { all: 0, modbus: 0, opcua: 0, siemens: 0, iec: 0, meter: 0, script: 0 }
  for (const r of rows) {
    if (r.role !== 'collect') continue
    out.all += 1
    const f = familyOf(r.app_code)
    if (f) out[f] += 1
  }
  return out
}

/** 重复的 devid 列表（提交前校验：已有绑定 + 待新建）。 */
export function findDuplicateDevids(ids: string[]): string[] {
  const seen = new Set<string>()
  const dup: string[] = []
  for (const id of ids) {
    if (!id) continue
    if (seen.has(id)) {
      if (!dup.includes(id)) dup.push(id)
    } else seen.add(id)
  }
  return dup
}

export interface FilterOpts {
  role: Role
  family: Family
  state: 'all' | 'running' | 'stopped'
  q: string
}

export function filterRows(rows: InstRow[], opts: FilterOpts): InstRow[] {
  const q = opts.q.trim().toLowerCase()
  return rows.filter((r) => {
    if (r.role !== opts.role) return false
    if (opts.family !== 'all' && familyOf(r.app_code) !== opts.family) return false
    if (opts.state !== 'all' && r.state !== opts.state) return false
    if (q && !`${r.inst_id} ${r.app_code} ${r.target}`.toLowerCase().includes(q)) return false
    return true
  })
}

/** 实例化参数值：数值默认走数字输入，非数值默认（如 auto / 串口名）保留原字符串（RV-38）。 */
export type ParamMap = Record<string, number | string>

export interface BatchOpts {
  pattern: string
  count: number
  start: number
  params: ParamMap
  /** 地址块类参数（如 hbase）：按 step 递增；io/dev 等不递增。 */
  stepParams: string[]
  step: number
}

export function expandBatch(opts: BatchOpts): { devid: string; params: ParamMap }[] {
  const n = Math.max(0, Math.floor(opts.count))
  return Array.from({ length: n }, (_, i) => {
    const params = { ...opts.params }
    for (const k of opts.stepParams) {
      const base = opts.params[k]
      const num = typeof base === 'number' ? base : base !== '' && Number.isFinite(Number(base)) ? Number(base) : null
      params[k] = num === null ? base : num + opts.step * i
    }
    return { devid: opts.pattern.replaceAll('{n}', String(opts.start + i)), params }
  })
}

/**
 * 表单字段：后端 schema 优先 → 本地镜像 → null（JSON 文本框）。
 * 后端 `FieldType` 以 `rename_all = "lowercase"` 序列化（`src/plugin/schema.rs`），`StringArray`
 * 到线上是 `stringarray`；本地镜像写作 `string[]`。这里统一归一化为前端 `FieldType`，
 * 否则 string[] 字段会被当纯文本渲染、整串写回（后端 `lua_transform/config.rs` 要求数组，否则 Err）。
 */
const TYPE_ALIASES: Record<string, PluginField['type']> = { stringarray: 'string[]' }

export function resolveFields(
  appCode: string,
  remote: Record<string, PluginField[]> | null,
): PluginField[] | null {
  const fields = remote?.[appCode] ?? PLUGIN_SCHEMAS[appCode]
  if (!fields) return null
  return fields.map((f) => {
    const type = TYPE_ALIASES[String(f.type).toLowerCase()]
    return type ? { ...f, type } : f
  })
}

/**
 * 按模型新建设备时的绑定默认值（对齐原型 bindDefaults）：
 * `collect_group=group1`、`interval_ms = period × 1000`；Modbus / DL-T645 族再带 `slave_id`
 *（取实例 `app_config.slave_id`，缺省 1——与后端 modbus config 缺省一致）。
 * 其余插件不写 slave_id（OPC UA / S7 / Lua 等不读该键）。
 */
export function bindDefaults(appCode: string, config: Record<string, unknown>): Record<string, string> {
  const period = Number(config.period)
  const out: Record<string, string> = {
    collect_group: 'group1',
    interval_ms: String((Number.isFinite(period) && period > 0 ? period : 1) * 1000),
  }
  if (/^(modbus|dlt645)/i.test(appCode)) out.slave_id = String(config.slave_id ?? 1)
  return out
}

export interface InstForm {
  inst_id: string
  inst_name: string
  app_code: string
  role: Role
  auto_start: boolean
  app_config: Record<string, unknown>
  devices: { devid: string; bind: Record<string, string> }[]
}

export interface InstConfigOut {
  inst_id: string
  inst_name: string
  app_code: string
  app_type: 'south' | 'north'
  auto_start: boolean
  app_config: Record<string, unknown>
  devices: { devid: string; bind: Record<string, string> }[]
}

export function toInstConfig(form: InstForm): InstConfigOut {
  return {
    inst_id: form.inst_id,
    inst_name: form.inst_name,
    app_code: form.app_code,
    app_type: form.role === 'north' ? 'north' : 'south',
    auto_start: form.auto_start,
    app_config: form.app_config,
    devices: form.devices,
  }
}

/** 地址块类参数名（批量生成时按步长递增）。 */
export function isStepParam(name: string): boolean {
  return /hbase|h_base|base|addr_base|start_addr/i.test(name)
}

/** 模型实例化默认参数：数值默认转数字；非数值字符串默认原样保留（不静默变 0）；无默认值按 0。 */
export function defaultParams(model: DeviceModel | null | undefined): ParamMap {
  const out: ParamMap = {}
  for (const name of model?.params ?? []) {
    const raw = model?.param_specs?.[name]?.default
    if (typeof raw === 'string' && raw.trim() !== '' && !Number.isFinite(Number(raw))) {
      out[name] = raw
      continue
    }
    const n = raw === null || raw === undefined || raw === '' ? 0 : Number(raw)
    out[name] = Number.isFinite(n) ? n : 0
  }
  return out
}

export type { DeviceEntry, DeviceModel }

// ── AUV2-H 实例报文 trace（POST/GET/DELETE /inst/trace） ──
export type TraceSupport = 'ok' | 'no-link' | 'no-raw' | 'not-running'

/**
 * trace 仅对运行中、且已接入 io_trace 的采集实例开放；无裸报文能力的插件单列 no-raw 说明原因。
 *
 * `traceCapable` 来自后端 roster 的 `trace_capable` 字段（后端 `SourceEntry.trace`
 * 单一事实源，§4.12）——前端不再维护 app_code 白名单（硬编码名单曾与后端接入面
 * 脱节：新接入 trace 的插件在前端被误判为「未接入」）。`undefined`（老后端/无
 * app_code 的运行态条目）按「可用」处理，行为向后兼容。
 */
/** 报文诊断面（roster.trace_kind）：raw = 裸报文 hex；semantic = 库自管传输、无裸报文，激活后给收发语义日志。 */
export type TraceKind = 'raw' | 'semantic'

/** roster 的 `trace_kind` → 诊断面；缺省 / 旧值一律按裸报文处理（向后兼容）。 */
export function traceKindOf(kind?: string): TraceKind {
  return kind === 'semantic' ? 'semantic' : 'raw'
}

export function traceSupport(role: Role, state: string, traceCapable?: boolean): TraceSupport {
  if (role !== 'collect') return 'no-link'
  if (traceCapable === false) return 'no-raw'
  if (state !== 'running') return 'not-running'
  return 'ok'
}

/** 剩余秒数（deadline 缺省或已过 → null）。 */
export function traceRemainingSecs(deadlineMs: number | undefined | null, nowMs: number): number | null {
  if (deadlineMs === undefined || deadlineMs === null) return null
  const left = deadlineMs - nowMs
  return left > 0 ? Math.ceil(left / 1000) : null
}

export function traceStatusText(active: boolean, remaining: number | null): string {
  if (!active) return '未激活'
  return remaining !== null ? `已激活 · 剩余 ${remaining}s` : '已激活'
}
