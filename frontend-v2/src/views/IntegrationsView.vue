<script setup lang="ts">
// 外部集成（AUV2-T12）：卡片网格 + 统一详情抽屉（概览/配置/运行/日志/清单）；manifest 驱动。
import { computed, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Badge from '../components/ui/Badge.vue'
import Tag from '../components/ui/Tag.vue'
import Tabs from '../components/ui/Tabs.vue'
import Drawer from '../components/ui/Drawer.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import {
  fetchIntegration,
  fetchIntegrationLogs,
  fetchIntegrationPanel,
  fetchIntegrations,
  putIntegrationConfig,
  runIntegrationAction,
  type IntegrationDetail,
} from '../api/integrations'
import { actionView, configPayload, flattenFields, stateView, type IntegrationStatus } from '../lib/integrationsModel'
import { ApiError } from '../api/http'
import { fmtTime } from '../lib/format'
import type { LogEntry } from '../api/instances'

const loading = ref(true)
const error = ref('')
const items = ref<IntegrationStatus[]>([])
const q = ref('')
const stateFilter = ref('all')

const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })
function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3200)
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    items.value = (await fetchIntegrations())?.integrations ?? []
  } catch (e) {
    items.value = []
    error.value = e instanceof ApiError || e instanceof Error ? e.message : '集成清单加载失败'
  } finally {
    loading.value = false
  }
}

onMounted(load)

const filtered = computed(() => {
  const needle = q.value.trim().toLowerCase()
  return items.value.filter((i) => {
    if (stateFilter.value !== 'all' && i.state !== stateFilter.value) return false
    return !needle || `${i.id} ${i.name} ${i.description ?? ''}`.toLowerCase().includes(needle)
  })
})

const states = computed(() => [...new Set(items.value.map((i) => i.state))])

// ── 详情抽屉 ──
const detailOpen = ref(false)
const detail = ref<IntegrationDetail | null>(null)
const detailLoading = ref(false)
const tab = ref('overview')
const logs = ref<LogEntry[]>([])
const panelData = ref<Record<string, unknown> | null>(null)
const configValues = ref<Record<string, unknown>>({})
const clears = ref<Record<string, boolean>>({})
const saving = ref(false)
const actionConfirm = ref<string>('')
const actionBusy = ref(false)

const fields = computed(() => flattenFields(detail.value?.manifest.config_schema))
const actions = computed(() => (detail.value?.manifest.actions ?? detail.value?.status.actions ?? []).map(actionView))
const tabs = computed(() => {
  const base = [
    { value: 'overview', label: '概览' },
    { value: 'config', label: '配置' },
    { value: 'runtime', label: '运行' },
    { value: 'logs', label: '日志' },
    { value: 'manifest', label: '清单' },
  ]
  return base
})

async function openDetail(id: string) {
  detailOpen.value = true
  detailLoading.value = true
  tab.value = 'overview'
  logs.value = []
  panelData.value = null
  tries.value = 0
  try {
    detail.value = await fetchIntegration(id)
    configValues.value = { ...(detail.value.config ?? {}) }
    clears.value = {}
    // secret 不回显：清空输入（secrets 列表 + schema 里 type=secret 的字段都算）
    const secretKeys = new Set<string>(detail.value.manifest.secrets ?? [])
    for (const sec of detail.value.manifest.config_schema ?? []) for (const f of sec.fields ?? []) if (f.type === 'secret') secretKeys.add(f.key)
    for (const s of secretKeys) if (s in configValues.value) configValues.value[s] = ''
  } catch (e) {
    showToast(e instanceof Error ? e.message : '集成详情加载失败', 'bad')
  } finally {
    detailLoading.value = false
  }
}

watch(tab, async (t) => {
  if (!detail.value) return
  if (t === 'logs') {
    logs.value = (await fetchIntegrationLogs(detail.value.manifest.id).catch(() => ({ logs: [] }))).logs ?? []
  }
  if (t === 'runtime' && detail.value.manifest.panels?.length) {
    panelData.value = await fetchIntegrationPanel(detail.value.manifest.id, detail.value.manifest.panels[0]).catch(() => null)
  }
})

async function saveConfig() {
  if (!detail.value) return
  saving.value = true
  try {
    const payload = configPayload(configValues.value, clears.value)
    const r = await putIntegrationConfig(detail.value.manifest.id, payload)
    if (r.config) configValues.value = { ...r.config }
    showToast('配置已保存（secret 只写不回显）')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  } finally {
    saving.value = false
  }
}

const tries = ref(0)
async function askAction(id: string) {
  const spec = actions.value.find((a) => a.id === id)
  if (!spec || !spec.available) {
    showToast(spec?.reason || '动作不可用', 'bad')
    return
  }
  if (spec.danger) {
    actionConfirm.value = id
    return
  }
  await doAction(id)
}

async function doAction(id: string) {
  if (!detail.value) return
  actionBusy.value = true
  try {
    await runIntegrationAction(detail.value.manifest.id, id)
    showToast(`动作 ${id} 完成`)
    detail.value = await fetchIntegration(detail.value.manifest.id)
  } catch (e) {
    const status = e instanceof ApiError ? e.status : 0
    const hint = status === 409 ? '前置条件不满足' : status === 502 ? '上游失败' : ''
    showToast(`${hint}${e instanceof Error ? e.message : '动作失败'}`, 'bad')
    tries.value++
  } finally {
    actionBusy.value = false
    actionConfirm.value = ''
  }
}

/** select / textarea 字段写入（configValues 是 unknown 值域，模板直接 v-model 过不了类型检查）。 */
function setConfigField(key: string, e: Event) {
  configValues.value[key] = (e.target as HTMLSelectElement | HTMLTextAreaElement).value
}

function tunnels(): { name: string; domain: string; state: string; target: string }[] {
  const t = (panelData.value?.tunnels ?? []) as { name: string; domain: string; state: string; target: string }[]
  return Array.isArray(t) ? t : []
}
</script>

<template>
  <PageHead title="外部集成" sub="受管外部程序（mole 反代 / vnt2 VPN / 未来其他程序）· 声明式清单驱动的统一配置面；默认关，无配置零行为变化">
    <template #actions><Button icon="refresh" @click="load()">刷新</Button></template>
  </PageHead>

  <p class="note" style="margin-bottom: 12px">
    集成编排<b>控制面外部程序</b>，不是数据面采集 Source；配置里的 secret（server_token / node_token）明文只写不回显，留空=保持，显式清除用 clear_* 开关。
  </p>

  <div class="toolbar">
    <span class="cell-sub">状态</span>
    <button type="button" class="chip" :aria-pressed="stateFilter === 'all' ? 'true' : 'false'" @click="stateFilter = 'all'">全部 {{ items.length }}</button>
    <button v-for="s in states" :key="s" type="button" class="chip" :aria-pressed="stateFilter === s ? 'true' : 'false'" @click="stateFilter = s">
      {{ stateView(s).label }} {{ items.filter((i) => i.state === s).length }}
    </button>
    <span class="spacer" />
    <input v-model="q" class="search" placeholder="搜索集成 / 名称" aria-label="搜索集成" />
  </div>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load()">重试</Button></div>
  <div v-else-if="loading" class="card card-b"><Skeleton :rows="4" /></div>
  <div v-else class="int-grid">
    <article v-for="i in filtered" :key="i.id" class="int-card" @click="openDetail(i.id)">
      <div class="int-head">
        <span class="int-mark">{{ i.mark || i.name.slice(0, 2) }}</span>
        <div class="int-title">
          <div class="int-name">{{ i.name }}</div>
          <div class="int-id">{{ i.id }} · {{ i.version || '—' }}</div>
        </div>
        <Badge :tone="stateView(i.state).tone">{{ stateView(i.state).label }}</Badge>
      </div>
      <div class="int-desc">{{ i.description || '—' }}</div>
      <div class="int-meta">
        <Tag>{{ i.category || '程序' }}</Tag><span>{{ i.runtime_mode || '—' }}</span>
        <span v-if="i.capabilities?.length">{{ i.capabilities.join(' / ') }}</span>
      </div>
      <div class="int-summary">{{ i.summary || '无运行摘要' }}</div>
      <div class="int-foot">
        <Badge :tone="i.security?.all_passed ? 'ok' : 'warn'">安全门禁 {{ i.security?.all_passed ? '通过' : '未通过' }}</Badge>
        <span class="cell-sub">{{ i.configured ? '已配置' : '未配置' }}</span>
        <span class="spacer" />
        <Button size="sm">配置</Button>
      </div>
    </article>
    <article class="int-card future" @click="showToast('新增集成：新增 provider + manifest 后自动出现在这里（后端能力，前端占位）')">
      <span class="int-plus">+</span>
      <span>新增集成</span>
      <span class="cell-sub">新增 provider + manifest 即可</span>
    </article>
  </div>

  <Drawer :open="detailOpen" :title="detail ? `${detail.status.name} · ${detail.status.id}` : '集成详情'" icon="plug" width="int" @close="detailOpen = false">
    <div v-if="detailLoading" class="card-b"><Skeleton :rows="4" /></div>
    <template v-else-if="detail">
      <Tabs v-model="tab" :tabs="tabs" label="集成详情页签" />

      <section v-if="tab === 'overview'">
        <div class="field"><label>状态</label><Badge :tone="stateView(detail.status.state).tone">{{ stateView(detail.status.state).label }}</Badge></div>
        <div class="field"><label>运行方式</label><span>{{ detail.status.runtime_mode || detail.manifest.runtime?.mode || '—' }}</span></div>
        <div class="field"><label>摘要</label><span>{{ detail.status.summary || '—' }}</span></div>
        <div class="field"><label>配置</label><span>{{ detail.status.configured ? '已配置' : '未配置' }}</span></div>
        <div class="sec-title">安全门禁</div>
        <div class="int-sec">
          <div v-for="it in detail.status.security?.items ?? []" :key="it.id" class="int-sec-row" :class="{ ok: it.passed, bad: !it.passed }">
            <span class="ic">{{ it.passed ? '✓' : '✗' }}</span><span>{{ it.label }}</span><span class="cell-sub">{{ it.detail || '' }}</span>
          </div>
          <p v-if="!(detail.status.security?.items ?? []).length" class="cell-sub">该集成未声明安全门禁项</p>
        </div>
        <div class="sec-title">探针</div>
        <div class="int-sec">
          <div v-for="p in detail.status.probes ?? []" :key="p.id" class="int-sec-row" :class="{ ok: p.state === 'ok', bad: p.state !== 'ok' }">
            <span class="ic">{{ p.state === 'ok' ? '✓' : '!' }}</span><span class="mono">{{ p.id }}</span><span class="cell-sub">{{ p.summary || p.detail || p.state }}</span>
          </div>
        </div>
      </section>

      <section v-else-if="tab === 'config'">
        <!-- 字段类型按后端词汇渲染（FIX1/A3）：string/number/bool/select/textarea/secret；
             secret 与 schema 里重复声明的键统一走下方 secrets 区（只写不回显），这里跳过避免渲染两次。 -->
        <div v-for="f in fields" :key="f.key" class="field">
          <template v-if="!(detail.manifest.secrets ?? []).includes(f.key)">
            <label :for="`int-${f.key}`">{{ f.label }}<span v-if="f.required" class="cell-sub"> *</span></label>
            <select
              v-if="f.type === 'select'"
              :id="`int-${f.key}`"
              class="input"
              :value="String(configValues[f.key] ?? '')"
              @change="setConfigField(f.key, $event)"
            >
              <option v-for="o in f.options ?? []" :key="o" :value="o">{{ o }}</option>
            </select>
            <textarea
              v-else-if="f.type === 'textarea'"
              :id="`int-${f.key}`"
              class="payload"
              rows="3"
              :placeholder="f.help || ''"
              :value="String(configValues[f.key] ?? '')"
              @input="setConfigField(f.key, $event)"
            />
            <input v-else-if="f.type === 'secret'" :id="`int-${f.key}`" v-model="configValues[f.key]" class="input" type="password" placeholder="留空=保持原值" autocomplete="new-password" />
            <input v-else-if="f.type !== 'bool'" :id="`int-${f.key}`" v-model="configValues[f.key]" class="input" :type="f.type === 'number' ? 'number' : 'text'" :placeholder="f.help || ''" />
            <label v-else class="rt-opt"><input :id="`int-${f.key}`" v-model="configValues[f.key]" type="checkbox" />{{ f.help || '启用' }}</label>
            <span v-if="f.help" class="help">{{ f.help }}</span>
          </template>
        </div>
        <template v-for="s in detail.manifest.secrets ?? []" :key="s">
          <div class="field">
            <label :for="`int-${s}`">{{ s }}（secret）</label>
            <input :id="`int-${s}`" v-model="configValues[s]" class="input" type="password" placeholder="留空=保持原值" autocomplete="new-password" />
          </div>
          <label class="rt-opt"><input v-model="clears[`clear_${s}`]" type="checkbox" />清除 {{ s }}</label>
        </template>
        <div class="toolbar" style="margin-top: 12px">
          <Button variant="primary" icon="check" :disabled="saving" @click="saveConfig()">保存配置</Button>
        </div>
        <p class="note">secret 明文只写不回显（响应把 server_token/node_token 替换成 *_configured 布尔）。</p>
      </section>

      <section v-else-if="tab === 'runtime'">
        <div class="int-actions">
          <Button v-for="a in actions" :key="a.id" size="sm" :variant="a.danger ? 'danger' : 'default'" :disabled="actionBusy || !a.available" :title="a.reason" @click="askAction(a.id)">{{ a.label }}</Button>
        </div>
        <p v-if="actions.some((a) => !a.available)" class="note warn">
          不可用动作：{{ actions.filter((a) => !a.available).map((a) => `${a.label}（${a.reason || '前置不满足'}）`).join('；') }}
        </p>
        <div v-if="tunnels().length" class="sec-title">隧道</div>
        <div v-if="tunnels().length" class="table-wrap">
          <table>
            <thead><tr><th>名称</th><th>域名</th><th>状态</th><th>目标</th></tr></thead>
            <tbody><tr v-for="t in tunnels()" :key="t.name"><td class="mono cell-main">{{ t.name }}</td><td class="mono">{{ t.domain }}</td><td>{{ t.state }}</td><td class="mono cell-sub">{{ t.target }}</td></tr></tbody>
          </table>
        </div>
        <pre v-if="panelData && !tunnels().length" class="preview" style="max-height: 300px; overflow: auto">{{ JSON.stringify(panelData, null, 2) }}</pre>
      </section>

      <section v-else-if="tab === 'logs'">
        <div class="stream" style="max-height: 420px">
          <div v-for="(l, i) in logs" :key="i" class="log-row">
            <span class="ts">{{ fmtTime(l.ts) }}</span>
            <span :class="`lv ${(l.level ?? 'info').toLowerCase()}`">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
            <span class="msg">{{ l.message }}</span>
          </div>
          <div v-if="logs.length === 0" class="muted-box" style="margin: 10px">暂无该集成日志（target=integration:{{ detail.manifest.id }}）</div>
        </div>
      </section>

      <section v-else>
        <pre class="preview" style="max-height: 520px; overflow: auto">{{ JSON.stringify(detail.manifest, null, 2) }}</pre>
      </section>
    </template>

    <template #footer>
      <Button @click="detailOpen = false">关闭</Button>
    </template>
  </Drawer>

  <Modal :open="!!actionConfirm" :title="`确认执行 ${actionConfirm}`" icon="alert" danger confirm-text="执行" :busy="actionBusy" @cancel="actionConfirm = ''" @confirm="doAction(actionConfirm)">
    <p class="cell-sub">危险动作：可能有外部副作用（断连/重建隧道等）。目标：<span class="mono">{{ detail?.manifest.id }}</span></p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
