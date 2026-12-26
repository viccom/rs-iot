<script setup lang="ts">
// 设备宫格（AUV2-T7；FIX3）：ID/模型来源/在线/关键值（描述+单位）/点数/最近更新/归属实例/告警数；点击开抽屉。
import Tag from '../../ui/Tag.vue'
import Badge from '../../ui/Badge.vue'
import { fmtAgo, fmtInt, fmtValue } from '../../../lib/format'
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

/** 模型行（FIX6）：modelName/modelId/protocol 去重并跳过占位 —（本地模型常无 name/protocol）。 */
function metaLine(d: SummaryDevice): string {
  const m = props.meta?.[d.devid]
  if (!m) return '—'
  const parts = [m.modelName, m.modelId, m.protocol].filter((x, i, arr) => !!x && x !== '—' && arr.indexOf(x) === i)
  return parts.join(' · ') || '—'
}

function keyValues(d: SummaryDevice): { k: string; v: string; unit: string }[] {
  return Object.entries(d.values)
    .slice(0, 2)
    .map(([k, v]) => {
      const t = props.tags?.[`${d.devid}.${k}`]
      const desc = typeof t?.desc === 'string' && t.desc ? t.desc : k
      const unit = typeof t?.unit === 'string' ? t.unit : ''
      return { k: desc, v: fmtValue(v), unit }
    })
}
</script>

<template>
  <div class="dev-grid">
    <button
      v-for="d in devices"
      :key="d.devid"
      type="button"
      class="dev-card"
      :class="{ nodata: !d.online }"
      @click="emit('open', d.devid)"
    >
      <div class="dev-top">
        <span class="dev-id">{{ d.devid }}</span>
        <Tag v-if="meta?.[d.devid]?.managed" variant="managed">平台托管</Tag>
        <Tag v-else>本地</Tag>
        <span style="margin-left: auto"><Badge :tone="d.online ? 'ok' : 'off'">{{ d.online ? '在线' : '无数据' }}</Badge></span>
      </div>
      <div class="dev-name">{{ metaLine(d) }}</div>
      <div class="dev-kv">
        <template v-for="kv in keyValues(d)" :key="kv.k">
          <div><div class="k">{{ kv.k }}</div><div class="v">{{ kv.v }} <span style="font-weight: 400; color: var(--iot-muted); font-size: 11px">{{ kv.unit }}</span></div></div>
        </template>
        <div><div class="k">点位</div><div class="v">{{ fmtInt(d.points) }}</div></div>
        <div><div class="k">最近更新</div><div class="v">{{ fmtAgo(d.last_ts) }}</div></div>
      </div>
      <div class="dev-foot">
        <span class="mono">{{ meta?.[d.devid]?.inst || '—' }}</span>
        <span v-if="alarmCounts[d.devid]" class="alarm-n">告警 {{ alarmCounts[d.devid] }}</span>
      </div>
    </button>
  </div>
</template>
