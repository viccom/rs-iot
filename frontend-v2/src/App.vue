// frontend-v2/src/App.vue
<script setup lang="ts">
// T1 最小根：仅 RouterView；T4 引入 AppShell（Sidebar/Topbar）与全局 Toast/确认层。
import { RouterView } from 'vue-router'
</script>

<template>
  <RouterView />
</template>
