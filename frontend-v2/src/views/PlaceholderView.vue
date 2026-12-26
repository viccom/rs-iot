<script setup lang="ts">
// T1 占位薄壳：T4/T5–T13 用真实视图替换。保留统一 data-view 便于 e2e 定位。
defineProps<{ title: string }>()
</script>

<template>
  <main class="view-stub" :data-view="title">
    <h1>{{ title }}</h1>
    <p>视图建设中（AUV2 分任务替换）。</p>
  </main>
</template>

<style scoped>
.view-stub {
  padding: 24px;
}
.view-stub h1 {
  font-size: 20px;
  margin: 0 0 8px;
}
.view-stub p {
  margin: 0;
  color: #667085;
}
</style>
