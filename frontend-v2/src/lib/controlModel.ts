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
  address: string
  value: unknown
  ack: boolean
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
    data: JSON.stringify({ address: a.address, value: a.value }),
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
  { id: 'custom', label: '自定义…', cmd: 'write', payload: '{"address":"holding:10:u16","value":1}' },
  { id: 'write', label: 'write · 写单点', cmd: 'write', payload: '{"address":"holding:10:u16","value":1}' },
  { id: 'reset', label: 'reset · 复位', cmd: 'reset', payload: '{"device":"dev_wm1"}' },
  { id: 'setpoint', label: 'setpoint · 设定值', cmd: 'setpoint', payload: '{"address":"holding:12:f32","value":23.5}' },
]

export interface RecentOp {
  at: string
  target: string
  detail: string
  ok: boolean
}
