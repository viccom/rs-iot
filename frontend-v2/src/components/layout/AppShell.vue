<script setup lang="ts">
// AppShell（AUV2-T4；FIX1/A5）：侧栏 + 顶栏 + 内容区；.app 承载 --iot-* 令牌与 data-theme。
// 内容由 App.vue 的 <RouterView> 经默认插槽传入（登录/404 不套壳）。
// 顶栏网关 ID 来自 GET /config 的 api.hwid（一次拉取，失败静默显示「—」；父级传 gatewayId 时优先）。
import { onMounted, ref } from 'vue'
import Sidebar from './Sidebar.vue'
import Topbar from './Topbar.vue'
import { useTheme } from '../../lib/theme'
import { fetchConfig } from '../../api/config'
import { gatewayIdOf } from '../../lib/configModel'

const props = defineProps<{ gatewayId?: string }>()

const { theme, toggle } = useTheme()
const hwid = ref('')
onMounted(async () => {
  try {
    hwid.value = gatewayIdOf(await fetchConfig())
  } catch {
    hwid.value = ''
  }
})
</script>

<template>
  <div class="app" :data-theme="theme">
    <Sidebar />
    <div class="main">
      <Topbar :theme="theme" :gateway-id="props.gatewayId ?? hwid" @toggle-theme="toggle" />
      <div class="body">
        <slot />
      </div>
    </div>
  </div>
</template>
