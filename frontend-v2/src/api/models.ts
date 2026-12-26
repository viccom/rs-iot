// frontend-v2/src/api/models.ts
// 设备模型/设备注册/平台同步端点（AUV2-T9，契约见 rest-api §4.16/§4.17）。
import { apiFetch } from './http'
import type { ManagedModelStatus } from '../lib/modelsModel'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'

/** `GET /sync/status` 真实响应：`{models:[ManagedModelStatus]}`（FIX2/C1；无顶层 connected/projection）。 */
export interface SyncStatus {
  models?: ManagedModelStatus[]
}

export const fetchDevmodels = () => apiFetch<Record<string, DeviceModel>>('/devmodels')
export const fetchDevreg = () => apiFetch<Record<string, DeviceEntry>>('/devreg')
export const fetchSyncStatus = () => apiFetch<SyncStatus>('/sync/status')

export const createModel = (model: DeviceModel) => apiFetch<{ status?: string }>('/devmodel/set', { method: 'POST', body: model })
export const updateModel = (model: DeviceModel) => apiFetch<{ status?: string; restart_required?: boolean }>('/devmodel/update', { method: 'POST', body: model })
export const cloneModel = (model: DeviceModel) => apiFetch<{ status?: string; model_id?: string }>('/devmodel/clone', { method: 'POST', body: model })
export const deleteModel = (modelId: string) => apiFetch<{ status?: string }>('/devmodel/delete', { method: 'POST', body: { model_id: modelId } })
export const detachModel = (modelId: string) => apiFetch<{ status?: string }>('/sync/detach', { method: 'POST', body: { model_id: modelId } })
export const exportModelUrl = (modelId: string) => `/api/v1/devmodel/${encodeURIComponent(modelId)}/export`

export const setDevice = (device: DeviceEntry) => apiFetch<{ status?: string }>('/devreg/set', { method: 'POST', body: device })
export const deleteDevice = (devid: string) => apiFetch<{ status?: string }>('/devreg/delete', { method: 'POST', body: { devid } })

export interface RetargetRequest {
  from_model: string
  to_model: string
  devids?: string[]
}

export const retarget = (req: RetargetRequest) =>
  apiFetch<{ status?: string; restart_required?: boolean; retargeted?: number }>('/devreg/retarget', { method: 'POST', body: req })
