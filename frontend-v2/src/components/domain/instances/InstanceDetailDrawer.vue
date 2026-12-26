<script setup lang="ts">
// 实例详情抽屉（AUV2-T6）：概览 / 绑定设备 / 运行日志 / 通讯报文。
// 日志走 GET /logs/recent?inst_id=；报文先 POST /inst/trace 激活 60s 再拉 target=io_trace。
import { ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Tabs from '../../ui/Tabs.vue'
import Button from '../../ui/Button.vue'
import Table from '../../ui/Table.vue'
import EmptyState from '../../ui/EmptyState.vue'
import { activateTrace, fetchPacketLogs, fetchRecentLogs, type LogEntry } from '../../../api/instances'
import type { RosterEntry } from '../../../api/overview'
import { fmtTime } from '../../../lib/format'

const props = defineProps<{ open: boolean; entry: RosterEntry | null }>()
const emit = defineEmits<{ close: [] }>()

const tab = ref('overview')
const logs = ref<LogEntry[]>([])
const packets = ref<LogEntry[]>([])
const busy = ref(false)
const error = ref('')

const TABS = [
  { value: 'overview', label: '概览' },
  { value: 'devices', label: '绑定设备' },
  { value: 'logs', label: '运行日志' },
  { value: 'packets', label: '通讯报文' },
]

async function loadLogs() {
  if (!props.entry) return
  busy.value = true
  error.value = ''
  try {
    logs.value = await fetchRecentLogs(props.entry.inst_id)
  } catch (e) {
    error.value = e instanceof Error ? e.message : '日志加载失败'
  } finally {
    busy.value = false
  }
}

async function loadPackets(activate: boolean) {
  if (!props.entry) return
  busy.value = true
  error.value = ''
  try {
    if (activate) await activateTrace(props.entry.inst_id, 60)
    packets.value = await fetchPacketLogs(props.entry.inst_id)
  } catch (e) {
    error.value = e instanceof Error ? e.message : '报文加载失败'
  } finally {
    busy.value = false
  }
}

watch(
  () => [props.open, props.entry?.inst_id] as const,
  async ([open]) => {
    if (!open) return
    tab.value = 'overview'
    logs.value = []
    packets.value = []
    error.value = ''
  },
)

watch(tab, (t) => {
  if (t === 'logs') void loadLogs()
  if (t === 'packets') void loadPackets(false)
})

const logColumns = [
  { key: 'ts', label: '时间' },
  { key: 'level', label: '级别' },
  { key: 'message', label: '消息' },
]
const packetColumns = [
  { key: 'dir', label: '方向' },
  { key: 'hex', label: '报文' },
  { key: 'ts', label: '时间' },
]

function packetParts(e: LogEntry) {
  const f = (e.fields ?? {}) as { dir?: string; hex?: string }
  return { dir: f.dir ?? '—', hex: f.hex ?? e.message ?? '' }
}
</script>

<template>
  <Drawer
    :open="open"
    :title="entry ? `实例详情 · ${entry.inst_id}` : '实例详情'"
    :sub="entry ? entry.app_code : ''"
    icon="box"
    width="wider"
    @close="emit('close')"
  >
    <Tabs v-model="tab" :tabs="TABS" label="实例详情页签" />

    <div v-if="error" class="note warn" role="alert">{{ error }}</div>

    <section v-if="tab === 'overview' && entry">
      <div class="field"><label>实例 ID</label><span class="mono">{{ entry.inst_id }}</span></div>
      <div class="field"><label>插件</label><span>{{ entry.app_code }}</span></div>
      <div class="field"><label>宿主形态</label><span>{{ entry.host_kind === 'external' ? '外部插件（bridge）' : '内置' }}</span></div>
      <div class="field"><label>状态</label><span>{{ entry.state }}</span></div>
      <div class="field"><label>自动启动</label><span>{{ entry.auto_start ? '是' : '否' }}</span></div>
      <div class="field"><label>绑定设备</label><span>{{ entry.devices?.length ?? 0 }} 台</span></div>
    </section>

    <section v-else-if="tab === 'devices'">
      <Table
        v-if="entry?.devices?.length"
        :columns="[{ key: 'devid', label: '设备' }, { key: 'bind', label: '绑定参数' }]"
        :rows="entry.devices.map((d) => ({ devid: d.devid, bind: JSON.stringify(d.bind ?? {}) }))"
        row-key="devid"
        empty-title="无绑定设备"
        empty-message=""
      >
        <template #cell-devid="{ value }"><span class="mono">{{ value }}</span></template>
        <template #cell-bind="{ value }"><span class="mono cell-sub">{{ value }}</span></template>
      </Table>
      <EmptyState v-else title="该实例无绑定设备" message="采集类实例在编辑抽屉中绑定设备" />
    </section>

    <section v-else-if="tab === 'logs'">
      <div class="toolbar">
        <span class="cell-sub">最近 200 条（实例过滤）</span>
        <span class="spacer" />
        <Button size="sm" icon="refresh" :disabled="busy" @click="loadLogs()">刷新</Button>
      </div>
      <Table
        :columns="logColumns"
        :rows="logs.map((l) => ({ ...l, ts: fmtTime(l.ts) }))"
        empty-title="暂无日志"
        empty-message="实例运行产生日志后出现在这里"
      />
    </section>

    <section v-else-if="tab === 'packets'">
      <div class="toolbar">
        <span class="cell-sub">报文不落盘；激活后最多抓 60s</span>
        <span class="spacer" />
        <Button size="sm" icon="radio" :disabled="busy" @click="loadPackets(true)">激活抓样并刷新</Button>
      </div>
      <Table
        :columns="packetColumns"
        :rows="packets.map((e) => ({ ts: fmtTime(e.ts), ...packetParts(e) }))"
        empty-title="暂无报文"
        empty-message="先点「激活抓样并刷新」；OPC UA/S7 非裸报文协议不提供 trace"
      >
        <template #cell-hex="{ value }"><span class="mono cell-sub">{{ value }}</span></template>
      </Table>
    </section>

    <template #footer>
      <Button @click="emit('close')">关闭</Button>
    </template>
  </Drawer>
</template>
