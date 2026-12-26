<script setup lang="ts">
// 实例状态表（AUV2-T5）：运行中在前；来源标签区分本地/Hub 托管；空态给下一步。
import { computed } from 'vue'
import { RouterLink } from 'vue-router'
import Card from '../../ui/Card.vue'
import Icon from '../../ui/Icon.vue'
import Badge from '../../ui/Badge.vue'
import Tag from '../../ui/Tag.vue'
import Table from '../../ui/Table.vue'
import type { InstanceRow, Tone } from '../../../lib/overviewModel'

const props = defineProps<{ rows: InstanceRow[] }>()

// Table 以 Record 行模型渲染；摊平成新对象保持逐单元格访问，同时保留领域类型。
const tableRows = computed<Record<string, unknown>[]>(() => props.rows.map((r) => ({ ...r })))
const toneOf = (row: Record<string, unknown>) => row.tone as Tone
const labelOf = (row: Record<string, unknown>) => String(row.stateLabel)

const columns = [
  { key: 'inst_id', label: '实例' },
  { key: 'app_code', label: '插件' },
  { key: 'source', label: '来源' },
  { key: 'devices', label: '绑定设备', numeric: true },
  { key: 'state', label: '状态' },
]
</script>

<template>
  <Card title="实例状态" sub="按状态排序" icon="box">
    <template #actions>
      <RouterLink class="btn sm" :to="{ name: 'instances' }"><Icon name="arrow-right" size="sm" />管理实例</RouterLink>
    </template>
    <Table
      :columns="columns"
      :rows="tableRows"
      row-key="inst_id"
      empty-title="还没有实例"
      empty-message="新建采集实例后出现在这里"
    >
      <template #cell-inst_id="{ value }"><span class="cell-main">{{ value }}</span></template>
      <template #cell-source="{ value }">
        <Tag :variant="value === 'Hub 托管' ? 'managed' : 'default'">{{ value }}</Tag>
      </template>
      <template #cell-state="{ row }">
        <Badge :tone="toneOf(row)">{{ labelOf(row) }}</Badge>
      </template>
    </Table>
  </Card>
</template>
