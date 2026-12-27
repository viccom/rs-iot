<script setup lang="ts">
// AppShell（AUV2-T4；FIX1/A5）：侧栏 + 顶栏 + 内容区；.app 承载 --iot-* 令牌与 data-theme。
// 内容由 App.vue 的 <RouterView> 经默认插槽传入（登录/404 不套壳）。
// 顶栏网关 ID 来自 GET /config 的 api.hwid、版本来自 GET /sysinfo.version（一次拉取，失败静默）；
// AUV2-J：启动时用 GET /user/checktoken（裸 Authorization）校验本地会话，明确 401 → 清会话回登录页。
import { onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import Sidebar from './Sidebar.vue'
import Topbar from './Topbar.vue'
import { useTheme } from '../../lib/theme'
import { checkToken } from '../../api/system'
import { gatewayIdOf } from '../../lib/configModel'
import { useAuthStore } from '../../stores/auth'
import { useSystemStore } from '../../stores/system'

const props = defineProps<{ gatewayId?: string }>()

const { theme, toggle } = useTheme()
const router = useRouter()
const route = useRoute()
const auth = useAuthStore()
const sys = useSystemStore()
const hwid = ref('')
const version = ref('')
onMounted(async () => {
  const token = auth.token
  const [cfg, info, chk] = await Promise.all([
    sys.loadConfig().catch(() => null),
    sys.loadSysinfo().catch(() => null),
    token ? checkToken(token) : Promise.resolve({ ok: true, unauthorized: false }),
  ])
  hwid.value = cfg ? gatewayIdOf(cfg) : ''
  version.value = info?.version ? String(info.version) : ''
  if (chk.unauthorized) {
    auth.clear()
    await router.replace({ path: '/login', query: { redirect: route.fullPath } })
  }
})
</script>

<template>
  <div class="app" :data-theme="theme">
    <Sidebar />
    <div class="main">
      <Topbar :theme="theme" :gateway-id="props.gatewayId ?? hwid" :version="version" @toggle-theme="toggle" />
      <div class="body">
        <slot />
      </div>
    </div>
  </div>
</template>
