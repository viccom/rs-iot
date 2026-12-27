<script setup lang="ts">
// 设备宫格（AUV2-T7；FIX3）：ID/模型来源/在线/关键值（描述+单位）/点数/最近更新/归属实例/告警数；点击开抽屉。
import Tag from '../../ui/Tag.vue'
import Badge from '../../ui/Badge.vue'
import { computed } from 'vue'
import { fmtAgo, fmtInt, fmtValue } from '../../../lib/format'
import { useNow } from '../../../lib/now'
import type { SummaryDevice } from '../../../api/overview'
import type { TagMap } from '../../../lib/dataModel'

interface DeviceMeta {
  inst: string
  modelId: string
  modelName: string
  protocol: string
  managed: boolean
}

const props = defineProps<{
  devices: SummaryDevice[]
  alarmCounts: Record<string, number>
  meta?: Record<string, DeviceMeta>
  tags?: TagMap
}>()
const emit = defineEmits<{ open: [devid: string] }>()
/** 30s ticker：刷新「最近更新」相对时间。 */
const now = useNow(30_000)

/** 模型行（FIX6）：modelName/modelId/protocol 去重并跳过占位 —（本地模型常无 name/protocol）。 */
function metaLine(d: SummaryDevice): string {
  const m = props.meta?.[d.devid]
  if (!m) return '—'
  const parts = [m.modelName, m.modelId, m.protocol].filter((x, i, arr) => !!x && x !== '—' && arr.indexOf(x) === i)
  return parts.join(' · ') || '—'
}

function keyValues(d: SummaryDevice): { k: string; v: string; unit: string }[] {
  return Object.entries(d.values ?? {})
    .slice(0, 2)
    .map(([k, v]) => {
      const t = props.tags?.[`${d.devid}.${k}`]
      const desc = typeof t?.desc === 'string' && t.desc ? t.desc : k
      const unit = typeof t?.unit === 'string' ? t.unit : ''
      return { k: desc, v: fmtValue(v), unit }
    })
}
/** RV-30：卡片行预计算（父重渲染/搜索输入时不重复 metaLine+keyValues+fmtValue）。 */
const cards = computed(() =>
  props.devices.map((d) => ({
    d,
    meta: metaLine(d),
    kv: keyValues(d),
    inst: props.meta?.[d.devid]?.inst || '—',
    managed: !!props.meta?.[d.devid]?.managed,
  })),
)
</script>

<template>
  <div class="dev-grid">
    <div
      v-for="c in cards"
      :key="c.d.devid"
      class="dev-card"
      :class="{ nodata: !c.d.online }"
      role="button"
      tabindex="0"
      @click="emit('open', c.d.devid)"
      @keydown.enter.prevent="emit('open', c.d.devid)"
      @keydown.space.prevent="emit('open', c.d.devid)"
    >
      <div class="dev-top">
        <span class="dev-id">{{ c.d.devid }}</span>
        <Tag v-if="c.managed" variant="managed">平台托管</Tag>
        <Tag v-else>本地</Tag>
        <span style="margin-left: auto"><Badge :tone="c.d.online ? 'ok' : 'off'">{{ c.d.online ? '在线' : '无数据' }}</Badge></span>
      </div>
      <div class="dev-name">{{ c.meta }}</div>
      <div class="dev-kv">
        <template v-for="kv in c.kv" :key="kv.k">
          <div><div class="k">{{ kv.k }}</div><div class="v">{{ kv.v }} <span style="font-weight: 400; color: var(--iot-muted); font-size: 11px">{{ kv.unit }}</span></div></div>
        </template>
        <div><div class="k">点位</div><div class="v">{{ fmtInt(c.d.points) }}</div></div>
        <div><div class="k">最近更新</div><div class="v">{{ fmtAgo(c.d.last_ts, now) }}</div></div>
      </div>
      <div class="dev-foot">
        <span class="mono">{{ c.inst }}</span>
        <span v-if="alarmCounts[c.d.devid]" class="alarm-n">告警 {{ alarmCounts[c.d.devid] }}</span>
      </div>
    </div>
  </div>
</template>
