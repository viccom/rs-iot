// frontend-v2/src/lib/toast.ts
// Toast 状态 composable（RV-27）：自动隐藏定时器随作用域销毁清理，避免旧定时器误关新 toast。
import { onScopeDispose, ref, type Ref } from 'vue'

export type ToastTone = 'info' | 'bad'
export interface ToastState {
  show: boolean
  message: string
  tone: ToastTone
}

export function useToast(durationMs = 3000): {
  toast: Ref<ToastState>
  show: (message: string, tone?: ToastTone) => void
  showToast: (message: string, tone?: ToastTone) => void
  hide: () => void
} {
  const toast = ref<ToastState>({ show: false, message: '', tone: 'info' })
  let timer: ReturnType<typeof setTimeout> | null = null
  function hide() {
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
    toast.value = { ...toast.value, show: false }
  }
  function show(message: string, tone: ToastTone = 'info') {
    if (timer) clearTimeout(timer)
    toast.value = { show: true, message, tone }
    timer = setTimeout(() => {
      timer = null
      toast.value = { ...toast.value, show: false }
    }, durationMs)
  }
  onScopeDispose(hide)
  return { toast, show, showToast: show, hide }
}
