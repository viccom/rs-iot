<script setup lang="ts">
// 删除实例级联确认（AUV2-T6）：列出将执行的动作，勾选「已知悉」后才能删除。
import { ref, watch } from 'vue'
import Modal from '../../ui/Modal.vue'

const props = defineProps<{ open: boolean; instId: string; busy?: boolean }>()
const emit = defineEmits<{ cancel: []; confirm: [] }>()

const ack = ref(false)
watch(
  () => props.open,
  (open) => {
    if (open) ack.value = false
  },
)
</script>

<template>
  <Modal
    :open="open"
    :title="`删除实例 ${instId}`"
    icon="trash"
    danger
    :confirm-text="busy ? '删除中…' : '删除'"
    :busy="busy || !ack"
    @cancel="emit('cancel')"
    @confirm="ack && emit('confirm')"
  >
    <p class="cell-sub">将执行以下级联动作：</p>
    <ul class="cascade">
      <li>停止 task 并移除运行态</li>
      <li>清除该实例设备的 rtdata（多宿主共写则保留）</li>
      <li>清除 stat / trace</li>
      <li>删除 instances 配置</li>
      <li>吊销外部插件 token</li>
      <li>清除 Lua kv</li>
    </ul>
    <label class="rt-opt"><input v-model="ack" type="checkbox" />已知悉上述影响</label>
  </Modal>
</template>
