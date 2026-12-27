// frontend-v2/src/api/config.ts
import { apiFetch } from './http'

export const fetchConfig = () => apiFetch<Record<string, unknown>>('/config')
