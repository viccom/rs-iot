// frontend-v2/src/stores/models.ts
// 设备模型 store（AUV2-T9）：模型/设备/同步状态加载；建/改/复刻/解除托管/删除/批量升级。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  adoptModel,
  batchDevreg,
  cloneModel,
  createModel,
  deleteModel,
  detachModel,
  fetchDevmodels,
  fetchDevreg,
  fetchSyncStatus,
  retarget,
  retireModel,
  updateModel,
  type RetargetRequest,
} from '../api/models'
import { fetchRoster } from '../api/instances'
import { fetchSummary } from '../api/data'
import { ApiError } from '../api/http'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import { buildDevregRows, buildModelRows, deriveSyncInfo, type ManagedModelStatus } from '../lib/modelsModel'
import { createTtlLoader } from '../lib/ttl'

export const useModelsStore = defineStore('models', () => {
  const loading = ref(false)
  const error = ref('')
  const models = ref<Record<string, DeviceModel>>({})
  const devreg = ref<Record<string, DeviceEntry>>({})
  const syncModels = ref<ManagedModelStatus[]>([])
  const syncOk = ref(true)
  const roster = ref<{ inst_id: string; devices?: { devid: string }[] }[]>([])
  const summary = ref<{ devid: string; last_ts?: number }[]>([])

  const loader = createTtlLoader(15_000, async () => {
    loading.value = true
    error.value = ''
    try {
      const [m, d, s, r, sum] = await Promise.all([
        fetchDevmodels(),
        fetchDevreg(),
        fetchSyncStatus()
          .then((x): { ok: boolean; models: ManagedModelStatus[] } => ({ ok: true, models: x?.models ?? [] }))
          .catch((): { ok: boolean; models: ManagedModelStatus[] } => ({ ok: false, models: [] })),
        fetchRoster().catch(() => []),
        fetchSummary()
          .then((x) => (Array.isArray(x?.devices) ? x.devices : []))
          .catch(() => []),
      ])
      models.value = m ?? {}
      devreg.value = d ?? {}
      syncOk.value = s.ok
      syncModels.value = s.models
      roster.value = r ?? []
      summary.value = Array.isArray(sum) ? sum : []
      return true
    } catch (e) {
      error.value = e instanceof ApiError || e instanceof Error ? e.message : '加载模型失败'
      return false
    } finally {
      loading.value = false
    }
  })
  /** RV-31：短 TTL（15s）缓存；force=true 强制重拉（重试/变更后）。 */
  const load = (force = false) => loader.load(force)

  const rows = computed(() => buildModelRows(models.value, devreg.value, syncModels.value))
  /** 平台同步状态条（从 `{models}` 派生：connected=请求成功、projection/lastSync 取条目汇总）。 */
  const syncInfo = computed(() => deriveSyncInfo(syncOk.value, syncModels.value))

  async function save(mode: 'create' | 'edit', model: DeviceModel): Promise<void> {
    if (mode === 'create') await createModel(model)
    else await updateModel(model)
    await load(true)
  }

  /** 复刻为本地：可指定新 id；retarget=true 时把原模型引用设备切到副本（devreg/retarget）。 */
  async function clone(
    m: DeviceModel,
    newId?: string,
    retargetRefs = false,
  ): Promise<{ model_id: string; retargeted: number; restartRequired: boolean }> {
    const targetId = newId || `${m.model_id}-local`
    const r = await cloneModel(m.model_id, targetId)
    const modelId = r?.model_id ?? targetId
    let retargeted = 0
    let restartRequired = false
    if (retargetRefs) {
      const res = await retarget({ from_model: m.model_id, to_model: modelId })
      retargeted = res?.retargeted ?? 0
      restartRequired = !!res?.restart_required
    }
    await load(true)
    return { model_id: modelId, retargeted, restartRequired }
  }

  async function detach(modelId: string): Promise<void> {
    await detachModel(modelId)
    await load(true)
  }

  async function remove(modelId: string): Promise<void> {
    await deleteModel(modelId)
    await load(true)
  }

  async function upgrade(req: RetargetRequest) {
    const r = await retarget(req)
    await load(true)
    return r
  }

  /** 平台模型 adopt（rest-api §4.20）：本地记录 → 替换并挂 provenance 转托管只读。 */
  async function adopt(payload: Record<string, unknown>): Promise<{ model_id?: string }> {
    const r = await adoptModel(payload)
    await load(true)
    return r ?? {}
  }

  /** 退役平台托管模型（仅托管记录；有设备引用 409 referenced）。 */
  async function retire(modelId: string): Promise<void> {
    await retireModel(modelId)
    await load(true)
  }

  /** 批量登记设备（POST /devreg/batch，整批原子）。 */
  async function batchRegister(devices: DeviceEntry[]): Promise<{ count?: number; devids?: string[] }> {
    const r = await batchDevreg(devices)
    await load(true)
    return r ?? {}
  }

  const devRows = computed(() => buildDevregRows(devreg.value, roster.value, summary.value))

  return { loading, error, models, devreg, roster, summary, syncModels, syncInfo, rows, devRows, load, save, clone, detach, remove, upgrade, adopt, retire, batchRegister }
})
