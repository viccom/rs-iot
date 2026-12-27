// frontend-v2/src/lib/now.ts
// 相对时间 ticker：让「N 秒前」在页面停留期间继续走动，而不是渲染时冻结。
import { onScopeDispose, ref } from 'vue'

export function useNow(intervalMs = 30_000) {
  const now = ref(Date.now())
  const timer = setInterval(() => {
    now.value = Date.now()
  }, intervalMs)
  onScopeDispose(() => clearInterval(timer))
  return now
}
