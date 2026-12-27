// frontend-v2/src/stores/market.ts
// 市场 store（AUV2-T11）：两市场数据独立加载（互不混排），安装/拉取动作。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  fetchModelCatalog,
  fetchScriptCatalog,
  installScript,
  pullModels,
  type ModelCatalog,
  type ScriptCatalog,
} from '../api/market'
import { ApiError } from '../api/http'

export const useMarketStore = defineStore('market', () => {
  const scriptLoading = ref(false)
  const modelLoading = ref(false)
  const loading = computed(() => scriptLoading.value || modelLoading.value)
  const error = ref('')
  const scriptCatalog = ref<ScriptCatalog>({ items: [] })
  const modelCatalog = ref<ModelCatalog>({ items: [] })
  const scriptError = ref('')
  const modelError = ref('')
  const modelErrorCode = ref('')
  const modelsLoaded = ref(false)

  async function loadScripts(): Promise<void> {
    scriptLoading.value = true
    scriptError.value = ''
    try {
      const r = await fetchScriptCatalog()
      const rawItems = r && Array.isArray(r.items) ? r.items : []
      scriptCatalog.value = {
        channel: r?.channel,
        generated_at: r?.generated_at,
        // RV-14：响应归一化（roles 恒数组，防模板崩溃）
        items: rawItems.map((it) => ({ ...it, roles: Array.isArray(it.roles) ? it.roles : [] })),
      }
    } catch (e) {
      scriptCatalog.value = { items: [] }
      scriptError.value = e instanceof ApiError || e instanceof Error ? e.message : 'Hub 不可达'
    } finally {
      scriptLoading.value = false
    }
  }

  async function loadModels(projection?: string): Promise<void> {
    modelLoading.value = true
    modelError.value = ''
    modelErrorCode.value = ''
    try {
      const r = await fetchModelCatalog(projection)
      const rawItems = r && Array.isArray(r.items) ? r.items : []
      modelCatalog.value = {
        projection: r?.projection,
        schema: r?.schema,
        items: rawItems.map((it) => ({
          ...it,
          roles: Array.isArray((it as { roles?: unknown }).roles) ? (it as { roles?: string[] }).roles : undefined,
          category: it.category ?? '',
          vendor: it.vendor ?? '',
          model_code: it.model_code ?? it.model_id ?? '',
        })) as typeof rawItems,
      }
      modelsLoaded.value = true
    } catch (e) {
      modelCatalog.value = { items: [] }
      modelErrorCode.value = e instanceof ApiError ? e.code : ''
      modelError.value = e instanceof ApiError || e instanceof Error ? e.message : '平台不可达'
    } finally {
      modelLoading.value = false
    }
  }

  /** 安装脚本包：/lua/packages/sync 的 applied 是 SyncChange 对象数组，回传可读名称。 */
  async function install(idVersion: string): Promise<string[]> {
    const r = await installScript(idVersion)
    await loadScripts()
    const applied = Array.isArray(r?.applied) ? (r.applied as unknown[]) : []
    return applied.map((x) => {
      if (typeof x === 'string') return x
      const o = (x ?? {}) as { install_name?: string; id?: string; to?: string }
      return o.install_name || o.id || o.to || ''
    }).filter(Boolean)
  }

  /** 拉取平台模型：/devmodel/pull 的 applied 是模型 id 数组，返回数量。 */
  async function pull(payload: { projection?: string; models?: string[] }): Promise<number> {
    const r = await pullModels(payload)
    await loadModels(payload.projection)
    const applied = (r as { applied?: unknown })?.applied
    if (Array.isArray(applied)) return applied.length
    return typeof applied === 'number' ? applied : 0
  }

  const scriptCount = computed(() => scriptCatalog.value.items.length)
  const modelCount = computed(() => modelCatalog.value.items.length)

  return {
    loading,
    scriptLoading,
    modelLoading,
    error,
    scriptCatalog,
    modelCatalog,
    scriptError,
    modelError,
    modelErrorCode,
    modelsLoaded,
    scriptCount,
    modelCount,
    loadScripts,
    loadModels,
    install,
    pull,
  }
})
