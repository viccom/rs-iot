<script setup lang="ts">
// 控制（AUV2-T8；FIX3）：目标实例→设备；写点位（仅 rw=rw，只读点在下拉中禁用并给原因）/下发指令（JSON 实时校验）；请求预览；二次确认；会话内最近操作。
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Segmented from '../components/ui/Segmented.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Badge from '../components/ui/Badge.vue'
import { cellsOfDevice, fetchDevices, fetchDevreg, fetchModels, fetchTags, sendCommand } from '../api/data'
import { fetchRoster } from '../api/instances'
import { ApiError } from '../api/http'
import { allTags, buildWriteCommand, buildRawCommand, outcomeText, parseWriteValue, validatePayload, writableTags, TEMPLATES, type RecentOp } from '../lib/controlModel'
import { numericValue, parseCell, type TagMap } from '../lib/dataModel'
import { stripDevPrefix, type RtdataFrame } from '../lib/realtimeModel'
import { useRealtimeStore } from '../stores/realtime'
import { useToast } from '../lib/toast'
import type { RosterEntry } from '../api/overview'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'

const roster = ref<RosterEntry[]>([])
const tags = ref<TagMap>({})
const models = ref<Record<string, DeviceModel>>({})
const devreg = ref<Record<string, DeviceEntry>>({})
const cells = ref<Record<string, { value: unknown }>>({})
const loadError = ref('')

const instanceId = ref('')
const devid = ref('')
const mode = ref('write')
const tag = ref('')
const value = ref('')
const ack = ref(true)
const template = ref('write')
const cmd = ref('write')
const payload = ref(TEMPLATES.find((t) => t.id === 'write')?.payload ?? TEMPLATES[0].payload)
const payloadError = ref('')
const confirmOpen = ref(false)
const busy = ref(false)
const rt = useRealtimeStore()
let unsubRt: (() => void) | null = null
let unsubReconnect: (() => void) | null = null
const recent = ref<RecentOp[]>([])
const { toast, showToast } = useToast(3000)

const running = computed(() => roster.value.filter((r) => r.state === 'running'))
/** 目标实例展示名：内置 self 无 app_code → 标「内置」。 */
function instLabel(r: { inst_id: string; app_code?: string }): string {
  return `${r.inst_id}（${r.app_code || '内置'}）`
}
/** 默认选中首个运行中的采集类实例（luaTransform/self 不实现写路径，避免一进页面就「无写点」）。 */
function defaultInstance(): string {
  const list = running.value
  const collect = list.find((r) => r.app_code && r.app_code !== 'luaTransform' && r.app_code !== 'selfMonitor')
  return collect?.inst_id ?? list[0]?.inst_id ?? ''
}
const current = computed(() => running.value.find((r) => r.inst_id === instanceId.value) ?? null)
const devices = computed(() => current.value?.devices?.map((d) => d.devid) ?? [])
const writable = computed(() => (devid.value ? writableTags(tags.value, devid.value) : []))
/** 变量下拉全部点位（只读点禁用并标「只读 r」，FIX3）。 */
const allTagRows = computed(() => (devid.value ? allTags(tags.value, devid.value) : []))
const jsonOk = computed(() => validatePayload(payload.value).ok)

function addrOf(field: string): string {
  const entry = devreg.value[devid.value]
  const model = entry ? models.value[entry.model] : undefined
  return model?.tags?.find((t) => t.name === field)?.addr ?? ''
}

const writeDataType = computed(() => {
  const entry = devreg.value[devid.value]
  const model = entry ? models.value[entry.model] : undefined
  return model?.tags?.find((t) => t.name === tag.value)?.data_type ?? ''
})
/** RV-03/04：写入值解析与校验（独立于 cells，SSE 帧不再触发预览重算）。 */
const writeCheck = computed(() => parseWriteValue(value.value, writeDataType.value, cells.value[tag.value]?.value))
const payloadText = computed(() => {
  if (mode.value === 'write') {
    if (!writeCheck.value.ok) return `（写入值非法：${writeCheck.value.error}）`
    return JSON.stringify(
      buildWriteCommand({ instance: instanceId.value, devid: devid.value, tag: tag.value, value: writeCheck.value.value, ack: ack.value }),
      null,
      2,
    )
  }
  return JSON.stringify(buildRawCommand(instanceId.value, devid.value, cmd.value, payload.value, ack.value), null, 2)
})

onMounted(async () => {
  // SSE rtdata 帧：当前设备最新值实时刷新（FIX2，只更新 cells，不覆盖用户输入）
  unsubRt = rt.subscribe('rtdata', (raw) => {
    if (!raw || typeof raw !== 'object') return
    const f = raw as RtdataFrame
    const sample = (Array.isArray(f.samples) ? f.samples : []).find((s) => s && s.devid === devid.value)
    if (!sample?.values) return
    const next = { ...cells.value }
    for (const [k, v] of Object.entries(sample.values)) next[stripDevPrefix(k, devid.value)] = { value: v }
    cells.value = next
  })
  // RV-25：SSE 重连后刷新当前设备实时值
  unsubReconnect = rt.onReconnect(() => {
    if (devid.value) void loadDeviceValues(devid.value)
  })
  try {
    const [r, t, m, d] = await Promise.all([fetchRoster(), fetchTags(), fetchModels(), fetchDevreg()])
    roster.value = r ?? []
    tags.value = t ?? {}
    models.value = m ?? {}
    devreg.value = d ?? {}
    instanceId.value = defaultInstance()
  } catch (e) {
    loadError.value = e instanceof Error ? e.message : '加载目标失败'
  }
})

onBeforeUnmount(() => {
  unsubRt?.()
  unsubRt = null
  unsubReconnect?.()
  unsubReconnect = null
})

watch(instanceId, () => {
  devid.value = devices.value[0] ?? ''
})

let cellsSeq = 0
async function loadDeviceValues(d: string) {
  const seq = ++cellsSeq
  try {
    const raw = await fetchDevices(d)
    if (seq !== cellsSeq || d !== devid.value) return // RV-10：切换设备/重连后丢弃过期响应
    const out: Record<string, { value: unknown }> = {}
    for (const [field, cell] of Object.entries(cellsOfDevice(raw, d))) {
      const info = parseCell(cell)
      if (info) out[field] = { value: info.value }
    }
    cells.value = out
    const cur = out[tag.value]?.value
    value.value = typeof cur === 'boolean' ? String(cur) : cur === undefined || cur === null ? '' : String(numericValue(cur) ?? cur)
  } catch {
    /* 读不到当前值不阻断表单 */
  }
}

watch(devid, (d) => {
  tag.value = d ? writableTags(tags.value, d)[0] ?? '' : ''
  cells.value = {}
  if (!d) return
  void loadDeviceValues(d)
})

watch(tag, (t) => {
  const cur = cells.value[t]?.value
  value.value = typeof cur === 'boolean' ? String(cur) : cur === undefined || cur === null ? '' : String(numericValue(cur) ?? cur)
})

watch(template, (id) => {
  const t = TEMPLATES.find((x) => x.id === id)
  if (t) {
    cmd.value = t.cmd
    payload.value = t.payload
    payloadError.value = ''
  }
})

function requestConfirm() {
  payloadError.value = ''
  if (!current.value) {
    showToast('先选择运行中的实例', 'bad')
    return
  }
  if (!devid.value) {
    showToast('先选择设备', 'bad')
    return
  }
  if (mode.value === 'write') {
    if (!tag.value) {
      showToast('该设备没有可写点（模型 rw=r）', 'bad')
      return
    }
    if (!addrOf(tag.value)) {
      showToast('该点缺少协议地址（模型未声明 addr）', 'bad')
      return
    }
  } else {
    const check = validatePayload(payload.value)
    if (!check.ok) {
      payloadError.value = check.error
      return
    }
  }
  if (mode.value === 'write') {
    if (!writeCheck.value.ok) {
      showToast(writeCheck.value.error, 'bad')
      return
    }
  }
  confirmOpen.value = true
}

async function execute() {
  busy.value = true
  const target = `${instanceId.value} / ${devid.value}`
  try {
    let result
    if (mode.value === 'write') {
      if (!writeCheck.value.ok) throw new Error(writeCheck.value.error)
      const data = { tag: tag.value, value: writeCheck.value.value }
      result = await sendCommand(instanceId.value, devid.value, data, ack.value)
    } else {
      const parsed = validatePayload(payload.value)
      if (!parsed.ok) throw new Error(parsed.error)
      result = await sendCommand(instanceId.value, devid.value, parsed.value as Record<string, unknown>, ack.value)
    }
    const text = outcomeText(200, !!result?.acked)
    recent.value = [{ at: new Date().toLocaleTimeString('zh-CN'), target, detail: mode.value === 'write' ? `写 ${tag.value}=${value.value}` : `${cmd.value} ${payload.value}`, ok: true }, ...recent.value].slice(0, 10)
    showToast(text)
  } catch (e) {
    const status = e instanceof ApiError ? e.status : 0
    const text = status ? outcomeText(status) : e instanceof Error ? e.message : '执行失败'
    recent.value = [{ at: new Date().toLocaleTimeString('zh-CN'), target, detail: text, ok: false }, ...recent.value].slice(0, 10)
    showToast(text, 'bad')
  } finally {
    busy.value = false
    confirmOpen.value = false
  }
}

const selectedBool = computed(() => writeDataType.value === 'bool' || typeof cells.value[tag.value]?.value === 'boolean' || cells.value[tag.value]?.value === 'true' || cells.value[tag.value]?.value === 'false')
</script>

<template>
  <PageHead title="控制" sub="向设备写入数据或下发指令 · 写操作有物理副作用，需二次确认；操作记录仅本次会话前端暂存（审计持久化待后端）">
    <template #actions><Badge tone="warn">仅管理员（角色分级待后端）</Badge></template>
  </PageHead>

  <div class="note warn" style="margin-bottom: 12px">
    审计持久化 / 角色分级 / 双人复核 / 写保护白名单为后端后续能力；本页「最近操作」为本次会话前端暂存。只读点（模型 rw=r）不可写，插件写路径还会独立拒绝。
  </div>

  <div v-if="loadError" class="note warn">{{ loadError }}</div>

  <div class="grid two">
    <div class="card">
      <div class="card-h">目标与操作</div>
      <div class="card-b">
        <div class="field">
          <label for="ctl-inst">目标实例</label>
          <select id="ctl-inst" v-model="instanceId" class="input">
            <option v-for="r in running" :key="r.inst_id" :value="r.inst_id">{{ instLabel(r) }}</option>
          </select>
          <span class="help">只列运行中的实例（未运行实例后端返回 404）</span>
        </div>
        <div class="field">
          <label for="ctl-dev">目标设备</label>
          <select id="ctl-dev" v-model="devid" class="input">
            <option v-for="d in devices" :key="d" :value="d">{{ d }}</option>
          </select>
        </div>

        <Segmented v-model="mode" :options="[{ value: 'write', label: '写点位' }, { value: 'raw', label: '下发指令' }]" label="操作方式" />

        <template v-if="mode === 'write'">
          <div class="field">
            <label for="ctl-tag">变量</label>
            <select id="ctl-tag" v-model="tag" class="input">
              <option v-for="t in allTagRows" :key="t.field" :value="t.field" :disabled="!t.writable">{{ t.field }} · {{ t.writable ? '可写 rw' : '只读 r' }}</option>
            </select>
            <span class="help">可写性来自模型 <code>TagTemplate.rw</code>（GET /api/v1/tags effective 视图已暴露 rw）；插件写门禁（WriteAcl / target.rw）仍独立拒绝</span>
          </div>
          <div class="field"><label>协议地址</label><span class="mono cell-sub">{{ addrOf(tag) || '未声明' }}</span></div>
          <div class="field">
            <label for="ctl-value">写入值</label>
            <select v-if="selectedBool" id="ctl-value" v-model="value" class="input"><option value="true">true</option><option value="false">false</option></select>
            <input v-else id="ctl-value" v-model="value" class="input" />
            <span class="help">值类型与范围按点表校验，越界在提交前拦截</span>
          </div>
          <div class="field">
            <label>选项</label>
            <label class="rt-opt"><input v-model="ack" type="checkbox" />等待写回执（ack=true；最长 12s，超时 504 / 失败 422）</label>
            <span class="help">写后回读校验由插件 app_config.verify_write 决定，不是请求参数</span>
          </div>
          <p v-if="writable.length === 0" class="note warn">该设备没有可写点：只读点（rw=r）或模型未声明可写。</p>
        </template>

        <template v-else>
          <div class="field">
            <label for="ctl-tpl">命令模板</label>
            <select id="ctl-tpl" v-model="template" class="input">
              <option v-for="t in TEMPLATES" :key="t.id" :value="t.id">{{ t.label }}</option>
            </select>
          </div>
          <div class="field">
            <label for="ctl-cmd">cmd</label>
            <input id="ctl-cmd" v-model="cmd" class="input" />
          </div>
          <div class="field">
            <label for="ctl-payload">载荷（JSON）</label>
            <textarea id="ctl-payload" v-model="payload" class="payload" spellcheck="false" />
            <span class="cell-sub" :class="{ 'text-danger': !jsonOk }">{{ jsonOk ? 'JSON 合法' : 'JSON 非法：请检查语法' }}</span>
          </div>
          <p v-if="payloadError" class="note warn" role="alert">{{ payloadError }}</p>
        </template>

        <div class="toolbar" style="margin-top: 12px">
          <Button variant="primary" icon="send" :disabled="busy" @click="requestConfirm()">预览并确认</Button>
        </div>
      </div>
    </div>

    <div class="card">
      <div class="card-h">请求预览 <span class="sub">实际发送内容（data 为 JSON 文本字符串）</span></div>
      <div class="card-b">
        <pre class="preview">{{ payloadText }}</pre>
        <div class="cell-sub" style="margin-top: 8px">
          <span class="mono">POST /api/v1/command/send</span> · <span class="mono">ack=true</span> 最长等 12s 写回执（200 成功 / 422 明确失败 / 504 超时 / 404 实例未运行）· <span class="mono">data</span> 由插件 <span class="mono">handle_write</span> 解析
        </div>
      </div>
    </div>
  </div>

  <div class="card" style="margin-top: 12px">
    <div class="card-h">最近操作 <span class="sub">本次会话暂存</span></div>
    <div class="card-b">
      <table v-if="recent.length">
        <thead><tr><th>时间</th><th>目标</th><th>命令</th><th>状态</th></tr></thead>
        <tbody>
          <tr v-for="(op, i) in recent" :key="i">
            <td class="mono">{{ op.at }}</td><td class="mono">{{ op.target }}</td><td class="cell-sub">{{ op.detail }}</td>
            <td><Badge :tone="op.ok ? 'ok' : 'bad'">{{ op.ok ? '成功' : '失败' }}</Badge></td>
          </tr>
        </tbody>
      </table>
      <p v-else class="cell-sub">本次会话还没有写操作。后端暂无审计查询端点。</p>
    </div>
  </div>

  <Modal :open="confirmOpen" title="确认下发" icon="send" danger confirm-text="确认执行" :busy="busy" @cancel="confirmOpen = false" @confirm="execute">
    <p class="cell-sub">目标：<span class="mono">{{ instanceId }} / {{ devid }}</span></p>
    <pre class="preview">{{ payloadText }}</pre>
  </Modal>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
