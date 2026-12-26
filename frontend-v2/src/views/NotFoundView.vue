<script setup lang="ts">
// NotFoundView（AUV2-T4）：404 → 返回总览。
import { RouterLink } from 'vue-router'
import { useTheme } from '../lib/theme'

const { theme } = useTheme()
</script>

<template>
  <div class="app notfound-page" :data-theme="theme">
    <div class="card notfound-card">
      <h1>页面不存在</h1>
      <p class="cell-sub">链接可能已失效；返回总览继续操作。</p>
      <RouterLink class="btn primary" :to="{ name: 'overview' }">返回总览</RouterLink>
    </div>
  </div>
</template>
