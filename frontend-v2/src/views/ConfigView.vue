<script setup lang="ts">
// 系统配置（AUV2-T13）：运行时配置只读脱敏视图（五组）+ 导出 + 开发弱凭据警示。
import { computed, onMounted, ref } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Card from '../components/ui/Card.vue'
import Icon from '../components/ui/Icon.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Toast from '../components/ui/Toast.vue'
import { fetchConfig } from '../api/config'
import { groupConfig, maskSecrets, weakJwt } from '../lib/configModel'

const loading = ref(true)
const error = ref('')
const raw = ref<Record<string, unknown> | null>(null)
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })

const groups = computed(() => (raw.value ? groupConfig(maskSecrets(raw.value)) : []))
const weak = computed(() => {
  const cfg = raw.value ?? {}
  const api = (cfg.api ?? {}) as Record<string, unknown>
  return weakJwt(String(cfg.jwt_secret ?? api.jwt_secret ?? ''))
})

async function load() {
  loading.value = true
  error.value = ''
  try {
    raw.value = await fetchConfig()
  } catch (e) {
    raw.value = null
    error.value = e instanceof Error ? e.message : '配置加载失败'
  } finally {
    loading.value = false
  }
}

onMounted(load)

function exportJson() {
  const blob = new Blob([JSON.stringify(maskSecrets(raw.value ?? {}), null, 2)], { type: 'application/json' })
  const a = document.createElement('a')
  a.href = URL.createObjectURL(blob)
  a.download = 'rsiot-config-masked.json'
  a.click()
  URL.revokeObjectURL(a.href)
  toast.value = { show: true, message: '已导出脱敏配置', tone: 'info' }
  setTimeout(() => (toast.value.show = false), 2600)
}
</script>

<template>
  <PageHead title="系统配置" sub="运行时配置只读视图 · 敏感项已脱敏（***）；修改走配置文件并重启">
    <template #actions><Button icon="download" @click="exportJson()">导出</Button></template>
  </PageHead>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load()">重试</Button></div>
  <div v-else-if="loading" class="card card-b"><Skeleton :rows="6" /></div>
  <template v-else>
    <div class="grid two">
      <Card v-for="g in groups" :key="g.title" :title="g.title" :icon="g.icon">
        <div class="stat-list">
          <div v-for="it in g.items" :key="it.key">
            <div class="k">{{ it.key }}</div>
            <div class="v" :class="{ mono: it.mono, 'text-danger': it.warn }">{{ it.value }}</div>
          </div>
        </div>
      </Card>
    </div>
    <p v-if="weak" class="note warn" style="margin-top: 12px">
      <Icon name="alert" size="sm" />
      开发环境使用默认账号与弱 JWT 密钥，仅限本机 / 测试入口；转为生产用途前必须更换。
    </p>
  </template>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
