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
  const loading = ref(false)
  const error = ref('')
  const scriptCatalog = ref<ScriptCatalog>({ items: [] })
  const modelCatalog = ref<ModelCatalog>({ items: [] })
  const scriptError = ref('')
  const modelError = ref('')
  const modelErrorCode = ref('')
  const modelsLoaded = ref(false)

  async function loadScripts(): Promise<void> {
    loading.value = true
    scriptError.value = ''
    try {
      scriptCatalog.value = await fetchScriptCatalog()
    } catch (e) {
      scriptCatalog.value = { items: [] }
      scriptError.value = e instanceof ApiError || e instanceof Error ? e.message : 'Hub 不可达'
    } finally {
      loading.value = false
    }
  }

  async function loadModels(projection?: string): Promise<void> {
    loading.value = true
    modelError.value = ''
    modelErrorCode.value = ''
    try {
      modelCatalog.value = await fetchModelCatalog(projection)
      modelsLoaded.value = true
    } catch (e) {
      modelCatalog.value = { items: [] }
      modelErrorCode.value = e instanceof ApiError ? e.code : ''
      modelError.value = e instanceof ApiError || e instanceof Error ? e.message : '平台不可达'
    } finally {
      loading.value = false
    }
  }

  async function install(idVersion: string): Promise<string[]> {
    const r = await installScript(idVersion)
    await loadScripts()
    return r?.applied ?? []
  }

  async function pull(payload: { projection?: string; models?: string[] }): Promise<number> {
    const r = await pullModels(payload)
    await loadModels(payload.projection)
    return r?.applied ?? 0
  }

  const scriptCount = computed(() => scriptCatalog.value.items.length)
  const modelCount = computed(() => modelCatalog.value.items.length)

  return {
    loading,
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
