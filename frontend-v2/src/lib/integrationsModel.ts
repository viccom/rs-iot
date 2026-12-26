// frontend-v2/src/lib/integrationsModel.ts
// 外部集成纯逻辑（AUV2-T12）：状态语义、manifest 配置摊平、secret 只写载荷、动作可用性。
import type { Tone } from './overviewModel'

const STATES: Record<string, { label: string; tone: Tone }> = {
  running: { label: '运行中', tone: 'ok' },
  degraded: { label: '降级', tone: 'warn' },
  offline: { label: '离线', tone: 'bad' },
  auth_failed: { label: '鉴权失败', tone: 'bad' },
  not_configured: { label: '未配置', tone: 'off' },
  disabled: { label: '已禁用', tone: 'off' },
  unavailable: { label: '不可用', tone: 'bad' },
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
): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(values)) {
    if (v === '' || v === undefined) continue
    out[k] = v
  }
  for (const [k, v] of Object.entries(clears)) if (v) out[k] = true
  return out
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
  panels?: string[]
  logs_target?: string
}
