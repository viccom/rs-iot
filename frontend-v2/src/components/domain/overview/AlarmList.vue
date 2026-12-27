<script setup lang="ts">
// 活跃告警（AUV2-T5）：P1/P3/P4 徽标 + 键名 + 描述 + 来源实例；空态给下一步。
import { RouterLink } from 'vue-router'
import Card from '../../ui/Card.vue'
import Icon from '../../ui/Icon.vue'
import Badge from '../../ui/Badge.vue'
import EmptyState from '../../ui/EmptyState.vue'
import type { AlarmRow } from '../../../lib/overviewModel'

defineProps<{ rows: AlarmRow[]; total?: number }>()
</script>

<template>
  <Card title="活跃告警" :sub="total ? `按等级 · 共 ${total} 条` : '按等级'" icon="bell">
    <template #actions>
      <RouterLink class="btn sm" :to="{ name: 'alarms' }"><Icon name="arrow-right" size="sm" />查看全部</RouterLink>
    </template>
    <div v-if="rows.length === 0">
      <EmptyState title="暂无活跃告警" message="采集与加工实例触发告警后会出现在这里" />
    </div>
    <template v-else>
      <div class="alarm-list">
      <div v-for="row in rows" :key="row.key" class="alarm-row">
        <Badge :tone="row.tone">{{ row.level }}</Badge>
        <div class="msg">
          <div class="k">{{ row.key }}</div>
          <div class="m" :title="row.message">{{ row.message }}</div>
        </div>
        <span class="cell-sub">{{ row.source }}</span>
      </div>
      </div>
    </template>
  </Card>
</template>
