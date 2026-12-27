<script setup lang="ts">
// 实例（AUV2-T6）：角色 Tab + 协议族 + 状态 + 搜索 + 表格 + 详情/新建编辑/删除级联/token。
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import EmptyState from '../components/ui/EmptyState.vue'
import Icon from '../components/ui/Icon.vue'
import InstancesTable from '../components/domain/instances/InstancesTable.vue'
import InstanceDetailDrawer from '../components/domain/instances/InstanceDetailDrawer.vue'
import InstanceFormDrawer from '../components/domain/instances/InstanceFormDrawer.vue'
import ModelFormDrawer from '../components/domain/models/ModelFormDrawer.vue'
import DeleteCascadeModal from '../components/domain/instances/DeleteCascadeModal.vue'
import TokenOnceModal from '../components/domain/instances/TokenOnceModal.vue'
import { useInstancesStore } from '../stores/instances'
import { useRealtimeStore } from '../stores/realtime'
import { useTraceStore } from '../stores/trace'
import { deleteDevice, reloadInstance, saveDevice } from '../api/instances'
import { createModel } from '../api/models'
import { FAMILIES, ROLE_NOTES, ROLE_TABS, familyCounts, filterRows, roleOfApp, type Family, type InstRow, type Role } from '../lib/instancesModel'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import { useToast } from '../lib/toast'

const store = useInstancesStore()
const rt = useRealtimeStore()
const trace = useTraceStore()
const router = useRouter()
const route = useRoute()
/** 脚本页「新建测试实例」预填（?new=<app>&role=<role>&script=<name>）。 */
const formPreset = ref<{ appCode: string; role: Role; config?: Record<string, unknown> } | null>(null)
let unsubState: (() => void) | null = null

const role = ref<Role>('collect')
const family = ref<Family>('all')
const stateFilter = ref<'all' | 'running' | 'stopped'>('all')
const q = ref('')

const tabItems = computed(() => ROLE_TABS.map((t) => ({ ...t, count: store.roleCounts[t.value] })))
const rows = computed(() =>
  filterRows(store.rows, { role: role.value, family: family.value, state: stateFilter.value, q: q.value }),
)
const famCounts = computed(() => familyCounts(store.rows))

const formOpen = ref(false)
const formMode = ref<'create' | 'edit'>('create')
const editing = ref<InstRow | null>(null)
/** 表单内「新建本地模型」成功后回传的新模型 id（自动选中）。 */
const pickModelId = ref('')
/** 表单内「新建本地模型」的内联 ModelFormDrawer。 */
const modelFormOpen = ref(false)
const detailOpen = ref(false)
const detailEntry = ref<import('../api/overview').RosterEntry | null>(null)
const delOpen = ref(false)
const delId = ref('')
const busy = ref(false)
const tokenOpen = ref(false)
const tokenInfo = ref({ instId: '', token: '' })
/** RV-19：关闭一次性 token 弹窗即清空内存中的明文 token。 */
function closeToken() {
  tokenOpen.value = false
  tokenInfo.value = { instId: '', token: '' }
}

const { toast, showToast } = useToast(2600)
const toggling = ref<Set<string>>(new Set())

onMounted(() => {
  void store.load()
  void trace.refresh()
  // SSE state 帧：实例启停/状态迁移实时反映到列表（FIX2）
  unsubState = rt.subscribe('state', (raw) => {
    const f = raw as { inst_id?: string; state?: string }
    if (f?.inst_id && f.state) store.applyState({ inst_id: f.inst_id, state: f.state })
  })
  // 脚本页「新建测试实例」：预填插件/角色/脚本并直接打开新建表单
  const newApp = typeof route.query.new === 'string' ? route.query.new : ''
  if (newApp) {
    const roleQ = String(route.query.role ?? '')
    const presetRole: Role = ['collect', 'transform', 'north', 'external', 'system'].includes(roleQ)
      ? (roleQ as Role)
      : roleOfApp(newApp)
    const script = typeof route.query.script === 'string' ? route.query.script : ''
    openCreate()
    formPreset.value = { appCode: newApp, role: presetRole, config: script ? { script } : undefined }
    role.value = presetRole
  }
})
onBeforeUnmount(() => unsubState?.())

function openCreate() {
  formMode.value = 'create'
  editing.value = null
  formPreset.value = null
  formOpen.value = true
}

function openEdit(row: InstRow) {
  formMode.value = 'edit'
  editing.value = row
  formOpen.value = true
}

function openDetail(row: InstRow) {
  detailEntry.value = store.roster.find((r) => r.inst_id === row.inst_id) ?? null
  detailOpen.value = true
}

function askDelete(row: InstRow) {
  delId.value = row.inst_id
  delOpen.value = true
}

async function toggle(row: InstRow) {
  if (toggling.value.has(row.inst_id)) return
  toggling.value = new Set(toggling.value).add(row.inst_id)
  try {
    if (row.state === 'running') await store.stop(row.inst_id)
    else await store.start(row.inst_id)
    showToast(`${row.state === 'running' ? '已停止' : '已启动'} ${row.inst_id}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '操作失败', 'bad')
  } finally {
    const next = new Set(toggling.value)
    next.delete(row.inst_id)
    toggling.value = next
  }
}

async function confirmDelete() {
  busy.value = true
  try {
    await store.remove(delId.value)
    delOpen.value = false
    showToast(`已删除 ${delId.value}（级联清理完成）`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '删除失败', 'bad')
  } finally {
    busy.value = false
  }
}

async function onFormSubmit(payload: {
  instId: string
  config: Record<string, unknown>
  newDevices: DeviceEntry[]
  reload: boolean
}) {
  busy.value = true
  const created: string[] = []
  const isCreate = formMode.value === 'create'
  try {
    for (const d of payload.newDevices) {
      await saveDevice(d)
      created.push(d.devid)
    }
    const token = await store.save(payload.instId, payload.config)
    // 保存与重载分开汇报（FIX1/A6）：/lua/reload 对非 Lua 实例返回 400，不能吞掉让用户误以为已重载。
    let reloadNote = ''
    let reloadFailed = false
    if (payload.reload) {
      try {
        await reloadInstance(payload.instId)
        reloadNote = '，并已重载实例'
      } catch (e) {
        reloadFailed = true
        reloadNote = `；重载未执行：${e instanceof Error ? e.message : '实例重载失败'}（非 Lua 实例需先停止再启动）`
      }
    }
    formOpen.value = false
    if (token) {
      tokenInfo.value = { instId: payload.instId, token }
      tokenOpen.value = true
    }
    showToast(
      `${isCreate ? '已创建' : '已保存'} ${payload.instId}${created.length ? `，并新建设备 ${created.length} 台并绑定` : ''}${reloadNote}`,
      reloadFailed ? 'bad' : 'info',
    )
  } catch (e) {
    // 实例保存失败：只回滚本次新建设备
    for (const id of created) await deleteDevice(id).catch(() => undefined)
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  } finally {
    busy.value = false
  }
}

function exportJson() {
  const blob = new Blob([JSON.stringify(store.roster, null, 2)], { type: 'application/json' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = 'rsiot-instances.json'
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
  showToast('已导出实例配置 JSON')
}

// 表单内「新建本地模型」：内联 ModelFormDrawer → createModel → 刷新模型列表 → 回传 id 自动选中
async function createModelFromForm(m: DeviceModel) {
  try {
    await createModel(m)
    modelFormOpen.value = false
    await store.refresh()
    pickModelId.value = m.model_id
    showToast(`已新建本地模型 ${m.model_id}，已选为当前设备模型`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '新建模型失败', 'bad')
  }
}
</script>

<template>
  <PageHead title="实例" sub="运行单元 = 采集（南向）+ 加工（订阅型 Source）+ 北向发布 + 外部插件 + 系统自监控 · 一套配置、一套启停">
    <template #actions>
      <Button icon="download" @click="exportJson()">导出</Button>
      <Button variant="primary" icon="plus" @click="openCreate()">新建实例</Button>
    </template>
  </PageHead>

  <Tabs v-model="role" :tabs="tabItems" label="实例角色" />
  <p v-if="ROLE_NOTES[role]" class="note" :class="{ warn: role === 'external' }">{{ ROLE_NOTES[role] }}</p>

  <div v-if="role === 'collect'" class="toolbar" style="margin-bottom: 10px">
    <span class="cell-sub">协议族</span>
    <Chip v-for="f in FAMILIES" :key="f.value" :pressed="family === f.value" :count="famCounts[f.value]" @click="family = f.value">{{ f.label }}</Chip>
  </div>

  <div class="toolbar">
    <Chip :pressed="stateFilter === 'all'" @click="stateFilter = 'all'">全部</Chip>
    <Chip :pressed="stateFilter === 'running'" @click="stateFilter = 'running'">运行中</Chip>
    <Chip :pressed="stateFilter === 'stopped'" @click="stateFilter = 'stopped'">已停止</Chip>
    <span class="spacer" />
    <Search v-model="q" placeholder="搜索实例 / 插件 / 目标" label="搜索实例" />
    <span class="cell-sub">显示 {{ rows.length }} 个实例</span>
  </div>

  <div v-if="store.error" class="note warn" role="alert">
    <Icon name="alert" size="sm" /> 实例加载失败：{{ store.error }}
    <Button size="sm" @click="store.load(true)">重试</Button>
  </div>
  <div v-if="store.loading && store.roster.length === 0" class="card card-b"><Skeleton :rows="6" /></div>
  <InstancesTable v-else-if="store.roster.length > 0" :rows="rows" :trace-active="trace.active" @detail="(id) => openDetail(rows.find((r) => r.inst_id === id)!)" @edit="(id) => openEdit(rows.find((r) => r.inst_id === id)!)" @toggle="toggle" @remove="(id) => askDelete(rows.find((r) => r.inst_id === id)!)" />
  <EmptyState
    v-else
    :title="store.error ? '实例加载失败' : '还没有实例'"
    :message="store.error ? '查看上方错误提示后重试' : '按角色分组管理采集/加工/北向/外部/系统实例；点右上角「新建实例」开始'"
  />

  <InstanceDetailDrawer :open="detailOpen" :entry="detailEntry" @close="detailOpen = false" />
  <InstanceFormDrawer
    :open="formOpen"
    :mode="formMode"
    :entry="formMode === 'edit' && editing ? store.roster.find((r) => r.inst_id === editing!.inst_id) ?? null : null"
    :sources="store.sources"
    :sinks="store.sinks"
    :remote-schemas="store.schemas"
    :models="store.models"
    :devreg="store.devreg"
    :pick-model-id="pickModelId"
    :preset="formPreset"
    :existing-ids="store.roster.map((r) => r.inst_id)"
    @close="formOpen = false"
    @submit="onFormSubmit"
    @request-new-model="modelFormOpen = true"
    @goto-market="router.push({ name: 'market', query: { tab: 'models' } })"
  />
  <ModelFormDrawer :open="modelFormOpen" mode="create" :model="null" @close="modelFormOpen = false" @submit="createModelFromForm" />
  <DeleteCascadeModal :open="delOpen" :inst-id="delId" :busy="busy" @cancel="delOpen = false" @confirm="confirmDelete" />
  <TokenOnceModal :open="tokenOpen" :inst-id="tokenInfo.instId" :token="tokenInfo.token" @close="closeToken()" />
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
