<script setup lang="ts">
// 设备宫格（AUV2-T7）：ID/模型来源/在线/2 关键值/点数/最近更新/告警数；点击开抽屉。
import Tag from '../../ui/Tag.vue'
import Badge from '../../ui/Badge.vue'
import { fmtAgo, fmtInt } from '../../../lib/format'
import type { SummaryDevice } from '../../../api/overview'

defineProps<{ devices: SummaryDevice[]; alarmCounts: Record<string, number> }>()
const emit = defineEmits<{ open: [devid: string] }>()

function keyValues(d: SummaryDevice): { k: string; v: string }[] {
  return Object.entries(d.values)
    .slice(0, 2)
    .map(([k, v]) => ({ k, v: typeof v === 'number' ? v.toFixed(2) : String(v) }))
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
        <Badge :tone="d.online ? 'ok' : 'off'">{{ d.online ? '在线' : '离线' }}</Badge>
      </div>
      <div class="dev-kv">
        <template v-for="kv in keyValues(d)" :key="kv.k">
          <div><div class="k">{{ kv.k }}</div><div class="v">{{ kv.v }}</div></div>
        </template>
      </div>
      <div class="dev-foot">
        <Tag>{{ fmtInt(d.points) }} 点</Tag>
        <span>{{ fmtAgo(d.last_ts) }}</span>
        <span v-if="alarmCounts[d.devid]" class="alarm-n">{{ alarmCounts[d.devid] }} 告警</span>
      </div>
    </button>
  </div>
</template>
