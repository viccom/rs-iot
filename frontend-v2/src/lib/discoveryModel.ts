// frontend-v2/src/lib/discoveryModel.ts
// 发现队列纯逻辑（AUV2-A）：key/设备聚合/过滤/类型猜测/采纳行默认值/新模型 ID 校验。
import type { AdoptTag, Discovery } from '../api/discovery'

export const NEW_MODEL_OPTION = '__new__'

export interface AdoptRow {
  devid: string
  name: string
  data_type: string
  unit: string
  addr: string
  desc: string
}

export function discoveryKey(d: Pick<Discovery, 'devid' | 'tag'>): string {
  return `${d.devid}.${d.tag}`
}

/** 发现队列涉及设备（去重、字典序）。 */
export function discoveryDevices(list: Discovery[]): string[] {
  return [...new Set(list.map((d) => d.devid))].sort()
}

export function filterDiscoveries(list: Discovery[], opts: { dev?: string; selected?: Record<string, boolean> } = {}): Discovery[] {
  return opts.dev ? list.filter((d) => d.devid === opts.dev) : list
}

/** 按样本值猜 data_type（发现队列不携带类型元数据）：布尔 → bool；非负整数 → u16/u32；其余数字 → f32；非数字 → string。 */
export function guessDataType(sample: unknown): string {
  if (sample === true || sample === false) return 'bool'
  const s = String(sample ?? '').trim()
  if (s === 'true' || s === 'false') return 'bool'
  if (/^-?\d+$/.test(s)) {
    const n = Number(s)
    if (n >= 0 && n <= 65535) return 'u16'
    if (n > 65535 && n <= 4294967295) return 'u32'
    if (n >= -32768 && n < 0) return 'i16'
    if (n >= -2147483648 && n < -32768) return 'i32'
    return 'f64'
  }
  if (/^-?\d+\.\d+([eE][-+]?\d+)?$/.test(s) || /^-?\d+[eE][-+]?\d+$/.test(s)) return 'f32'
  return 'string'
}

export function adoptRowDefaults(d: Discovery): AdoptRow {
  return {
    devid: d.devid,
    name: d.tag,
    data_type: guessDataType(d.sample_value),
    unit: '',
    addr: '',
    desc: '',
  }
}

/** 提交前清理（空的可选项省略；name 去空白）。 */
export function cleanAdoptTag(row: AdoptRow): AdoptTag | null {
  const name = row.name.trim()
  if (!name) return null
  const tag: AdoptTag = { name, data_type: row.data_type || 'f32' }
  const addr = row.addr.trim()
  const unit = row.unit.trim()
  const desc = row.desc.trim()
  if (addr) tag.addr = addr
  if (unit) tag.unit = unit
  if (desc) tag.desc = desc
  return tag
}

export function buildAdoptTags(rows: AdoptRow[]): { tags: AdoptTag[]; error: string } {
  const tags: AdoptTag[] = []
  for (const r of rows) {
    const t = cleanAdoptTag(r)
    if (!t) continue
    if (tags.some((x) => x.name === t.name)) return { tags: [], error: `标签名重复：${t.name}` }
    tags.push(t)
  }
  return tags.length ? { tags, error: '' } : { tags: [], error: '至少保留一条标签' }
}

/** 新建本地模型 ID（与原型一致：小写字母/数字/下划线/连字符，3–64 位，首字符字母数字）。 */
export function validNewModelId(id: string): string {
  if (!id) return '请填写新建模型 ID'
  if (!/^[a-z0-9][a-z0-9_-]{2,63}$/.test(id)) return '新建模型 ID 须为小写字母 / 数字 / 下划线 / 连字符，3–64 位'
  return ''
}
