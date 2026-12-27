// frontend-v2/src/api/secret.ts
// 平台凭证 secret（rest-api §4.11）：GET /secret/list、POST /secret/set、DELETE /secret?ref=。
import { apiFetch } from './http'

export interface SecretEntry {
  ref: string
  masked: string
}

export const listSecrets = () => apiFetch<SecretEntry[]>('/secret/list')

export const setSecret = (ref: string, value: string) =>
  apiFetch<{ status?: string; ref?: string }>('/secret/set', { method: 'POST', body: { ref, value } })

export const deleteSecret = (ref: string) =>
  apiFetch<{ status?: string; ref?: string }>('/secret', { method: 'DELETE', query: { ref } })
