// frontend-v2/src/lib/scriptsModel.ts
// 脚本页纯逻辑（AUV2-T10）：@role 解析、模板骨架、版本排序、校验文案、包行模型。

export type ScriptRole = 'collector' | 'transform' | 'mqtt-north' | 'custom'

export const ROLE_OPTIONS: { value: ScriptRole; label: string }[] = [
  { value: 'collector', label: '采集 collector' },
  { value: 'transform', label: '加工 transform' },
  { value: 'mqtt-north', label: '北向 mqtt-north' },
]

export const TEMPLATE_BODIES: Record<string, string> = {
  blank: '-- @role collector\n-- 空白模板：先声明角色，再实现必需函数\n\nfunction collect(ctx)\n  return {}\nend\n',
  collector: `-- @role collector
-- 采集脚本：collect(ctx) 由宿主按周期调用；返回 {tag = value} 表。
local std = require("stdlib")

function collect(ctx)
  local dev = ctx.dev -- 当前设备
  return {
    demo_value = 1.0,
  }
end
`,
  transform: `-- @role transform
-- 加工脚本：订阅实时数据，on_rtdata(ctx, batch) 收到 {dev.tag=value} 批次。
function on_rtdata(ctx, batch)
  for key, value in pairs(batch) do
    -- 例：派生点写回
    -- ctx.set(key .. ".derived", value)
  end
end
`,
  north: `-- @role mqtt-north
-- 北向脚本：auth() 建连前调用；up(ctx, batch) 批量上行。
function auth(ctx)
  return { client_id = ctx.inst_id }
end

function up(ctx, batch)
  -- ctx.publish(topic, payload)
  return true
end
`,
}

export function parseRole(content: string): string {
  const m = content.match(/^\s*--\s*@role\s+([A-Za-z0-9_-]+)/m)
  return m ? m[1] : ''
}

export interface Version {
  ts: number
  size: number
}

export function sortVersions(versions: Version[]): Version[] {
  return [...versions].sort((a, b) => b.ts - a.ts)
}

export function validateMessage(errors: { line: number; message: string }[]): string {
  const e = errors[0]
  return e ? `第 ${e.line} 行：${e.message}` : ''
}

export interface ScriptSummary {
  name: string
  role: string
  version_count: number
  latest_ts: number
  referenced_by: string[]
  managed: boolean
}

export interface PackageRow {
  install_name: string
  id: string
  version: string
  channel: string
  roles: string
  trust: string
  refs: string
  modified: boolean
}

export function buildPackageRows(pkgs: Record<string, unknown>[]): PackageRow[] {
  return pkgs
    .map((p) => {
      const g = p as {
        install_name?: string
        id?: string
        version?: string
        channel?: string
        roles?: string[]
        trust?: string
        referenced_by?: string[]
        modified?: boolean
      }
      return {
        install_name: g.install_name ?? '',
        id: g.id ?? '',
        version: g.version ?? '',
        channel: g.channel ?? '',
        roles: (g.roles ?? []).join(' / '),
        trust: g.trust ?? '',
        refs: (g.referenced_by ?? []).join(', '),
        modified: !!g.modified,
      }
    })
    .sort((a, b) => a.install_name.localeCompare(b.install_name))
}

export function latestTsText(ts: number): string {
  if (!ts) return '—'
  const d = new Date(ts > 1e12 ? ts : ts * 1000)
  return `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}
