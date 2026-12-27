<script setup lang="ts">
// 外部实例一次性 token（AUV2-T6）：明文只显示这一次；再次保存即轮换。
import Modal from '../../ui/Modal.vue'

defineProps<{ open: boolean; instId: string; token: string }>()
const emit = defineEmits<{ close: [] }>()
</script>

<template>
  <Modal :open="open" title="外部插件一次性 token" icon="key" confirm-text="我已复制" @cancel="emit('close')" @confirm="emit('close')">
    <p class="cell-sub">实例 <b>{{ instId }}</b> 的访问 token —— 只显示这一次，再次保存即轮换、旧 token 立即失效。</p>
    <pre class="preview" aria-label="一次性 token">{{ token }}</pre>
    <p class="note warn">把 token 交付给该外部进程；不要写入代码库或日志。</p>
  </Modal>
</template>
