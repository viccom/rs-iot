// frontend-v2/src/App.vue
<script setup lang="ts">
// 根组件：T1 最小壳（RouterView）；T4 引入 AppShell/Toast/确认层。
// 图标 sprite 全站内联一次（AUV2-T2/D6），Icon.vue 通过 <use href="#i-..."> 引用。
import { RouterView } from 'vue-router'
import { SPRITE } from './lib/icons'
</script>

<template>
  <div class="sprite-host" v-html="SPRITE" hidden aria-hidden="true"></div>
  <RouterView />
</template>
