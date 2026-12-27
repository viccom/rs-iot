// frontend-v2/src/lib/configModel.ts
// 系统配置/设计规范纯逻辑（AUV2-T13）：敏感项脱敏、五组只读映射、弱密钥判定、WCAG 对比度实算。

// RV-21：边界匹配的敏感键（token/password/pass/pwd/secret/private_key/credential/jwt/signing…）
const SENSITIVE = /(^|_)(pass|pwd|password|passwd|token|secret|api_?key|private_?key|access_?key|credential|jwt|signing)(_|$)|token|password|secret/i

export function maskSecrets<T>(value: T): T {
  if (Array.isArray(value)) return value.map((v) => maskSecrets(v)) as unknown as T
  if (value && typeof value === 'object') {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      if (SENSITIVE.test(k) && v !== null && v !== undefined && v !== '') out[k] = '***'
      else if (v && typeof v === 'object') out[k] = maskSecrets(v)
      else out[k] = v
    }
    return out as T
  }
  return value
}

export interface ConfigItem {
  key: string
  value: string
  mono?: boolean
  warn?: boolean
}
export interface ConfigGroup {
  title: string
  icon: string
  items: ConfigItem[]
}

function s(v: unknown, fallback = '—'): string {
  if (v === undefined || v === null || v === '') return fallback
  if (Array.isArray(v)) return v.length ? v.join(', ') : fallback
  return String(v)
}

/**
 * 顶栏网关 ID（FIX1/A5）：取 `GET /config` 的 `api.hwid`，缺省回退顶层 `hwid`；都没有返回空串，
 * 顶栏显示「—」并提示「待接入」，不再把「—」当成固定占位。
 */
export function gatewayIdOf(cfg: unknown): string {
  if (!cfg || typeof cfg !== 'object') return ''
  const c = cfg as Record<string, unknown>
  const api = (c.api ?? {}) as Record<string, unknown>
  const v = api.hwid ?? c.hwid
  return v === undefined || v === null || v === '' ? '' : String(v)
}

/** `GET /config` 的 lux 为扁平 bind_host/port（无 resp 字段）：拼成 host:port 展示。 */
function luxEndpoint(lux: Record<string, unknown>): string {
  if (typeof lux.port !== 'number' && typeof lux.port !== 'string') return ''
  return `${lux.bind_host ?? '127.0.0.1'}:${lux.port}`
}

/** 包目录信任配置 lua_package_catalog_trust: [{url, publishers:[...], keys:[...]}] → 去重 publisher 列表。 */
function trustPublishers(trust: unknown): string[] {
  if (!Array.isArray(trust)) return []
  const out: string[] = []
  for (const t of trust) {
    const pubs = (t as Record<string, unknown>)?.publishers
    if (Array.isArray(pubs)) for (const p of pubs) if (typeof p === 'string' && p && !out.includes(p)) out.push(p)
  }
  return out
}

export function groupConfig(cfg: Record<string, unknown>, version?: string | null): ConfigGroup[] {
  const api = (cfg.api ?? cfg) as Record<string, unknown>
  const lux = (cfg.lux ?? {}) as Record<string, unknown>
  const history = (cfg.history ?? {}) as Record<string, unknown>
  const luaRaw = (cfg.lua ?? {}) as Record<string, unknown>
  const lua: Record<string, unknown> = {
    scripts_dir: luaRaw.scripts_dir ?? cfg.lua_scripts_root,
    catalog_url: luaRaw.catalog_url ?? cfg.lua_package_catalog_url,
    catalog_token: luaRaw.catalog_token ?? cfg.lua_package_catalog_token,
    publishers: luaRaw.publishers ?? trustPublishers(cfg.lua_package_catalog_trust),
  }
  const log = (cfg.log ?? {}) as Record<string, unknown>
  const mqtt = (cfg.mqtt ?? {}) as Record<string, unknown>
  const bridge = (cfg.bridge ?? {}) as Record<string, unknown>

  const histText = history.enabled
    ? `已启用${history.retention_days ? ` · ${history.retention_days} 天` : ''}`
    : '未启用'

  return [
    {
      title: '服务',
      icon: 'server',
      items: [
        { key: '版本', value: s(version ?? undefined), mono: true },
        { key: 'API 端口', value: s(api.api_port), mono: true },
        { key: '绑定地址', value: s(api.api_bind_host, '0.0.0.0'), mono: true },
        { key: '网关 ID', value: s(gatewayIdOf(cfg)), mono: true },
        { key: 'JWT 密钥', value: s(cfg.jwt_secret ?? api.jwt_secret), mono: true, warn: weakJwt(String(cfg.jwt_secret ?? api.jwt_secret ?? '')) },
      ],
    },
    {
      title: '存储',
      icon: 'hard-drive',
      items: [
        { key: 'lux RESP', value: s(lux.resp ?? lux.resp_addr ?? luxEndpoint(lux)), mono: true },
        { key: '数据目录', value: s(lux.data_dir), mono: true },
        { key: '历史存储', value: histText },
        { key: '历史内存上限', value: (history.max_memory_mb ?? history.memory_limit_mb) ? `${history.max_memory_mb ?? history.memory_limit_mb} MB` : '—' },
      ],
    },
    {
      title: '脚本与包',
      icon: 'package',
      items: [
        { key: '脚本根目录', value: s(lua.scripts_dir, 'scripts'), mono: true },
        { key: '包目录源', value: s(lua.catalog_url, '未配置'), mono: true },
        { key: '目录 token', value: lua.catalog_token === '***' ? '***（脱敏）' : s(lua.catalog_token, '未配置'), mono: true },
        { key: 'publisher 白名单', value: s(lua.publishers), mono: true },
      ],
    },
    {
      title: '设备模型平台',
      icon: 'cpu',
      items: [
        { key: '平台目录源', value: s(cfg.devmodel_catalog_url, '未配置'), mono: true },
        { key: '目录 token', value: cfg.devmodel_catalog_token === '***' ? '***（脱敏）' : s(cfg.devmodel_catalog_token, '未配置'), mono: true },
        { key: '消费投影', value: s(cfg.devmodel_projection), mono: true },
      ],
    },
    {
      title: '北向与日志',
      icon: 'globe',
      items: [
        { key: 'MQTT broker', value: mqtt.host ? s(mqtt.host) : '未配置（默认发布已关闭）' },
        { key: '日志级别', value: s(log.level, 'info'), mono: true },
        { key: '日志目录', value: s(log.dir, './logs'), mono: true },
        { key: 'bridge', value: bridge.enabled ? '已启用' : '未启用' },
      ],
    },
  ]
}

/** 开发默认/弱密钥判定（长度 < 32 或含 dev/default/secret/changeme 视为弱）。 */
export function weakJwt(secret: string): boolean {
  // RV-13：/config 对 jwt_secret 脱敏为 ***，掩码值不参与弱密钥判定（避免恒真误报）。
  if (secret === '***') return false
  if (!secret || secret.length < 32) return true
  return /dev|default|secret|changeme|password/i.test(secret)
}

// ── 设计规范：WCAG 相对亮度与对比度 ──
function channel(c: number): number {
  const v = c / 255
  return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)
}

export function relativeLuminance(hex: string): number {
  const h = hex.replace('#', '')
  const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h
  const r = parseInt(full.slice(0, 2), 16)
  const g = parseInt(full.slice(2, 4), 16)
  const b = parseInt(full.slice(4, 6), 16)
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

export function contrastRatio(fg: string, bg: string): number {
  const l1 = relativeLuminance(fg)
  const l2 = relativeLuminance(bg)
  const [hi, lo] = l1 >= l2 ? [l1, l2] : [l2, l1]
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100
}

export const CONTRAST_PAIRS = [
  { label: '正文 / 页面底', fg: '--iot-text', bg: '--iot-bg', min: 4.5 },
  { label: '次要文字 / 面板', fg: '--iot-muted', bg: '--iot-surface', min: 4.5 },
  { label: '主色按钮文字', fg: '--iot-on-primary', bg: '--iot-primary', min: 4.5 },
  { label: '主色链接 / 面板', fg: '--iot-primary', bg: '--iot-surface', min: 4.5 },
] as const
