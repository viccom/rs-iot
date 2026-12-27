<script setup lang="ts">
// 数据链路（AUV2-T5）：现场设备 → 采集实例 → lux 实时库 → Chronix 历史。
import Card from '../../ui/Card.vue'
import Icon from '../../ui/Icon.vue'
import Badge from '../../ui/Badge.vue'
import type { ChainNode } from '../../../lib/overviewModel'

defineProps<{ nodes: ChainNode[] }>()
</script>

<template>
  <Card title="数据链路" sub="现场 → 历史" icon="workflow">
    <div class="chain">
      <template v-for="(node, i) in nodes" :key="node.label">
        <div v-if="i > 0" class="arrow" aria-hidden="true">→</div>
        <div class="node">
          <b><Icon :name="node.icon" size="sm" />{{ node.label }}</b>
          <span>{{ node.sub }}</span>
          <div style="margin-top: 6px"><Badge :tone="node.tone">{{ node.badge }}</Badge></div>
        </div>
      </template>
    </div>
  </Card>
</template>
