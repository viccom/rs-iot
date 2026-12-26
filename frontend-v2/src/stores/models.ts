// frontend-v2/src/stores/models.ts
// 设备模型 store（AUV2-T9）：模型/设备/同步状态加载；建/改/复刻/解除托管/删除/批量升级。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  cloneModel,
  createModel,
  deleteModel,
  detachModel,
  fetchDevmodels,
  fetchDevreg,
  fetchSyncStatus,
  retarget,
  updateModel,
  type RetargetRequest,
} from '../api/models'
import { ApiError } from '../api/http'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import { buildModelRows, deriveSyncInfo, type ManagedModelStatus } from '../lib/modelsModel'

export const useModelsStore = defineStore('models', () => {
  const loading = ref(false)
  const error = ref('')
  const models = ref<Record<string, DeviceModel>>({})
  const devreg = ref<Record<string, DeviceEntry>>({})
  const syncModels = ref<ManagedModelStatus[]>([])
  const syncOk = ref(true)

  async function load(): Promise<void> {
    loading.value = true
    error.value = ''
    try {
      const [m, d, s] = await Promise.all([
        fetchDevmodels(),
        fetchDevreg(),
        fetchSyncStatus()
          .then((r): { ok: boolean; models: ManagedModelStatus[] } => ({ ok: true, models: r?.models ?? [] }))
          .catch((): { ok: boolean; models: ManagedModelStatus[] } => ({ ok: false, models: [] })),
      ])
      models.value = m ?? {}
      devreg.value = d ?? {}
      syncOk.value = s.ok
      syncModels.value = s.models
    } catch (e) {
      error.value = e instanceof ApiError || e instanceof Error ? e.message : '加载模型失败'
    } finally {
      loading.value = false
    }
  }

  const rows = computed(() => buildModelRows(models.value, devreg.value, syncModels.value))
  /** 平台同步状态条（从 `{models}` 派生：connected=请求成功、projection/lastSync 取条目汇总）。 */
  const syncInfo = computed(() => deriveSyncInfo(syncOk.value, syncModels.value))

  async function save(mode: 'create' | 'edit', model: DeviceModel): Promise<void> {
    if (mode === 'create') await createModel(model)
    else await updateModel(model)
    await load()
  }

  async function clone(m: DeviceModel, newId?: string): Promise<string> {
    const payload = newId ? { ...m, model_id: newId, provenance: null } : { ...m, model_id: `${m.model_id}-local`, provenance: null }
    const r = await cloneModel(payload)
    await load()
    return r?.model_id ?? payload.model_id
  }

  async function detach(modelId: string): Promise<void> {
    await detachModel(modelId)
    await load()
  }

  async function remove(modelId: string): Promise<void> {
    await deleteModel(modelId)
    await load()
  }

  async function upgrade(req: RetargetRequest) {
    const r = await retarget(req)
    await load()
    return r
  }

  return { loading, error, models, devreg, syncModels, syncInfo, rows, load, save, clone, detach, remove, upgrade }
})
