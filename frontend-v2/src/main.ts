// frontend-v2/src/main.ts
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import { router } from './router'
import { applyTheme, readStoredTheme } from './lib/theme'
import { redirectToLogin } from './lib/session'
import { setUnauthorizedHandler } from './api/http'
import './styles/tokens.css'
import './styles/base.css'
import './styles/components.css'

// 主题先于挂载应用，避免首帧闪烁；401 统一跳登录（路由层决定导航）。
applyTheme(readStoredTheme())
setUnauthorizedHandler((from) => {
  void redirectToLogin(router, from)
})

createApp(App).use(createPinia()).use(router).mount('#app')
