<script setup lang="ts">
// Breadcrumb（AUV2-T4）：<b>组</b> / 页；design 等无组页面只显示页名。
import { computed } from 'vue'
import { useRoute } from 'vue-router'
import { groupTitle } from '../../lib/nav'

const route = useRoute()
const group = computed(() => groupTitle(route.meta.navGroup))
const title = computed(() => (route.meta.title as string) ?? '')
</script>

<template>
  <div class="crumb">
    <template v-if="group"><b>{{ group }}</b> / {{ title }}</template>
    <b v-else>{{ title }}</b>
  </div>
</template>
