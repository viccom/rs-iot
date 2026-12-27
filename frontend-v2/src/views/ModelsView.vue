<script setup lang="ts">
// 设备模型（AUV2-T9；FIX4）：设备模型/设备注册双 Tab；同步状态；详情抽屉；建/改/复刻（新 ID+retarget）/
// 解除托管（二次确认）/删除（二次确认）/申请发布（本地导出）；设备注册表含归属实例/最近采到；批量升级。
import { computed, onMounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Tag from '../components/ui/Tag.vue'
import Badge from '../components/ui/Badge.vue'
import Search from '../components/ui/Search.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import ModelFormDrawer from '../components/domain/models/ModelFormDrawer.vue'
import ModelDetailDrawer from '../components/domain/models/ModelDetailDrawer.vue'
import DiscoveryPanel from '../components/domain/models/DiscoveryPanel.vue'
import PublishDrawer, { type PublishTarget } from '../components/domain/PublishDrawer.vue'
import { useModelsStore } from '../stores/models'
import { buildBatchDevices, parseAdoptJson, type BatchDeviceRow, type ModelRow } from '../lib/modelsModel'
import { fmtAgo, fmtTime } from '../lib/format'
import { useNow } from '../lib/now'
import type { DeviceModel } from '../lib/devmeta'
import { ApiError } from '../api/http'
import { useToast } from '../lib/toast'

const store = useModelsStore()
const tab = ref('models')
const q = ref('')
const formOpen = ref(false)
const formMode = ref<'create' | 'edit'>('create')
const editing = ref<DeviceModel | null>(null)
const { toast, showToast } = useToast(3000)
/** 30s ticker：刷新设备注册表「最近采到」相对时间。 */
const now = useNow(30_000)

const rows = computed(() => {
  const needle = q.value.trim().toLowerCase()
  return needle ? store.rows.filter((r) => `${r.model_id} ${r.name} ${r.protocol}`.toLowerCase().includes(needle)) : store.rows
})
const devRows = computed(() => store.devRows)
const managedCount = computed(() => store.rows.filter((r) => r.managed).length)

const discCount = ref<number | null>(null)
const tabs = computed(() => [
  { value: 'models', label: '设备模型', count: store.rows.length },
  { value: 'devreg', label: '设备注册', count: devRows.value.length },
  { value: 'disc', label: '发现队列', count: discCount.value ?? undefined },
])
/** 发现队列采纳时可选目标：仅本地模型（平台托管 409 platform_managed）。 */
const localModelOptions = computed(() =>
  store.rows.filter((r) => !r.managed).map((r) => ({ model_id: r.model_id, name: r.name })),
)

onMounted(() => void store.load())

function openCreate() {
  formMode.value = 'create'
  editing.value = null
  formOpen.value = true
}
function openEdit(id: string) {
  formMode.value = 'edit'
  // RV-12：store.models 键可能带 revision 或与 model_id 不同，回退按字段匹配，避免编辑抽屉拿到空模型
  editing.value = store.models[id] ?? Object.values(store.models).find((m) => m.model_id === id) ?? null
  formOpen.value = true
}

async function submit(m: DeviceModel) {
  try {
    await store.save(formMode.value, m)
    formOpen.value = false
    showToast('已保存模型')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  }
}

// ── 详情抽屉 ──
const detailId = ref('')
const detailRow = computed<ModelRow | null>(() => store.rows.find((r) => r.model_id === detailId.value) ?? null)
const detailModel = computed<DeviceModel | null>(() => {
  const id = detailId.value
  if (!id) return null
  return store.models[id] ?? Object.values(store.models).find((m) => m.model_id === id) ?? null
})

// ── 复刻（新 ID + 可选 retarget） ──
const cloneSrc = ref<ModelRow | null>(null)
const cloneNew = ref('')
const cloneRetarget = ref(false)
function openClone(id: string) {
  const r = store.rows.find((x) => x.model_id === id)
  if (!r) return
  cloneSrc.value = r
  cloneNew.value = `${r.model_id}-local`
  cloneRetarget.value = false
}
const cloning = ref(false)
async function confirmClone() {
  const src = cloneSrc.value
  if (!src || cloning.value) return
  const newId = cloneNew.value.trim()
  if (!newId) {
    showToast('新模型 ID 不能为空', 'bad')
    return
  }
  if (store.rows.some((r) => r.model_id === newId)) {
    showToast(`模型 ID 已存在：${newId}`, 'bad')
    return
  }
  const m = store.models[src.model_id] ?? Object.values(store.models).find((x) => x.model_id === src.model_id)
  if (!m) {
    showToast('模型对象缺失，无法复刻', 'bad')
    return
  }
  cloning.value = true
  try {
    const r = await store.clone(m, newId, cloneRetarget.value && src.refs > 0)
    cloneSrc.value = null
    showToast(
      `已复刻为 ${r.model_id}` +
        (r.retargeted ? `；${r.retargeted} 台设备已 retarget${r.restartRequired ? '，运行中实例需重启' : ''}` : ''),
    )
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  } finally {
    cloning.value = false
  }
}

// ── 解除托管 / 删除 二次确认 ──
const detachAsk = ref('')
const detaching = ref(false)
async function confirmDetach() {
  const id = detachAsk.value
  if (!id || detaching.value) return
  detaching.value = true
  try {
    await store.detach(id)
    detachAsk.value = ''
    showToast('已解除托管，转为本地可编辑')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  } finally {
    detaching.value = false
  }
}
const delAsk = ref('')
const deleting = ref(false)
async function confirmDelete() {
  const id = delAsk.value
  if (!id || deleting.value) return
  deleting.value = true
  try {
    await store.remove(id)
    delAsk.value = ''
    showToast(`已删除 ${id}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '删除失败', 'bad')
  } finally {
    deleting.value = false
  }
}

// ── 申请发布（本地导出入口） ──
const publishOpen = ref(false)
const publishTarget = ref<PublishTarget | null>(null)
function openPublish(id: string) {
  publishTarget.value = { kind: 'model', id }
  publishOpen.value = true
}

// ── E 导入平台模型（sync/adopt） ──
const adoptOpen = ref(false)
const adoptJson = ref('')
const adoptError = ref('')
const adoptBusy = ref(false)
function openAdopt() {
  adoptJson.value = ''
  adoptError.value = ''
  adoptOpen.value = true
}
function onAdoptFile(e: Event) {
  const input = e.target as HTMLInputElement
  const f = input.files?.[0]
  if (!f) return
  if (f.size > 8 * 1024 * 1024) {
    adoptError.value = `文件过大（${(f.size / 1024 / 1024).toFixed(1)} MiB），上限 8 MiB`
    input.value = ''
    return
  }
  adoptError.value = ''
  const rd = new FileReader()
  rd.onload = () => {
    adoptJson.value = String(rd.result ?? '')
  }
  rd.onerror = () => {
    adoptError.value = '读取文件失败，请重试或直接粘贴 JSON'
  }
  rd.readAsText(f)
}
async function submitAdopt() {
  const parsed = parseAdoptJson(adoptJson.value)
  if (!parsed.ok) {
    adoptError.value = parsed.error
    return
  }
  const local = store.rows.find((r) => r.model_id === parsed.modelId)
  if (local?.managed) {
    adoptError.value = `409 platform_managed：${parsed.modelId} 已是平台托管模型`
    return
  }
  if (!local) {
    adoptError.value = `404：本机无对应本地记录 ${parsed.modelId}（adopt 仅针对已存在的本地记录，model_id == source_id@revision）`
    return
  }
  adoptBusy.value = true
  adoptError.value = ''
  try {
    const r = await store.adopt(parsed.payload)
    adoptOpen.value = false
    showToast(`已接入平台模型 ${r.model_id ?? parsed.modelId}（POST /api/v1/sync/adopt · 已挂 provenance，只读）`)
  } catch (e) {
    adoptError.value = e instanceof Error ? e.message : 'adopt 失败'
  } finally {
    adoptBusy.value = false
  }
}

// ── E 退役平台托管模型（sync/retire） ──
const retireAsk = ref('')
const retireBlock = ref('')
const retireBlockRefs = ref<string[]>([])
const retiring = ref(false)
function askRetire(id: string) {
  const refs = Object.values(store.devreg)
    .filter((d) => d.model === id)
    .map((d) => d.devid)
  if (refs.length) {
    retireBlock.value = id
    retireBlockRefs.value = refs
    return
  }
  retireAsk.value = id
}
async function confirmRetire() {
  const id = retireAsk.value
  if (!id) return
  retiring.value = true
  try {
    await store.retire(id)
    retireAsk.value = ''
    showToast(`已退役平台托管模型 ${id}（POST /api/v1/sync/retire）`)
  } catch (e) {
    retireAsk.value = ''
    showToast(e instanceof Error ? e.message : '退役失败', 'bad')
  } finally {
    retiring.value = false
  }
}

// ── F 设备注册批量登记（devreg/batch 整批原子） ──
const batchOpen = ref(false)
const batchRows = ref<BatchDeviceRow[]>([])
const batchError = ref('')
const batchBusy = ref(false)
const modelIds = computed(() => store.rows.map((r) => r.model_id))
function openBatch() {
  batchRows.value = [{ devid: '', model: modelIds.value[0] ?? '', params: '' }]
  batchError.value = ''
  batchOpen.value = true
}
function addBatchRow() {
  batchRows.value.push({ devid: '', model: modelIds.value[0] ?? '', params: '' })
}
function removeBatchRow(i: number) {
  batchRows.value = batchRows.value.filter((_, idx) => idx !== i)
}
async function submitBatch() {
  const b = buildBatchDevices(batchRows.value, modelIds.value)
  if (!b.ok) {
    batchError.value = b.error
    return
  }
  batchBusy.value = true
  batchError.value = ''
  try {
    const r = await store.batchRegister(b.devices)
    batchOpen.value = false
    const devids = r.devids ?? b.devices.map((d) => d.devid)
    showToast(`批量登记完成：count=${r.count ?? devids.length} · devids=[${devids.join(',')}]（POST /api/v1/devreg/batch，整批原子）`)
  } catch (e) {
    batchError.value = e instanceof Error ? e.message : '批量登记失败'
  } finally {
    batchBusy.value = false
  }
}

// 批量升级
const upOpen = ref(false)
const upFrom = ref('')
const upTo = ref('')
const upDevids = ref<string[]>([])
const upError = ref('')
const fromModelOptions = computed(() => [...new Set(Object.values(store.devreg).map((d) => d.model))].sort())
const toModelOptions = computed(() => {
  const code = upFrom.value.split('@')[0]
  return Object.keys(store.models).filter((id) => id.split('@')[0] === code && id !== upFrom.value).sort()
})
const candidates = computed(() => Object.values(store.devreg).filter((d) => d.model === upFrom.value))
/** 可升级设备：模型编码在本机存在多个 revision 的已注册设备（原型「可升级设备」计数）。 */
const upgradableCount = computed(() => {
  const revs: Record<string, number> = {}
  for (const id of Object.keys(store.models)) revs[id.split('@')[0]] = (revs[id.split('@')[0]] ?? 0) + 1
  return Object.values(store.devreg).filter((d) => (revs[d.model.split('@')[0]] ?? 0) > 1).length
})

const upBusy = ref(false)
function openUpgrade() {
  upFrom.value = ''
  upTo.value = ''
  upDevids.value = []
  upError.value = ''
  upOpen.value = true
}
function closeUpgrade() {
  upOpen.value = false
  upDevids.value = []
}
async function doUpgrade() {
  if (upBusy.value) return
  upError.value = ''
  if (!upFrom.value || !upTo.value) {
    upError.value = '选择源模型与目标模型'
    return
  }
  upBusy.value = true
  try {
    const r = await store.upgrade({ from_model: upFrom.value, to_model: upTo.value, devids: upDevids.value.length ? upDevids.value : undefined })
    closeUpgrade()
    showToast(`已升级 ${r?.retargeted ?? candidates.value.length} 台${r?.restart_required ? ' · 运行中实例需重启' : ''}`)
  } catch (e) {
    const details = e instanceof ApiError ? JSON.stringify(e.details ?? {}) : ''
    upError.value = `${e instanceof Error ? e.message : '升级失败'} ${details}`
  } finally {
    upBusy.value = false
  }
}
</script>

<template>
  <PageHead title="设备模型" sub="本地模型与设备注册 · 云端型号请到「市场」浏览安装（安装后为平台托管只读）">
    <template #actions>
      <RouterLink class="btn" :to="{ name: 'market', query: { tab: 'models' } }"><Icon name="store" />浏览模型市场</RouterLink>
      <Button icon="cloud" title="POST /api/v1/sync/adopt · 平台模型 JSON（含 provenance）" @click="openAdopt()">导入平台模型</Button>
      <Button variant="primary" icon="plus" @click="openCreate()">新建模型</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabs" label="模型页签" />

  <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load(true)">重试</Button></div>
  <div v-if="store.loading && store.rows.length === 0" class="card card-b"><Skeleton :rows="5" /></div>
  <template v-else-if="tab === 'models'">
    <div class="source-bar">
      <div class="grow">
        <div class="src-title"><Icon name="cloud" size="sm" />平台同步状态
          <Badge :tone="store.syncInfo.connected ? 'ok' : 'off'">{{ store.syncInfo.connected ? '已连接' : '未连接' }}</Badge>
        </div>
        <div class="url mono cell-sub">GET /api/v1/sync/status · projection={{ store.syncInfo.projection || '—' }} · 托管 {{ store.syncInfo.managed }}</div>
      </div>
      <div><div class="cell-sub">托管模型</div><div>{{ managedCount }}</div></div>
      <div><div class="cell-sub">最近同步</div><div>{{ fmtTime(store.syncInfo.lastSync) }}</div></div>
      <Button icon="refresh" @click="store.load(true)">刷新状态</Button>
    </div>

    <div class="toolbar">
      <Search v-model="q" placeholder="搜索模型" label="搜索模型" />
      <span class="spacer" />
      <Tag variant="managed">平台托管 {{ managedCount }}</Tag>
      <Tag>本地 {{ rows.length - managedCount }}</Tag>
    </div>

    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>模型</th><th>来源</th><th>版本 / 修订</th><th class="num">点数</th><th class="num">引用设备</th><th>同步状态</th><th>编辑</th><th style="text-align: right">操作</th></tr></thead>
          <tbody>
            <tr v-for="r in rows" :key="r.model_id">
              <td><span class="cell-main">{{ r.name }}</span><div v-if="r.name !== r.model_id" class="cell-sub mono">{{ r.model_id }}</div></td>
              <td><Tag :variant="r.managed ? 'managed' : 'default'">{{ r.source }}</Tag></td>
              <td class="mono cell-sub">{{ r.revision ?? '—' }}</td>
              <td class="num">{{ r.points }}</td>
              <td class="num">{{ r.refs }}</td>
              <td><Badge :tone="r.managed ? 'info' : 'off'">{{ r.managed ? '平台托管' : '本地' }}</Badge></td>
              <td>
                <Button size="sm" icon="edit" :disabled="r.managed" :title="r.managed ? '平台托管只读：复刻或解除托管后可编辑' : ''" @click="openEdit(r.model_id)">编辑</Button>
              </td>
              <td>
                <div class="row-actions">
                  <Button size="sm" icon="eye" @click="detailId = r.model_id">查看</Button>
                  <template v-if="r.managed">
                    <Button size="sm" icon="copy" @click="openClone(r.model_id)">复刻</Button>
                    <Button size="sm" icon="unlink" @click="detachAsk = r.model_id">解除托管</Button>
                    <Button size="sm" variant="danger" icon="trash" title="POST /api/v1/sync/retire" @click="askRetire(r.model_id)">退役</Button>
                  </template>
                  <template v-else>
                    <Button size="sm" icon="upload" @click="openPublish(r.model_id)">申请发布</Button>
                    <Button size="sm" variant="danger" icon="trash" @click="delAsk = r.model_id">删除</Button>
                  </template>
                </div>
              </td>
            </tr>
            <tr v-if="rows.length === 0"><td colspan="8"><div class="muted-box">还没有模型：新建本地模型，或到市场安装</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      新建走 <span class="mono">devmodel/set</span>（create-only，重名 409）；编辑走 <span class="mono">devmodel/update</span>（整包替换 + 引用预检，引用设备需重启实例生效）。
      平台托管只读：可「复刻为本地（保留原包）」、「解除托管（原地）」或「退役」（<span class="mono">POST /api/v1/sync/retire</span>：仅托管记录，有设备引用 409 <span class="mono">referenced</span>，无引用则删除托管记录）；本地模型可「申请发布到市场」（云端账户待接入；本地导出入口已可用）。
      「导入平台模型」走 <span class="mono">POST /api/v1/sync/adopt</span>：仅针对已存在的本地记录（<span class="mono">model_id == source_id@revision</span>）替换并挂 provenance（content_hash 按原始 JSON 复核）。
    </p>
  </template>

  <template v-else-if="tab === 'devreg'">
    <div class="source-bar">
      <div class="grow">
        <div class="src-title"><Icon name="trend-up" size="sm" />批量升级设备模型 <Badge tone="off">不自动改动已有设备</Badge></div>
        <div class="url mono cell-sub">POST /api/v1/devreg/retarget · {from_model, to_model, devids?} · 整批原子，校验 params / overrides</div>
      </div>
      <div><div class="cell-sub">可升级设备</div><div>{{ upgradableCount }}</div></div>
      <Button icon="plus" title="POST /api/v1/devreg/batch · 整批原子" @click="openBatch()">批量登记</Button>
      <Button variant="primary" icon="trend-up" @click="openUpgrade()">批量升级向导</Button>
    </div>

    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>设备</th><th>模型</th><th>实例化参数</th><th>归属实例</th><th>最近采到</th></tr></thead>
          <tbody>
            <tr v-for="d in devRows" :key="d.devid">
              <td class="mono cell-main">{{ d.devid }}</td>
              <td class="mono">{{ d.model }}</td>
              <td class="mono cell-sub">{{ d.params }}</td>
              <td class="mono cell-sub">{{ d.inst }}</td>
              <td class="cell-sub">{{ fmtAgo(d.last_ts, now) }}</td>
            </tr>
            <tr v-if="devRows.length === 0"><td colspan="5"><div class="muted-box">还没有注册设备：在实例表单「按模型新建并绑定」后会出现在这里</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      设备注册表为全局所有设备：从实例表单「按模型新建并绑定」创建的设备也会出现在这里，可被其他实例复用。点表在实例启动时展开：<span class="mono">retarget</span> 成功后运行中的采集实例需重启才按新模型采集（响应 <span class="mono">restart_required=true</span>）；任一设备校验失败整批 409 并带冲突明细。
      「批量登记」走 <span class="mono">POST /api/v1/devreg/batch</span>：语义同逐条 devreg/set（upsert），整批原子（先全部校验后写，任一失败 400 <span class="mono">validation_failed</span> 整批不写；空 devices 400），返回 count / devids。
    </p>
  </template>

  <DiscoveryPanel
    v-else
    :local-models="localModelOptions"
    @count="(n) => (discCount = n)"
    @changed="store.load(true)"
    @notify="(m, t) => showToast(m, t)"
  />

  <ModelDetailDrawer
    :open="!!detailId"
    :model="detailModel"
    :row="detailRow"
    @close="detailId = ''"
    @edit="(id) => { detailId = ''; openEdit(id) }"
    @clone="(id) => { detailId = ''; openClone(id) }"
    @detach="(id) => { detailId = ''; detachAsk = id }"
    @publish="(id) => { detailId = ''; openPublish(id) }"
  />
  <ModelFormDrawer :open="formOpen" :mode="formMode" :model="editing" @close="formOpen = false" @submit="submit" />
  <PublishDrawer :open="publishOpen" :target="publishTarget" @close="publishOpen = false" />

  <!-- 复刻为本地：新 ID + 可选 retarget 引用设备 -->
  <Modal
    :open="!!cloneSrc"
    :title="`复刻为本地模型 · ${cloneSrc?.model_id ?? ''}`"
    icon="copy"
    :busy="cloning"
    confirm-text="确认复刻"
    @cancel="cloneSrc = null"
    @confirm="confirmClone"
  >
    <p class="cell-sub" style="font-size: 13px">
      复制本机已安装版本 <span class="mono">{{ cloneSrc?.model_id }}</span> 的点表 / 参数 / 通讯档案为新的本地 model_id，并去掉 provenance；<b>原平台托管版本保留</b>，仍可继续接收平台升级。
    </p>
    <div class="field"><label for="clone-id">新模型 ID</label><input id="clone-id" v-model="cloneNew" class="input" /></div>
    <template v-if="(cloneSrc?.refs ?? 0) > 0">
      <label class="rt-opt" style="margin-top: 8px">
        <input v-model="cloneRetarget" type="checkbox" />
        <span>同时把引用该模型的 {{ cloneSrc?.refs }} 台设备切到本地副本（POST /api/v1/devreg/retarget）</span>
      </label>
      <div class="cell-sub" style="margin-top: 4px; padding-left: 20px">成功后运行中的采集实例需重启（<span class="mono">restart_required=true</span>）。</div>
    </template>
  </Modal>

  <!-- 解除托管（原地）危险确认 -->
  <Modal
    :open="!!detachAsk"
    :title="`解除托管（原地） · ${detachAsk}`"
    icon="unlink"
    danger
    :busy="detaching"
    confirm-text="确认解除托管"
    @cancel="detachAsk = ''"
    @confirm="confirmDetach"
  >
    <p class="cell-sub" style="font-size: 13px">
      保留原 model_id <span class="mono">{{ detachAsk }}</span> 与所有设备引用关系，仅清除 provenance（<span class="mono">POST /api/v1/sync/detach</span>）；原平台版本后续升级不再作用于它，模型变为本地可编辑。
    </p>
    <p class="note warn" style="margin-top: 10px">这是高级动作：原托管版本后续升级不再作用于它；保留原 ID 与引用关系，不会生成副本。需要保留托管版本同时修改时，请改用「复刻为本地」。</p>
  </Modal>

  <!-- 删除本地模型确认 -->
  <Modal
    :open="!!delAsk"
    :title="`删除模型 · ${delAsk}`"
    icon="trash"
    danger
    :busy="deleting"
    confirm-text="删除"
    @cancel="delAsk = ''"
    @confirm="confirmDelete"
  >
    <p class="cell-sub" style="font-size: 13px">
      删除本地模型 <span class="mono">{{ delAsk }}</span>（<span class="mono">POST /api/v1/devmodel/delete</span>）。若仍有设备引用该模型，后端会拒绝（引用完整性预检）。此操作不可撤销。
    </p>
  </Modal>

  <!-- 批量升级向导 -->
  <Modal :open="upOpen" title="批量升级向导" icon="trend-up" :busy="upBusy" confirm-text="执行升级" @cancel="closeUpgrade" @confirm="doUpgrade">
    <div class="field">
      <label for="up-from">源模型</label>
      <select id="up-from" v-model="upFrom" class="input" @change="upTo = ''; upDevids = []">
        <option value="">选择…</option>
        <option v-for="m in fromModelOptions" :key="m" :value="m">{{ m }}</option>
      </select>
    </div>
    <div class="field">
      <label for="up-to">目标模型</label>
      <select id="up-to" v-model="upTo" class="input">
        <option value="">选择…</option>
        <option v-for="m in toModelOptions" :key="m" :value="m">{{ m }}</option>
      </select>
    </div>
    <p class="cell-sub">候选设备 {{ candidates.length }} 台（不勾选 = 整批）</p>
    <label v-for="d in candidates" :key="d.devid" class="rt-opt" style="display: flex">
      <input v-model="upDevids" type="checkbox" :value="d.devid" />{{ d.devid }}
    </label>
    <p v-if="upError" class="note warn" role="alert">{{ upError }}</p>
  </Modal>

  <!-- E 导入平台模型（sync/adopt） -->
  <Modal
    :open="adoptOpen"
    title="导入平台模型（sync/adopt）"
    icon="cloud"
    wide
    confirm-text="提交 adopt"
    :busy="adoptBusy"
    @cancel="adoptOpen = false"
    @confirm="submitAdopt"
  >
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/sync/adopt · body 为<b>单个平台模型 JSON（含 provenance）</b>。仅针对已存在的本地记录（<span class="mono">model_id == source_id@revision</span>）：用平台模型替换并挂 provenance；已托管 409 <span class="mono">platform_managed</span>；不存在 404；引用设备在新模型下须合法否则 409 <span class="mono">reference_conflict</span>。content_hash 按原始 JSON 复核（sha256 canonical 去 provenance）。
    </p>
    <div class="field">
      <label for="model-adopt-file">平台模型 JSON 文件</label>
      <input id="model-adopt-file" type="file" accept=".json" @change="onAdoptFile" />
      <div class="help">选择 .model.json（或 bundle models[] 中的单个元素）</div>
    </div>
    <textarea
      v-model="adoptJson"
      class="payload mono"
      style="margin-top: 10px; min-height: 180px; width: 100%"
      spellcheck="false"
      aria-label="平台模型 JSON"
      placeholder='粘贴平台模型 JSON（含 provenance）'
    ></textarea>
    <p v-if="adoptError" class="note warn" role="alert">{{ adoptError }}</p>
  </Modal>

  <!-- E 退役平台托管模型：被引用阻断说明 -->
  <Modal
    :open="!!retireBlock"
    :title="`无法退役 ${retireBlock}`"
    icon="alert"
    confirm-text="知道了"
    @cancel="retireBlock = ''"
    @confirm="retireBlock = ''"
  >
    <p class="cell-sub" style="font-size: 13px">
      409 <span class="mono">referenced</span>：该托管模型仍被 <b>{{ retireBlockRefs.join(', ') }}</b> 引用。请先为这些设备 retarget 其他模型（设备注册 → 批量升级），再退役；或改用「解除托管（detach）」保留本地可编辑。
    </p>
    <p class="cell-sub" style="margin-top: 6px">POST /api/v1/sync/retire → 409 {code:"referenced", referenced_by:[...]}</p>
  </Modal>

  <!-- E 退役确认 -->
  <Modal
    :open="!!retireAsk"
    :title="`退役平台托管模型 · ${retireAsk}`"
    icon="trash"
    danger
    confirm-text="退役"
    :busy="retiring"
    @cancel="retireAsk = ''"
    @confirm="confirmRetire"
  >
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/sync/retire · {model_id:"{{ retireAsk }}"}。仅托管记录可退役，无设备引用则删除平台托管记录。
      <b>与「解除托管（detach）」不同</b>：detach 摘掉 provenance、保留 model_id 转本地可编辑；retire 删除托管记录。
    </p>
  </Modal>

  <!-- F 批量登记设备（devreg/batch） -->
  <Modal
    :open="batchOpen"
    title="批量登记设备"
    icon="plus"
    wide
    confirm-text="批量登记（原子）"
    :busy="batchBusy"
    @cancel="batchOpen = false"
    @confirm="submitBatch"
  >
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/devreg/batch · body <span class="mono">{devices:[DeviceEntry,...]}</span>（语义同逐条 devreg/set，upsert；<b>整批原子</b>：先全部校验后写，任一条失败 400 <span class="mono">validation_failed</span> 整批不写；空 devices 400），返回 <span class="mono">{status,count,devids}</span>。
    </p>
    <div class="sec-title">设备行 <span class="cell-sub">devid · 模型 · 实例化参数（key=value，可逗号分隔）· 操作</span></div>
    <div v-for="(r, i) in batchRows" :key="i" class="batch-row">
      <input v-model="r.devid" class="input mono" placeholder="devid" :aria-label="`设备 ID ${i + 1}`" />
      <select v-model="r.model" class="mini-select" :aria-label="`模型 ${i + 1}`">
        <option value="">（选择模型）</option>
        <option v-for="m in modelIds" :key="m" :value="m">{{ m }}</option>
      </select>
      <input v-model="r.params" class="input mono" placeholder="hbase=0, io=0" :aria-label="`实例化参数 ${i + 1}`" />
      <Button size="sm" variant="danger" icon="trash" :aria-label="`移除行 ${i + 1}`" @click="removeBatchRow(i)" />
    </div>
    <Button size="sm" icon="plus" @click="addBatchRow()">添加一行</Button>
    <p v-if="batchError" class="note warn" role="alert">{{ batchError }}</p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
