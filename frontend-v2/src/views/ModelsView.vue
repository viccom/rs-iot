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
import PublishDrawer, { type PublishTarget } from '../components/domain/PublishDrawer.vue'
import { useModelsStore } from '../stores/models'
import type { ModelRow } from '../lib/modelsModel'
import { fmtAgo, fmtTime } from '../lib/format'
import type { DeviceModel } from '../lib/devmeta'
import { ApiError } from '../api/http'

const store = useModelsStore()
const tab = ref('models')
const q = ref('')
const formOpen = ref(false)
const formMode = ref<'create' | 'edit'>('create')
const editing = ref<DeviceModel | null>(null)
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })

const rows = computed(() => {
  const needle = q.value.trim().toLowerCase()
  return needle ? store.rows.filter((r) => `${r.model_id} ${r.name} ${r.protocol}`.toLowerCase().includes(needle)) : store.rows
})
const devRows = computed(() => store.devRows)
const managedCount = computed(() => store.rows.filter((r) => r.managed).length)

const tabs = computed(() => [
  { value: 'models', label: '设备模型', count: store.rows.length },
  { value: 'devreg', label: '设备注册', count: devRows.value.length },
])

function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3000)
}

onMounted(() => void store.load())

function openCreate() {
  formMode.value = 'create'
  editing.value = null
  formOpen.value = true
}
function openEdit(id: string) {
  formMode.value = 'edit'
  editing.value = store.models[id] ?? null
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
async function confirmClone() {
  const src = cloneSrc.value
  if (!src) return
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
  try {
    const r = await store.clone(m, newId, cloneRetarget.value && src.refs > 0)
    cloneSrc.value = null
    showToast(
      `已复刻为 ${r.model_id}` +
        (r.retargeted ? `；${r.retargeted} 台设备已 retarget${r.restartRequired ? '，运行中实例需重启' : ''}` : ''),
    )
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  }
}

// ── 解除托管 / 删除 二次确认 ──
const detachAsk = ref('')
async function confirmDetach() {
  const id = detachAsk.value
  if (!id) return
  try {
    await store.detach(id)
    detachAsk.value = ''
    showToast('已解除托管，转为本地可编辑')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  }
}
const delAsk = ref('')
async function confirmDelete() {
  const id = delAsk.value
  if (!id) return
  try {
    await store.remove(id)
    delAsk.value = ''
    showToast(`已删除 ${id}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '删除失败', 'bad')
  }
}

// ── 申请发布（本地导出入口） ──
const publishOpen = ref(false)
const publishTarget = ref<PublishTarget | null>(null)
function openPublish(id: string) {
  publishTarget.value = { kind: 'model', id }
  publishOpen.value = true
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

async function doUpgrade() {
  upError.value = ''
  if (!upFrom.value || !upTo.value) {
    upError.value = '选择源模型与目标模型'
    return
  }
  try {
    const r = await store.upgrade({ from_model: upFrom.value, to_model: upTo.value, devids: upDevids.value.length ? upDevids.value : undefined })
    upOpen.value = false
    showToast(`已升级 ${r?.retargeted ?? candidates.value.length} 台${r?.restart_required ? ' · 运行中实例需重启' : ''}`)
  } catch (e) {
    const details = e instanceof ApiError ? JSON.stringify(e.details ?? {}) : ''
    upError.value = `${e instanceof Error ? e.message : '升级失败'} ${details}`
  }
}
</script>

<template>
  <PageHead title="设备模型" sub="本地模型与设备注册 · 云端型号请到「市场」浏览安装（安装后为平台托管只读）">
    <template #actions>
      <RouterLink class="btn" :to="{ name: 'market', query: { tab: 'models' } }"><Icon name="store" />浏览模型市场</RouterLink>
      <Button variant="primary" icon="plus" @click="openCreate()">新建模型</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabs" label="模型页签" />

  <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load()">重试</Button></div>
  <div v-else-if="store.loading" class="card card-b"><Skeleton :rows="5" /></div>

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
      <Button icon="refresh" @click="store.load()">刷新状态</Button>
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
      平台托管只读：可「复刻为本地（保留原包）」或「解除托管（原地）」；本地模型可「申请发布到市场」（云端账户待接入；本地导出入口已可用）。
    </p>
  </template>

  <template v-else>
    <div class="source-bar">
      <div class="grow">
        <div class="src-title"><Icon name="trend-up" size="sm" />批量升级设备模型 <Badge tone="off">不自动改动已有设备</Badge></div>
        <div class="url mono cell-sub">POST /api/v1/devreg/retarget · {from_model, to_model, devids?} · 整批原子，校验 params / overrides</div>
      </div>
      <div><div class="cell-sub">可升级设备</div><div>{{ upgradableCount }}</div></div>
      <Button variant="primary" icon="trend-up" @click="upOpen = true">批量升级向导</Button>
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
              <td class="cell-sub">{{ fmtAgo(d.last_ts) }}</td>
            </tr>
            <tr v-if="devRows.length === 0"><td colspan="5"><div class="muted-box">还没有注册设备：在实例表单「按模型新建并绑定」后会出现在这里</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      设备注册表为全局所有设备：从实例表单「按模型新建并绑定」创建的设备也会出现在这里，可被其他实例复用。点表在实例启动时展开：<span class="mono">retarget</span> 成功后运行中的采集实例需重启才按新模型采集（响应 <span class="mono">restart_required=true</span>）；任一设备校验失败整批 409 并带冲突明细。
    </p>
  </template>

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
    confirm-text="删除"
    @cancel="delAsk = ''"
    @confirm="confirmDelete"
  >
    <p class="cell-sub" style="font-size: 13px">
      删除本地模型 <span class="mono">{{ delAsk }}</span>（<span class="mono">POST /api/v1/devmodel/delete</span>）。若仍有设备引用该模型，后端会拒绝（引用完整性预检）。此操作不可撤销。
    </p>
  </Modal>

  <!-- 批量升级向导 -->
  <Modal :open="upOpen" title="批量升级向导" icon="trend-up" confirm-text="执行升级" @cancel="upOpen = false" @confirm="doUpgrade">
    <div class="field">
      <label for="up-from">源模型</label>
      <select id="up-from" v-model="upFrom" class="input" @change="upTo = ''">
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

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
