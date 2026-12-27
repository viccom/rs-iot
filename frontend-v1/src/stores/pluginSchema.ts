// frontend/src/stores/pluginSchema.ts
// 插件 app_config schema store（V2G-G5）：后端 `GET /plugins` 下发为单一事实源，
// 本地 `lib/pluginSchemas.ts` 仅作离线/旧后端回落（灰度期两套并存）。
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { apiFetch } from '../api/fetch'
import type { PluginField } from '../lib/pluginSchemas'

/** 后端 `/plugins` 响应形状（形状版本 + 各插件字段表）。 */
export interface PluginsPayload {
  sources: string[]
  sinks: string[]
  schema_version: number
  schemas: Array<{ app_code: string; fields: PluginField[] }>
}

/** 本前端识别的 schema 形状版本；后端版本不同则整体回退本地镜像。 */
const SUPPORTED_SCHEMA_VERSION = 1

export const usePluginSchemaStore = defineStore('pluginSchema', () => {
  /** 后端 schema（app_code → fields）；`null` = 尚未加载。 */
  const remote = ref<Record<string, PluginField[]> | null>(null)
  /** 已加载标记（含失败——失败也标记，避免重复打后端）。 */
  const loaded = ref(false)

  /** 拉取后端 schema；失败静默（前端回落本地镜像，不阻断建实例表单）。 */
  async function load(): Promise<void> {
    if (loaded.value) return
    try {
      const r = await apiFetch('/api/rsiot/api/v1/plugins')
      if (!r.ok) return
      const v = (await r.json()) as Partial<PluginsPayload>
      // 形状版本不识别 → 忽略后端 schema（前端回退本地镜像）。
      if (v.schema_version !== SUPPORTED_SCHEMA_VERSION) return
      if (!Array.isArray(v.schemas)) return
      const out: Record<string, PluginField[]> = {}
      for (const s of v.schemas) {
        if (s?.app_code && Array.isArray(s.fields)) out[s.app_code] = s.fields
      }
      remote.value = out
      loaded.value = true
    } catch {
      // 静默回落本地镜像；**不置 loaded**——网络/旧后端失败后下次可重试
      //（否则一次抖动会让本会话永远只用本地镜像）。
    }
  }

  /** 某 app_code 的 schema：优先后端，无则 `null`（调用方回落本地镜像）。 */
  function remoteSchemaFor(appCode: string): PluginField[] | null {
    return remote.value?.[appCode] ?? null
  }

  return { remote, loaded, load, remoteSchemaFor }
})
