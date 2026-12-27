// frontend-v2/src/api/models.ts
// 设备模型/设备注册/平台同步端点（AUV2-T9，契约见 rest-api §4.16/§4.17）。
import { apiFetch, apiFetchBlob } from './http'
import type { ManagedModelStatus } from '../lib/modelsModel'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'

/** `GET /sync/status` 真实响应：`{models:[ManagedModelStatus]}`（FIX2/C1；无顶层 connected/projection）。 */
export interface SyncStatus {
  models?: ManagedModelStatus[]
}

export const fetchDevmodels = () => apiFetch<Record<string, DeviceModel>>('/devmodels')
export const fetchModel = (modelId: string) =>
  apiFetch<Record<string, DeviceModel>>('/devmodels', { query: { model_id: modelId } })
export const fetchDevreg = () => apiFetch<Record<string, DeviceEntry>>('/devreg')
export const fetchSyncStatus = () => apiFetch<SyncStatus>('/sync/status')

export const createModel = (model: DeviceModel) => apiFetch<{ status?: string }>('/devmodel/set', { method: 'POST', body: model })
export const updateModel = (model: DeviceModel) => apiFetch<{ status?: string; restart_required?: boolean }>('/devmodel/update', { method: 'POST', body: model })
export const cloneModel = (model: DeviceModel) => apiFetch<{ status?: string; model_id?: string }>('/devmodel/clone', { method: 'POST', body: model })
export const deleteModel = (modelId: string) => apiFetch<{ status?: string }>('/devmodel/delete', { method: 'POST', body: { model_id: modelId } })
export const detachModel = (modelId: string) => apiFetch<{ status?: string }>('/sync/detach', { method: 'POST', body: { model_id: modelId } })
export const exportModelUrl = (modelId: string) => `/api/v1/devmodel/${encodeURIComponent(modelId)}/export`
/** 导出模型 JSON（附件下载；FIX4 本地导出入口）。strip_provenance=true → 去 provenance 可回投 devmodel/set。 */
export const exportModel = (modelId: string, stripProvenance = true) =>
  apiFetchBlob(`/devmodel/${encodeURIComponent(modelId)}/export`, {
    query: stripProvenance ? { strip_provenance: true } : {},
  })

export const setDevice = (device: DeviceEntry) => apiFetch<{ status?: string }>('/devreg/set', { method: 'POST', body: device })
export const deleteDevice = (devid: string) => apiFetch<{ status?: string }>('/devreg/delete', { method: 'POST', body: { devid } })

export interface RetargetRequest {
  from_model: string
  to_model: string
  devids?: string[]
}

export const retarget = (req: RetargetRequest) =>
  apiFetch<{ status?: string; restart_required?: boolean; retargeted?: number }>('/devreg/retarget', { method: 'POST', body: req })

// ── 平台模型 adopt / retire（rest-api §4.20） ──
export const adoptModel = (payload: Record<string, unknown>) =>
  apiFetch<{ status?: string; model_id?: string }>('/sync/adopt', { method: 'POST', body: payload })

export const retireModel = (modelId: string) =>
  apiFetch<{ status?: string; model_id?: string }>('/sync/retire', { method: 'POST', body: { model_id: modelId } })

// ── 设备注册批量（rest-api §4.16；整批原子） ──
export const batchDevreg = (devices: DeviceEntry[]) =>
  apiFetch<{ status?: string; count?: number; devids?: string[] }>('/devreg/batch', {
    method: 'POST',
    body: { devices },
  })
