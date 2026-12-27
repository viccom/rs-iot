<script setup lang="ts">
// Topbar（AUV2-T4）：面包屑 + 开发环境标签 + 网关 ID（等宽）+ 主题切换 + 用户标记（点击登出）。
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import Icon from '../ui/Icon.vue'
import Tag from '../ui/Tag.vue'
import Badge from '../ui/Badge.vue'
import Breadcrumb from './Breadcrumb.vue'
import { useAuthStore } from '../../stores/auth'
import { useRealtimeStore } from '../../stores/realtime'

const props = defineProps<{
  theme: 'light' | 'dark'
  /** 网关硬件 ID；未接入时隐藏。 */
  gatewayId?: string
  /** GET /sysinfo.version；未取到时不显示。 */
  version?: string
}>()
const emit = defineEmits<{ toggleTheme: [] }>()

const auth = useAuthStore()
const rt = useRealtimeStore()
const router = useRouter()
const initial = computed(() => (auth.user ? auth.user.charAt(0).toUpperCase() : 'A'))

async function logout() {
  await auth.logout()
  await router.push('/login')
}

const envTag = (import.meta.env.VITE_ENV_TAG as string | undefined) || '开发环境'
</script>

<template>
  <div class="topbar">
    <Breadcrumb />
    <div class="topbar-right">
      <Badge v-if="rt.status === 'error'" tone="bad" title="实时事件连接中断，正在自动重试">实时中断</Badge>
      <Tag variant="env">{{ envTag }}</Tag>
      <span v-if="version" class="mono cell-sub version-tag" title="版本（GET /api/v1/sysinfo · version）">{{ version }}</span>
      <span class="mono gw-id" :title="gatewayId ? '网关 ID' : '网关 ID（待接入）'">{{ gatewayId || '—' }}</span>
      <button
        type="button"
        class="btn icon"
        :title="props.theme === 'light' ? '切换深色' : '切换浅色'"
        aria-label="切换主题"
        @click="emit('toggleTheme')"
      >
        <Icon v-if="props.theme === 'light'" name="sun" />
        <Icon v-else name="moon" />
      </button>
      <button
        type="button"
        class="brand-mark user-mark"
        :title="'登出'"
        :aria-label="`登出（${auth.user || '未登录'}）`"
        @click="logout"
      >
        {{ initial }}
      </button>
    </div>
  </div>
</template>
