<script setup lang="ts">
// 脚本（AUV2-T10）：本地脚本 / 已安装托管包双 Tab；CodeMirror 编辑器 + 校验 + 版本回滚 + 运行反馈。
import { computed, onMounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Tag from '../components/ui/Tag.vue'
import Badge from '../components/ui/Badge.vue'
import Drawer from '../components/ui/Drawer.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import ScriptEditor from '../components/domain/scripts/ScriptEditor.vue'
import { useScriptsStore } from '../stores/scripts'
import { TEMPLATE_BODIES, buildPackageRows, latestTsText, parseRole, validateMessage, type ScriptRole } from '../lib/scriptsModel'
import { fetchRecentLogs, fetchRoster, type LogEntry } from '../api/instances'
import { packageDetail } from '../api/scripts'
import { fmtTime } from '../lib/format'

const store = useScriptsStore()
const tab = ref('local')
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })
function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3000)
}

onMounted(() => void store.load())

const tabs = computed(() => [
  { value: 'local', label: '本地脚本', count: store.scripts.length },
  { value: 'packages', label: '已安装托管包', count: store.packages.length },
])

// ── 编辑器 ──
const editorOpen = ref(false)
const editName = ref('')
const content = ref('')
const isNew = ref(false)
const template = ref<ScriptRole>('collector')
const saving = ref(false)
const logs = ref<LogEntry[]>([])
const logInst = ref('')
const instances = ref<string[]>([])

async function createScript() {
  isNew.value = true
  editName.value = ''
  content.value = TEMPLATE_BODIES.collector
  store.validate = null
  editorOpen.value = true
  instances.value = (await fetchRoster().catch(() => [])).filter((r) => r.app_code.startsWith('lua')).map((r) => r.inst_id)
}

async function editScript(name: string) {
  isNew.value = false
  editName.value = name
  await store.open(name)
  content.value = store.current?.content ?? ''
  editorOpen.value = true
  instances.value = (await fetchRoster().catch(() => [])).filter((r) => r.app_code.startsWith('lua')).map((r) => r.inst_id)
}

function applyTemplate() {
  if (!isNew.value) return
  content.value = TEMPLATE_BODIES[template.value]
}

async function doValidate() {
  try {
    const r = await store.check(editName.value, content.value)
    showToast(r.ok ? `校验通过${r.role ? ` · role=${r.role}` : ''}` : validateMessage(r.errors), r.ok ? 'info' : 'bad')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '校验失败', 'bad')
  }
}

async function doSave() {
  if (!editName.value.trim()) {
    showToast('脚本名不能为空', 'bad')
    return
  }
  if (!/^[A-Za-z0-9_-]+$/.test(editName.value)) {
    showToast('脚本名只允许字母/数字/_/-', 'bad')
    return
  }
  if (!parseRole(content.value)) {
    showToast('脚本头部缺少 -- @role 声明', 'bad')
    return
  }
  saving.value = true
  try {
    await store.save(editName.value, content.value)
    isNew.value = false
    showToast('已保存（覆盖前自动存版本快照）')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  } finally {
    saving.value = false
  }
}

async function doRollback(ts: number) {
  try {
    await store.rollback(editName.value, ts)
    content.value = store.current?.content ?? content.value
    showToast(`已回滚到 ${latestTsText(ts)}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '回滚失败', 'bad')
  }
}

async function pullLogs() {
  if (!logInst.value) return
  logs.value = await fetchRecentLogs(logInst.value, 50).catch(() => [])
}

// ── 包动作 ──
const pkgRows = computed(() => buildPackageRows(store.packages as unknown as Record<string, unknown>[]))
const cloneOpen = ref(false)
const cloneTarget = ref('')
const cloneNew = ref('')
const rbOpen = ref(false)
const rbTarget = ref('')
const rbVersion = ref('')
const detailOpen = ref(false)
const detailJson = ref('')

function askClone(name: string) {
  cloneTarget.value = name
  cloneNew.value = `${name}-local`
  cloneOpen.value = true
}
async function doClone() {
  try {
    await store.clone(cloneTarget.value, cloneNew.value)
    cloneOpen.value = false
    showToast(`已复刻为本地脚本 ${cloneNew.value}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  }
}
function askRollback(name: string, version: string) {
  rbTarget.value = name
  rbVersion.value = version
  rbOpen.value = true
}
async function doRollbackPkg() {
  try {
    await store.rollbackPkg(rbTarget.value, rbVersion.value)
    rbOpen.value = false
    showToast(`已回滚 ${rbTarget.value} → ${rbVersion.value}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '回滚失败', 'bad')
  }
}
async function doDetail(name: string) {
  detailJson.value = '加载中…'
  detailOpen.value = true
  const d = await packageDetail(name).catch((e) => ({ error: String(e) }))
  detailJson.value = JSON.stringify(d, null, 2)
}
async function doDetach(name: string) {
  try {
    await store.detach(name)
    showToast('已解除托管（原地，保留安装名与引用）')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  }
}
</script>

<template>
  <PageHead title="脚本" sub="本地脚本（scripts/<名>/main.lua）与 Hub 托管包 · 角色由脚本头 -- @role 声明；托管包只读，可复刻或解除托管">
    <template #actions>
      <RouterLink class="btn" :to="{ name: 'market' }"><Icon name="store" />浏览脚本市场</RouterLink>
      <Button variant="primary" icon="plus" @click="createScript()">新建脚本</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabs" label="脚本页签" />

  <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load()">重试</Button></div>
  <div v-else-if="store.loading" class="card card-b"><Skeleton :rows="4" /></div>

  <template v-else-if="tab === 'local'">
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>脚本</th><th>角色</th><th class="num">版本</th><th>最新版本</th><th>引用实例</th><th>托管</th><th style="text-align: right">操作</th></tr></thead>
          <tbody>
            <tr v-for="s in store.scripts" :key="s.name">
              <td class="mono cell-main">{{ s.name }}</td>
              <td><Tag>{{ s.role || '—' }}</Tag></td>
              <td class="num">{{ s.version_count }}</td>
              <td class="cell-sub">{{ latestTsText(s.latest_ts) }}</td>
              <td class="mono cell-sub">{{ (s.referenced_by ?? []).join(', ') || '—' }}</td>
              <td><Badge :tone="s.managed ? 'info' : 'off'">{{ s.managed ? 'Hub 托管' : '本地' }}</Badge></td>
              <td>
                <div class="row-actions">
                  <Button size="sm" icon="edit" @click="editScript(s.name)">{{ s.managed ? '查看' : '编辑' }}</Button>
                </div>
              </td>
            </tr>
            <tr v-if="store.scripts.length === 0"><td colspan="7"><div class="muted-box">还没有脚本：新建后在实例（luaClient/luaTransform/luaNorth）里引用</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      保存走 <span class="mono">POST /lua/script/save</span>（覆盖前自动存版本快照）；<span class="mono">validate</span> 仅编译不执行（语法错误带行号），角色契约缺失只是 warning；
      历史版本 <span class="mono">/lua/script/versions</span> + 回滚 <span class="mono">/lua/script/rollback</span>。托管包目录只读（后端 409 package_managed）。
    </p>
  </template>

  <template v-else>
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>包</th><th>版本</th><th>渠道</th><th>角色</th><th>信任</th><th>引用</th><th>修改</th><th style="text-align: right">操作</th></tr></thead>
          <tbody>
            <tr v-for="p in pkgRows" :key="p.install_name">
              <td><span class="mono cell-main">{{ p.install_name }}</span><div class="cell-sub">{{ p.id }}</div></td>
              <td class="mono">{{ p.version }}</td>
              <td><Tag>{{ p.channel || 'stable' }}</Tag></td>
              <td class="cell-sub">{{ p.roles || '—' }}</td>
              <td class="cell-sub">{{ p.trust || '—' }}</td>
              <td class="mono cell-sub">{{ p.refs || '—' }}</td>
              <td><Badge :tone="p.modified ? 'warn' : 'off'">{{ p.modified ? '已修改' : '未改' }}</Badge></td>
              <td>
                <div class="row-actions">
                  <Button size="sm" @click="doDetail(p.install_name)">详情</Button>
                  <Button size="sm" icon="copy" @click="askClone(p.install_name)">复刻</Button>
                  <Button size="sm" icon="archive" @click="askRollback(p.install_name, p.version)">回滚</Button>
                  <Button size="sm" icon="unlink" @click="doDetach(p.install_name)">解除托管</Button>
                </div>
              </td>
            </tr>
            <tr v-if="pkgRows.length === 0"><td colspan="8"><div class="muted-box">还没有托管包：到「云端市场」安装脚本包后出现在这里</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
  </template>

  <Drawer :open="editorOpen" :title="isNew ? '新建脚本' : `脚本 · ${editName}`" icon="code" width="script" @close="editorOpen = false">
    <div v-if="!isNew && store.managedNames.has(editName)" class="note warn">该目录是 Hub 托管包（含 .package.json），只读；编辑请先「复刻为本地」或「解除托管」。</div>
    <div class="field">
      <label for="sc-name">脚本名</label>
      <input id="sc-name" v-model="editName" class="input" :readonly="!isNew" placeholder="[A-Za-z0-9_-]" />
    </div>
    <div v-if="isNew" class="field">
      <label for="sc-tpl">模板</label>
      <select id="sc-tpl" v-model="template" class="input" @change="applyTemplate()">
        <option value="collector">采集 collector</option>
        <option value="transform">加工 transform</option>
        <option value="north">北向 mqtt-north</option>
        <option value="blank">空白</option>
      </select>
    </div>
    <div class="field"><label>角色（头部声明）</label><span class="mono">{{ parseRole(content) || '未声明' }}</span></div>

    <ScriptEditor v-model="content" :readonly="!isNew && store.managedNames.has(editName)" />

    <div class="toolbar" style="margin-top: 10px">
      <Button size="sm" icon="check" @click="doValidate()">校验</Button>
      <Button size="sm" variant="primary" icon="upload" :disabled="saving || (!isNew && store.managedNames.has(editName))" @click="doSave()">保存</Button>
      <span v-if="store.validate" class="cell-sub">
        {{ store.validate.ok ? '校验通过' : validateMessage(store.validate.errors) }}
      </span>
    </div>

    <div class="sec-title">历史版本</div>
    <div v-for="v in store.versions" :key="v.ts" class="ver-row">
      <span class="mono">{{ latestTsText(v.ts) }}</span>
      <span class="cell-sub">{{ v.size }} B</span>
      <span class="spacer" />
      <Button size="sm" @click="doRollback(v.ts)">回滚到此版本</Button>
    </div>
    <p v-if="store.versions.length === 0" class="cell-sub">尚无历史版本（首次保存后生成）</p>

    <div class="sec-title">运行反馈</div>
    <div class="toolbar">
      <select v-model="logInst" class="mini-select" aria-label="关联实例">
        <option value="">选择关联实例…</option>
        <option v-for="i in instances" :key="i" :value="i">{{ i }}</option>
      </select>
      <Button size="sm" icon="refresh" @click="pullLogs()">拉取最近日志</Button>
    </div>
    <div v-if="logs.length" class="stream" style="max-height: 180px">
      <div v-for="(l, i) in logs" :key="i" class="log-row">
        <span class="ts">{{ fmtTime(l.ts) }}</span><span class="lv info">{{ (l.level ?? 'INFO').toUpperCase() }}</span><span class="msg">{{ l.message }}</span>
      </div>
    </div>
    <p v-else class="cell-sub">脚本保存后可在关联实例里查看日志 / 实时数据 / 告警 / 报文；无实例时仅保存。</p>

    <template #footer>
      <Button @click="editorOpen = false">关闭</Button>
    </template>
  </Drawer>

  <Modal :open="detailOpen" title="包详情" icon="package" confirm-text="关闭" @cancel="detailOpen = false" @confirm="detailOpen = false">
    <pre class="preview" style="max-height: 420px; overflow: auto">{{ detailJson }}</pre>
  </Modal>

  <Modal :open="cloneOpen" title="复刻为本地" icon="copy" confirm-text="复刻" @cancel="cloneOpen = false" @confirm="doClone">
    <p class="cell-sub">复制整包为新本地脚本并去掉 .package.json；原托管包保留，仍可接收升级。</p>
    <div class="field"><label for="cl-new">新脚本名</label><input id="cl-new" v-model="cloneNew" class="input" /></div>
  </Modal>

  <Modal :open="rbOpen" title="回滚托管包版本" icon="archive" confirm-text="回滚" @cancel="rbOpen = false" @confirm="doRollbackPkg">
    <div class="field"><label for="rb-ver">目标版本</label><input id="rb-ver" v-model="rbVersion" class="input" /></div>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
