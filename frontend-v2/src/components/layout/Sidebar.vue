<script setup lang="ts">
// Sidebar（AUV2-T4）：3 组导航 + 设计规范页脚；菜单名前置图标、无右侧补充字符。
import { RouterLink } from 'vue-router'
import Icon from '../ui/Icon.vue'
import { NAV_FOOT, NAV_GROUPS } from '../../lib/nav'
</script>

<template>
  <aside class="sidebar">
    <div class="brand">
      <span class="brand-mark">R</span>
      <span class="brand-name">rs-iot</span>
      <span class="brand-tag">v2</span>
    </div>
    <nav class="nav" aria-label="主导航">
      <div v-for="group in NAV_GROUPS" :key="group.id" class="nav-group">
        <div class="nav-group-title">{{ group.title }}</div>
        <RouterLink
          v-for="item in group.items"
          :key="item.name"
          :to="{ name: item.name }"
          class="nav-item"
          active-class="is-active"
        >
          <Icon :name="item.icon" />
          <span class="nav-label">{{ item.label }}</span>
        </RouterLink>
      </div>
    </nav>
    <div class="nav-foot">
      <RouterLink
        v-for="item in NAV_FOOT"
        :key="item.name"
        :to="{ name: item.name }"
        class="nav-item"
        active-class="is-active"
      >
        <Icon :name="item.icon" />
        <span class="nav-label">{{ item.label }}</span>
      </RouterLink>
    </div>
  </aside>
</template>
