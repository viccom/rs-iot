// frontend-v2/src/main.ts
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import { router } from './router'
import { applyTheme, readStoredTheme } from './lib/theme'
import { redirectToLogin } from './lib/session'
import { setUnauthorizedHandler } from './api/http'
import { initPlatformEmbed } from './lib/platformEmbed'
import './styles/tokens.css'
import './styles/base.css'
import './styles/components.css'

// 主题先于挂载应用，避免首帧闪烁；401 统一跳登录（路由层决定导航）。
applyTheme(readStoredTheme())
setUnauthorizedHandler(() => {
  // RV-07：401 回调传的是 API 路径；回跳必须用当前页面 fullPath（含 query）。
  const from = router.currentRoute.value.fullPath || '/overview'
  if (router.currentRoute.value.path === '/login') return
  void redirectToLogin(router, from)
})

// RV-25：全局兜底，渲染/异步未捕获异常只记录不静默丢失（避免控制台外无感知）
window.addEventListener('unhandledrejection', (e) => {
  console.error('[app] unhandled rejection', e.reason)
})
const app = createApp(App)
app.config.errorHandler = (err, _instance, info) => {
  console.error('[app] error', info, err)
}
// iot-fleet 平台嵌入（前后端分离）：先换会话再挂载，路由守卫才能看到已注入的会话镜像。
void initPlatformEmbed().finally(() => {
  app.use(createPinia()).use(router).mount('#app')
})
