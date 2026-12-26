<script setup lang="ts">
// AppShell（AUV2-T4）：侧栏 + 顶栏 + 内容区；.app 承载 --iot-* 令牌与 data-theme。
// 内容由 App.vue 的 <RouterView> 经默认插槽传入（登录/404 不套壳）。
import Sidebar from './Sidebar.vue'
import Topbar from './Topbar.vue'
import { useTheme } from '../../lib/theme'

defineProps<{ gatewayId?: string }>()

const { theme, toggle } = useTheme()
</script>

<template>
  <div class="app" :data-theme="theme">
    <Sidebar />
    <div class="main">
      <Topbar :theme="theme" :gateway-id="gatewayId" @toggle-theme="toggle" />
      <div class="body">
        <slot />
      </div>
    </div>
  </div>
</template>
