<script setup lang="ts">
// 根组件（AUV2-T4）：受保护路由套 AppShell（侧栏/顶栏/内容区），登录与 404 独立成页。
// 图标 sprite 全站内联一次（AUV2-T2/D6），Icon.vue 通过 <use href="#i-..."> 引用。
import { computed } from 'vue'
import { RouterView, useRoute } from 'vue-router'
import AppShell from './components/layout/AppShell.vue'
import { SPRITE } from './lib/icons'

const route = useRoute()
const authed = computed(() => !!route.meta.auth)
</script>

<template>
  <div class="sprite-host" v-html="SPRITE" hidden aria-hidden="true"></div>
  <AppShell v-if="authed"><RouterView /></AppShell>
  <RouterView v-else />
</template>
