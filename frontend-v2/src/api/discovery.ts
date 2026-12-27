// frontend-v2/src/api/discovery.ts
// 发现队列端点（rest-api §4.17）：GET /discoveries、POST /discovery/adopt、POST /discovery/clear。
import { apiFetch } from './http'

export interface Discovery {
  devid: string
  tag: string
  count: number
  first_ts: number
  last_ts: number
  sample_value?: string
}

export interface AdoptTag {
  name: string
  data_type: string
  addr?: string
  unit?: string
  desc?: string
}

export const fetchDiscoveries = (devId?: string) =>
  apiFetch<Discovery[]>('/discoveries', { query: devId ? { dev_id: devId } : {} })

export const clearDiscoveries = (devId?: string) =>
  apiFetch<{ status?: string; cleared?: number }>('/discovery/clear', {
    method: 'POST',
    body: devId ? { dev_id: devId } : {},
  })

export const adoptDiscoveries = (modelId: string, tags: AdoptTag[]) =>
  apiFetch<{ status?: string; merged?: number; swept?: number }>('/discovery/adopt', {
    method: 'POST',
    body: { model_id: modelId, tags },
  })
