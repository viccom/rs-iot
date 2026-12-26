// frontend-v2/src/api/types.ts
// 跨域共享类型（AUV2-T1 起点）：只放 rest-api.md 已有口径的类型。
// 各域任务在 api/<domain>.ts 中扩展自己的响应类型，不在此堆大对象。

/** 数据质量（QLY，2026-12-26 后端已落地）：缺失 = good。 */
export type Quality = 'good' | 'uncertain' | 'bad'

/** `/rtdatas` cell：[ts, localTime, value] 或 [ts, localTime, value, [quality, reason?]]。 */
export type RtCell = [number, string, unknown] | [number, string, unknown, [Quality, string?]]

/** 统一成功响应。 */
export interface OkResponse {
  status: 'ok' | string
}

/** 告警等级：后端 error/warn/info → 展示 P1/P3/P4。 */
export type AlarmLevel = 'error' | 'warn' | 'info'
export type AlarmPriority = 'P1' | 'P3' | 'P4'
