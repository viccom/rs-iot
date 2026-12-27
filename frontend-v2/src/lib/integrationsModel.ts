// frontend-v2/src/lib/integrationsModel.ts
// 外部集成纯逻辑（AUV2-T12）：状态语义、manifest 配置摊平、secret 只写载荷、动作可用性。
import type { Tone } from './overviewModel'

const STATES: Record<string, { label: string; tone: Tone }> = {
  running: { label: '运行中', tone: 'ok' },
  stopped: { label: '已停止', tone: 'off' },
  connected: { label: '已连接', tone: 'ok' },
  degraded: { label: '降级', tone: 'warn' },
  offline: { label: '离线', tone: 'bad' },
  auth_failed: { label: '鉴权失败', tone: 'bad' },
  not_configured: { label: '未配置', tone: 'off' },
  disabled: { label: '已禁用', tone: 'off' },
  unavailable: { label: '不可用', tone: 'bad' },
  error: { label: '异常', tone: 'bad' },
}

export function stateView(state: string): { label: string; tone: Tone } {
  return STATES[state] ?? { label: state || '未知', tone: 'warn' }
}

export interface SchemaField {
  key: string
  label: string
  type?: string
  required?: boolean
  default?: unknown
  help?: string
  options?: string[]
  section?: string
}

export interface SchemaSection {
  section: string
  fields: SchemaField[]
}

export function flattenFields(schema: SchemaSection[] | undefined): SchemaField[] {
  const out: SchemaField[] = []
  for (const s of schema ?? []) for (const f of s.fields ?? []) out.push({ ...f, section: s.section })
  return out
}

/** 配置提交：secret 留空=保持（不发送键）；clear_* 显式 true。 */
export function configPayload(
  values: Record<string, unknown>,
  clears: Record<string, boolean> = {},
  allowedKeys?: Set<string> | string[],
): Record<string, unknown> {
  const allowed = allowedKeys ? new Set(allowedKeys) : null
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(values)) {
    if (v === '' || v === undefined) continue
    if (allowed && !allowed.has(k)) continue
    out[k] = v
  }
  for (const [k, v] of Object.entries(clears)) {
    if (v && (!allowed || allowed.has(k))) out[k] = true
  }
  return out
}

/** 集成详情允许提交/回显配置的表单键：config_schema 字段 + manifest.secrets（仅表单输入，不回填脱敏值）。 */
export function configFormKeys(manifest: {
  config_schema?: SchemaSection[]
  secrets?: string[]
} | null | undefined): string[] {
  const keys = flattenFields(manifest?.config_schema).map((f) => f.key)
  for (const s of manifest?.secrets ?? []) if (s && !keys.includes(s)) keys.push(s)
  return keys
}

/** 提交白名单：表单键 + 各 secret 的显式清除键 clear_<secret>。 */
export function configSubmitKeys(manifest: {
  config_schema?: SchemaSection[]
  secrets?: string[]
} | null | undefined): Set<string> {
  const set = new Set(configFormKeys(manifest))
  for (const s of manifest?.secrets ?? []) if (s) set.add(`clear_${s}`)
  return set
}

/** 从服务端脱敏配置/响应中只挑出表单键（过滤 *_configured 等非提交字段）；secret 字段由调用方清空。 */
export function sanitizeConfigValues<T extends Record<string, unknown>>(
  values: T | undefined | null,
  manifest: { config_schema?: SchemaSection[]; secrets?: string[] } | null | undefined,
): T {
  const out: Record<string, unknown> = {}
  const allowed = new Set(configFormKeys(manifest))
  for (const [k, v] of Object.entries(values ?? {})) if (allowed.has(k)) out[k] = v
  return out as T
}

export interface ActionSpec {
  id: string
  label?: string
  available?: boolean
  reason?: string
  danger?: boolean
}

export function actionView(a: ActionSpec): { id: string; label: string; available: boolean; reason: string; danger: boolean } {
  return {
    id: a.id,
    label: a.label ?? a.id,
    available: a.available !== false,
    reason: a.reason ?? '',
    danger: !!a.danger,
  }
}

/** 集成面板声明（`src/integration/mod.rs:122-132` PanelSpec；wire 为对象数组，不是字符串）。 */
export interface PanelSpec {
  id: string
  label?: string
  type?: string
  endpoint?: string
}

/** 归一 manifest.panels：对象（PanelSpec）为主，兼容旧字符串 id。 */
export function panelList(panels: (PanelSpec | string)[] | undefined | null): PanelSpec[] {
  return (panels ?? []).map((p) => (typeof p === 'string' ? { id: p, type: 'table' } : p)).filter((p) => !!p && !!p.id)
}
export function panelLabel(p: PanelSpec | string): string {
  return typeof p === 'string' ? p : p.label || p.id
}
export function panelType(p: PanelSpec | string): string {
  return typeof p === 'string' ? 'table' : p.type || 'table'
}

/**
 * 面板数据里的表格行：按名称提示键（tunnels/peers/routes/rows/items/instances）取首个数组/映射值；
 * object-map（如 `{peers:{name:{...}}}`）归一成带 name 的行；标量对象（如 `{config_toml}`）返回空。
 */
export function tableRowsOf(data: unknown): Record<string, unknown>[] {
  if (!data || typeof data !== 'object' || Array.isArray(data)) return []
  const obj = data as Record<string, unknown>
  const isRow = (x: unknown): x is Record<string, unknown> => !!x && typeof x === 'object' && !Array.isArray(x)
  const normalize = (v: unknown): Record<string, unknown>[] | null => {
    if (Array.isArray(v)) {
      const rows = v.filter(isRow)
      return rows.length ? rows : null
    }
    if (v && typeof v === 'object') {
      const entries = Object.entries(v as Record<string, unknown>).filter(([, x]) => isRow(x))
      if (entries.length) return entries.map(([k, x]) => ({ name: k, ...(x as Record<string, unknown>) }))
    }
    return null
  }
  const hints = ['tunnels', 'peers', 'routes', 'rows', 'items', 'instances']
  for (const k of hints) {
    if (k in obj) {
      const rows = normalize(obj[k])
      if (rows) return rows
    }
  }
  for (const v of Object.values(obj)) {
    const rows = normalize(v)
    if (rows) return rows
  }
  return []
}

/** 表格列（所有行键的并集，保持首次出现顺序）。 */
export function tableColumns(rows: Record<string, unknown>[]): string[] {
  const keys: string[] = []
  for (const r of rows) for (const k of Object.keys(r)) if (!keys.includes(k)) keys.push(k)
  return keys
}

/** 常见列键 → 中文标签（其余原样等宽显示）。 */
export const FIELD_LABELS: Record<string, string> = {
  name: '名称',
  domain: '域名',
  state: '状态',
  target: '目标',
  node_id: '节点',
  enabled: '启用',
  mine: '本节点',
  type: '类型',
  client_id: '客户端 ID',
  mapping_name: '映射名',
  tunnel_name: '隧道名',
  expected_host_prefix: '期望子域名前缀',
  managed: '受管',
  ip: 'IP',
  online: '在线',
  mode: '连接模型',
  rtt: 'RTT',
  loss: '丢包',
  peer_id: '对端',
  network: '网络',
  server: '服务器',
  instance: '实例',
}

export function colLabel(key: string): string {
  return FIELD_LABELS[key] ?? key
}

/** 面板数据中的标量键值（对象/数组跳过），供 kv 面板渲染。 */
export function kvRowsOf(data: unknown): { key: string; value: string }[] {
  if (!data || typeof data !== 'object' || Array.isArray(data)) return []
  const out: { key: string; value: string }[] = []
  for (const [key, v] of Object.entries(data as Record<string, unknown>)) {
    if (v !== null && typeof v === 'object') continue
    out.push({ key, value: v === true ? 'true' : v === false ? 'false' : String(v ?? '—') })
  }
  return out
}

/** mole 隧道面板：派生公网子域名（优先 expected_host_prefix，其次首条隧道 domain）。 */
export function tunnelSubdomain(data: unknown): string {
  if (!data || typeof data !== 'object') return ''
  const o = data as Record<string, unknown>
  if (typeof o.expected_host_prefix === 'string' && o.expected_host_prefix) return o.expected_host_prefix
  const tunnels = Array.isArray(o.tunnels) ? (o.tunnels as Record<string, unknown>[]) : []
  const t = tunnels.find((x) => typeof x.domain === 'string' && x.domain)
  return t ? String(t.domain) : ''
}

export interface IntegrationStatus {
  id: string
  name: string
  mark?: string
  category?: string
  description?: string
  state: string
  summary?: string
  version?: string
  latest?: string
  runtime_mode?: string
  configured?: boolean
  capabilities?: string[]
  probes?: { id: string; state: string; summary?: string; version?: string; detail?: string }[]
  security?: { all_passed: boolean; blocking?: boolean; items: { id: string; label: string; passed: boolean; detail?: string }[] }
  actions?: ActionSpec[]
  panels?: (PanelSpec | string)[]
  logs_target?: string
}
