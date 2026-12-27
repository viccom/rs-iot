<script setup lang="ts">
// 告警（AUV2-T8）：等级/确认态/关键字筛选；行确认/清除；批量确认；空态。
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import Badge from '../components/ui/Badge.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import { ackAlarms, clearAlarm, fetchAlarms } from '../api/alarms'
import { ackSummary, applyAlarmFrame, buildAlarmRows, countByAck, countByPriority, filterRows, type AckFilter, type AlarmFrame, type Priority } from '../lib/alarmsModel'
import { useRealtimeStore } from '../stores/realtime'
import { useToast } from '../lib/toast'

const loading = ref(true)
const error = ref('')
const rowsAll = ref(buildAlarmRows([]))
const selected = ref<Set<string>>(new Set())
const levels = ref<Priority[]>([])
const ackFilter = ref<AckFilter>('all')
const q = ref('')
const busy = ref(false)
const { toast, showToast } = useToast(2600)

const rt = useRealtimeStore()
let unsubAlarm: (() => void) | null = null
let unsubReconnect: (() => void) | null = null

const rows = computed(() => filterRows(rowsAll.value, { levels: levels.value.length ? levels.value : 'all', ack: ackFilter.value, q: q.value }))
const counts = computed(() => countByPriority(rowsAll.value))
const ackCounts = computed(() => countByAck(rowsAll.value))

/** RV-16：列表上限 1000（与后端最大 limit 对齐），避免活跃告警 >200 时计数偏小。 */
const ALARM_LIMIT = 1000
async function load() {
  loading.value = true
  error.value = ''
  try {
    rowsAll.value = buildAlarmRows(await fetchAlarms({ limit: ALARM_LIMIT }))
    selected.value = new Set()
  } catch (e) {
    rowsAll.value = []
    error.value = e instanceof Error ? e.message : '告警加载失败'
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  void load()
  // SSE alarm 帧（fire/clear/ack）→ 增量合并（FIX2）；无需刷新按钮
  unsubAlarm = rt.subscribe('alarm', (raw) => {
    if (!raw || typeof raw !== 'object') return
    rowsAll.value = applyAlarmFrame(rowsAll.value, raw as AlarmFrame)
  })
  // RV-25：SSE 断线重连后补拉一次快照，避免断线期间漏帧
  unsubReconnect = rt.onReconnect(() => void load())
})
onBeforeUnmount(() => {
  unsubAlarm?.()
  unsubReconnect?.()
})

function toggleLevel(p: Priority) {
  levels.value = levels.value.includes(p) ? levels.value.filter((x) => x !== p) : [...levels.value, p]
}

function toggle(key: string) {
  const s = new Set(selected.value)
  if (s.has(key)) s.delete(key)
  else s.add(key)
  selected.value = s
}

const allSelected = computed(() => rows.value.length > 0 && rows.value.every((r) => selected.value.has(r.key)))
function toggleAll() {
  selected.value = allSelected.value ? new Set() : new Set(rows.value.map((r) => r.key))
}

async function ack(keys: string[]) {
  if (keys.length === 0) return
  busy.value = true
  try {
    const r = await ackAlarms(keys)
    showToast(ackSummary(r))
    await load()
  } catch (e) {
    showToast(e instanceof Error ? e.message : '确认失败', 'bad')
  } finally {
    busy.value = false
  }
}

async function clear(key: string) {
  busy.value = true
  try {
    await clearAlarm(key)
    showToast(`已清除 ${key}`)
    await load()
  } catch (e) {
    showToast(e instanceof Error ? e.message : '清除失败', 'bad')
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <PageHead
    title="告警"
    sub="脚本判定并写入的活跃告警 · 等级沿用现有口径（error→P1，warn→P3，info→P4）；确认（ack）与清除（clear）分离：确认后仍活跃，重复 fire 不清确认"
  >
    <template #actions>
      <span class="cell-sub">已选 {{ selected.size }} 条</span>
      <Button variant="primary" icon="check-check" :disabled="selected.size === 0 || busy" @click="ack([...selected])">批量确认</Button>
    </template>
  </PageHead>

  <div class="toolbar">
    <span class="cell-sub">等级</span>
    <Chip :pressed="levels.length === 0" :count="counts.all" @click="levels = []">全部</Chip>
    <Chip :pressed="levels.includes('P1')" :count="counts.P1" @click="toggleLevel('P1')">P1</Chip>
    <Chip :pressed="levels.includes('P3')" :count="counts.P3" @click="toggleLevel('P3')">P3</Chip>
    <Chip :pressed="levels.includes('P4')" :count="counts.P4" @click="toggleLevel('P4')">P4</Chip>
    <span class="spacer" />
    <span class="cell-sub">确认态</span>
    <Chip :pressed="ackFilter === 'all'" :count="ackCounts.all" @click="ackFilter = 'all'">全部</Chip>
    <Chip :pressed="ackFilter === 'no'" :count="ackCounts.no" @click="ackFilter = 'no'">未确认</Chip>
    <Chip :pressed="ackFilter === 'yes'" :count="ackCounts.yes" @click="ackFilter = 'yes'">已确认</Chip>
    <Search v-model="q" placeholder="搜索键 / 消息 / 来源" label="搜索告警" />
  </div>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load()">重试</Button></div>
  <div v-else-if="loading" class="card card-b"><Skeleton :rows="5" /></div>
  <div v-else class="card">
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th class="rt-checkcell"><input type="checkbox" class="rt-check" aria-label="全选当前告警" :checked="allSelected" @change="toggleAll" /></th>
            <th>等级</th><th>键</th><th>消息</th><th>来源实例</th><th>设备</th><th class="num">次数</th><th>首次触发</th><th>确认态</th><th style="text-align: right">操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in rows" :key="r.key">
            <td class="rt-checkcell"><input type="checkbox" class="rt-check" :checked="selected.has(r.key)" :aria-label="`选择 ${r.key}`" @change="toggle(r.key)" /></td>
            <td><Badge :tone="r.tone">{{ r.priority }}</Badge></td>
            <td class="mono">{{ r.key }}</td>
            <td>{{ r.message }}</td>
            <td class="mono cell-sub">{{ r.source }}</td>
            <td class="mono cell-sub">{{ r.devid }}</td>
            <td class="num">{{ r.count }}</td>
            <td class="cell-sub">{{ r.firstTime }}</td>
            <td>
              <Badge :tone="r.acked ? 'ok' : 'warn'">{{ r.acked ? '已确认' : '未确认' }}</Badge>
              <div v-if="r.acked" class="cell-sub">{{ r.ackBy }} · {{ r.ackTime }}</div>
            </td>
            <td>
              <div class="row-actions">
                <Button size="sm" icon="check" :disabled="r.acked || busy" @click="ack([r.key])">确认</Button>
                <Button size="sm" variant="danger" icon="x" :disabled="busy" @click="clear(r.key)">清除</Button>
              </div>
            </td>
          </tr>
          <tr v-if="rows.length === 0">
            <td colspan="10"><div class="muted-box">当前无活跃告警</div></td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>

  <p class="note" style="margin-top: 12px">
    接口对齐：<span class="mono">GET /api/v1/alarms?level=&amp;source=&amp;ack=&amp;devid=&amp;q=&amp;limit=</span>；
    <span class="mono">POST /api/v1/alarms/ack</span> body <span class="mono">{keys:[...]}</span>（幂等、保留最早确认人）；
    <span class="mono">DELETE /api/v1/alarms?key=</span> 为清除。P1/P3/P4 是展示映射，接口传 error/warn/info。
  </p>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
