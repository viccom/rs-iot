// frontend-v2/src/lib/controlModel.ts
// 控制页纯逻辑（AUV2-T8）：可写点、命令预览、载荷校验、回执口径、命令模板。
import { deviceTags, type TagMap } from './dataModel'

export function writableTags(tags: TagMap, devid: string): string[] {
  const prefix = `${devid}.`
  return Object.keys(tags)
    .filter((k) => k.startsWith(prefix) && tags[k]?.rw === 'rw')
    .map((k) => k.slice(prefix.length))
    .sort()
}

export interface WriteArgs {
  instance: string
  devid: string
  /** 点位名（后端按 expand 后点表解析；OPC UA 必须 tag，Modbus/S7 参数化地址也靠 tag 展开）。 */
  tag: string
  value: unknown
  ack: boolean
}

export type WriteValueParse = { ok: true; value: unknown } | { ok: false; error: string }

const INT_RANGES: Record<string, [number, number]> = {
  u16: [0, 65535],
  i16: [-32768, 32767],
  u32: [0, 4294967295],
  i32: [-2147483648, 2147483647],
}

/**
 * 写入值统一解析（RV-04）：空/空白、布尔非法、非数字（非 string 类型）、整数越界在提交前拦截。
 * `dataType` 来自模型 TagTemplate.data_type；`current` 用于缺类型信息时按当前值判布尔。
 */
export function parseWriteValue(raw: string, dataType?: string | null, current?: unknown): WriteValueParse {
  const text = String(raw ?? '').trim()
  if (!text) return { ok: false, error: '写入值不能为空' }
  const dt = String(dataType ?? '').toLowerCase()
  const boolCurrent = typeof current === 'boolean' || current === 'true' || current === 'false'
  if (dt === 'bool' || boolCurrent || (!dt && (text === 'true' || text === 'false'))) {
    if (text === 'true') return { ok: true, value: true }
    if (text === 'false') return { ok: true, value: false }
    return { ok: false, error: '布尔点写入值须为 true 或 false' }
  }
  if (dt === 'string' || dt === 'str') return { ok: true, value: String(raw ?? '') }
  const n = Number(text)
  if (!Number.isFinite(n)) return { ok: false, error: '写入值必须是数字' }
  const range = INT_RANGES[dt]
  if (range) {
    if (!Number.isInteger(n) || n < range[0] || n > range[1]) {
      return { ok: false, error: `写入值超出 ${dt} 范围 ${range[0]}–${range[1]}` }
    }
  }
  return { ok: true, value: n }
}

export interface CommandPayload {
  instance: string
  devid: string
  cmd: string
  data: string
  ack: boolean
}

export function buildWriteCommand(a: WriteArgs): CommandPayload {
  return {
    instance: a.instance,
    devid: a.devid,
    cmd: 'write',
    data: JSON.stringify({ tag: a.tag, value: a.value }),
    ack: a.ack,
  }
}

export function buildRawCommand(instance: string, devid: string, cmd: string, dataText: string, ack: boolean): CommandPayload {
  return { instance, devid, cmd, data: dataText, ack }
}

export type PayloadCheck = { ok: true; value: unknown } | { ok: false; error: string }

export function validatePayload(text: string): PayloadCheck {
  try {
    return { ok: true, value: JSON.parse(text) }
  } catch (e) {
    return { ok: false, error: `JSON 解析失败：${e instanceof Error ? e.message : text}` }
  }
}

export function outcomeText(status: number, acked = false): string {
  if (status === 200) return acked ? '成功（已收到写回执）' : '已投递（该实例不声明回执）'
  if (status === 422) return '明确失败：插件拒绝写入'
  if (status === 503) return '实例未运行或已停止'
  if (status === 504) return '等待回执超时（12s）'
  if (status === 404) return '实例未运行（404）'
  return `失败（HTTP ${status}）`
}

/** 控制页变量下拉：全部点位（含只读，只读项禁用并给原因）。 */
export function allTags(tags: TagMap, devid: string): { field: string; rw: string; writable: boolean }[] {
  return deviceTags(tags, devid).map(({ field, rw, writable }) => ({ field, rw, writable }))
}

/** 命令模板（对齐原型：自定义… / write · 写单点 / reset · 复位 / setpoint · 设定值）。 */
export const TEMPLATES = [
  { id: 'custom', label: '自定义…', cmd: 'write', payload: '{"tag":"flow_set","value":1}' },
  { id: 'write', label: 'write · 写单点', cmd: 'write', payload: '{"tag":"flow_set","value":1}' },
  { id: 'reset', label: 'reset · 复位', cmd: 'reset', payload: '{"device":"dev_wm1"}' },
  { id: 'setpoint', label: 'setpoint · 设定值', cmd: 'setpoint', payload: '{"address":"holding:12:f32","value":23.5}' },
]

export interface RecentOp {
  at: string
  target: string
  detail: string
  ok: boolean
}
