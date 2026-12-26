<script setup lang="ts">
// 设备模型（AUV2-T9）：设备模型/设备注册双 Tab；同步状态；建/改/复刻/解除托管/删除；批量升级。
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
import { useModelsStore } from '../stores/models'
import { buildDevregRows, upgradeCandidates } from '../lib/modelsModel'
import { fmtTime } from '../lib/format'
import type { DeviceModel } from '../lib/devmeta'
import { ApiError } from '../api/http'

const store = useModelsStore()
const tab = ref('models')
const q = ref('')
const formOpen = ref(false)
const formMode = ref<'create' | 'edit'>('create')
const editing = ref<DeviceModel | null>(null)
const pubOpen = ref(false)
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })

const rows = computed(() => {
  const needle = q.value.trim().toLowerCase()
  return needle ? store.rows.filter((r) => `${r.model_id} ${r.name} ${r.protocol}`.toLowerCase().includes(needle)) : store.rows
})
const devRows = computed(() => buildDevregRows(store.devreg))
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

async function clone(id: string) {
  try {
    const newId = await store.clone(store.models[id])
    showToast(`已复刻为 ${newId}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  }
}

async function detach(id: string) {
  try {
    await store.detach(id)
    showToast('已解除托管，转为本地可编辑')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  }
}

async function remove(id: string) {
  try {
    await store.remove(id)
    showToast(`已删除 ${id}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '删除失败', 'bad')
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
              <td><span class="cell-main">{{ r.model_id }}</span><div class="cell-sub">{{ r.name }}</div></td>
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
                  <Button v-if="r.managed" size="sm" icon="copy" @click="clone(r.model_id)">复刻</Button>
                  <Button v-if="r.managed" size="sm" icon="unlink" @click="detach(r.model_id)">解除托管</Button>
                  <Button v-if="!r.managed" size="sm" icon="upload" @click="pubOpen = true">申请发布</Button>
                  <Button v-if="!r.managed" size="sm" variant="danger" icon="trash" @click="remove(r.model_id)">删除</Button>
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
      平台托管只读：可「复刻为本地（保留原包）」或「解除托管（原地）」；「申请发布」为占位（云端账户待接入）。
    </p>
  </template>

  <template v-else>
    <div class="source-bar">
      <div class="grow">
        <div class="src-title"><Icon name="trend-up" size="sm" />批量升级设备模型 <Badge tone="off">不自动改动已有设备</Badge></div>
        <div class="url mono cell-sub">POST /api/v1/devreg/retarget · 整批原子，校验 params / overrides</div>
      </div>
      <div><div class="cell-sub">可升级族</div><div>{{ upgradeCandidates(store.devreg, store.models) }}</div></div>
      <Button variant="primary" icon="trend-up" @click="upOpen = true">批量升级向导</Button>
    </div>

    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>设备</th><th>模型</th><th>实例化参数</th><th>描述</th></tr></thead>
          <tbody>
            <tr v-for="d in devRows" :key="d.devid">
              <td class="mono cell-main">{{ d.devid }}</td>
              <td class="mono">{{ d.model }}</td>
              <td class="mono cell-sub">{{ d.params }}</td>
              <td class="cell-sub">{{ d.desc || '—' }}</td>
            </tr>
            <tr v-if="devRows.length === 0"><td colspan="4"><div class="muted-box">还没有注册设备：在实例表单「按模型新建并绑定」后会出现在这里</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
  </template>

  <ModelFormDrawer :open="formOpen" :mode="formMode" :model="editing" @close="formOpen = false" @submit="submit" />

  <Modal :open="pubOpen" title="申请发布到市场" icon="upload" confirm-text="知道了" @cancel="pubOpen = false" @confirm="pubOpen = false">
    <p class="cell-sub">发布需要先在模型平台（DMP）注册发布者并获取发布凭据；云端账户与本地导出/打包能力待后端接入，本页不保存云端密码或发布令牌。</p>
    <ul class="cascade"><li>本地导出与规范校验（待实现）</li><li>云端发布者账户（DMP 待补）</li><li>提交、审核、上架</li></ul>
  </Modal>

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
