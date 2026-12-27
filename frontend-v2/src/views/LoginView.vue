<script setup lang="ts">
// LoginView（AUV2-T4）：原型无登录页，按令牌补最小实现（账号/密码/提交/错误提示）。
import { ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import Button from '../components/ui/Button.vue'
import { useAuthStore } from '../stores/auth'
import { useTheme } from '../lib/theme'
import { ApiError } from '../api/http'
import { safeRedirectPath } from '../lib/session'

const auth = useAuthStore()
const router = useRouter()
const route = useRoute()
const { theme } = useTheme()

const userId = ref('')
const pass = ref('')
const busy = ref(false)
const error = ref('')

async function submit() {
  if (busy.value) return
  error.value = ''
  if (!userId.value || !pass.value) {
    error.value = '请输入账号与密码'
    return
  }
  busy.value = true
  try {
    await auth.login(userId.value, pass.value)
    const redirect = safeRedirectPath(route.query.redirect)
    await router.push(redirect)
  } catch (e) {
    error.value = e instanceof ApiError || e instanceof Error ? e.message : '登录失败'
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="app login-page" :data-theme="theme">
    <form class="card login-card" @submit.prevent="submit">
      <div class="login-brand">
        <span class="brand-mark">R</span>
        <div>
          <h1>登录</h1>
          <p class="cell-sub">rs-iot 管理台 · v2</p>
        </div>
      </div>
      <label class="login-field">
        <span>账号</span>
        <input v-model="userId" class="input" name="user_id" autocomplete="username" />
      </label>
      <label class="login-field">
        <span>密码</span>
        <input v-model="pass" class="input" type="password" name="pass" autocomplete="current-password" />
      </label>
      <p v-if="error" class="login-err" role="alert">{{ error }}</p>
      <Button variant="primary" type="submit" :disabled="busy">{{ busy ? '登录中…' : '登录' }}</Button>
    </form>
  </div>
</template>
