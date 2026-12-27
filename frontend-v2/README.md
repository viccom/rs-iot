# rs-iot 管理台 v2（frontend-v2）

管理台 v2 的独立前端工程（当前主线；与 v1 `../frontend/` 平级，v1 legacy 不再新增功能、待切换后归档）。视觉/交互基线是
`../docs/designs/2026-12-24-admin-ui-redesign-prototype.html`，令牌与组件规则见
`../docs/designs/2026-12-24-frontend-design-system.md` §3–§6，API 契约权威是
`../docs/reference/rest-api.md`。

## 运行

```bash
cd frontend-v2
npm ci                 # 依赖（国内镜像已在 npm 配置）
npm run dev            # http://127.0.0.1:5280
npm run build          # vue-tsc --noEmit && vite build → dist/
npm run test -- --run  # Vitest（jsdom）
npx playwright test    # e2e（自动起 127.0.0.1:5296，复用本机 Chromium；先停 5280 dev 防 Vite lock）
```

- API 代理：`RSIOT_PROXY_TARGET`（缺省 `http://127.0.0.1:8080` gateway；真实只读冒烟用
  `http://127.0.0.1:20000`）。API 基址由 `VITE_API_BASE` 覆盖（缺省 `/api/v1`）。
- 浏览器：`CHROME_PATH=/home/ncpe/.local/bin/chromium`（不下载 Playwright 浏览器）。
- 主题：键 `rsiot_admin_v2_theme`（默认 light，独立于 v1 `webhmi_theme`）。

## 结构

```text
src/
  router.ts            12 业务路由 + login + 404 + 旧路由重定向（meta: title/navGroup/auth）
  api/                 http.ts（错误归一化/401/超时）+ 各域端点
  lib/                 icons/tokens 测试、格式化、域模型纯函数（可单测）
  stores/              auth/overview/instances/data/models/scripts/market/syslogs/realtime/trace/caps/system
  components/{ui,layout,domain}  基元 / 壳层 / 各域组件
  views/               12 业务页 + 登录 + 404
  styles/              tokens.css（--iot-*）/ base.css / components.css（原型类名）
e2e/                   每个任务一个 spec，`@T<n>` 标签可 --grep
```

## 测试与依赖

- 当前基线（2026-12-27）：**Vitest 243 用例（36 文件）+ Playwright 82 例 + `vue-tsc --noEmit` + `vite build`**。
- Vitest：`src/**/*.test.ts`（纯函数/组件/store）；Playwright：`e2e/*.spec.ts`（路由 mock，不依赖真实后端）。
- 测试依赖（devDependencies）：`@vue/test-utils`（MIT）、`@playwright/test`（Apache-2.0）、
  `@vitest/coverage-v8`（MIT）、`@types/node`（MIT）。生产依赖：Vue/Pinia/vue-router/CodeMirror（含 `@lezer/highlight` 语法高亮令牌），
  **无组件库/图标字体/图表库/远程 JS**。
- 覆盖率门槛建议（计划 §6.3）：`lib`/`stores`/`components/ui` ≥80%，`views`/`domain` ≥60%；
  当前未接入 CI 强制阈值（本地 `vitest --coverage` 可看）。

## 现状与关联文档

- 实现计划与偏差：`../docs/designs/2026-12-26-admin-ui-v2-implementation-plan.md`（D-01 独立工程、D-02 用户标记兼登出、D-03 视觉程序化核验、D-04 阶段 B 切换）。
- 深度审查修复：`../docs/designs/2026-12-27-frontend-v2-review-fix-list.md`（RV-01–RV-40 全部完成）。
- **阶段 B 切换预案（待用户指令）**：`../docs/ops/frontend-v2-cutover.md`。当前 gateway 仍编译期嵌入 v1 `frontend/dist`，本目录 `dist/` 是切换目标；v1 源码在切换验收后归档。
- 测试/依赖与 CLOSE-1 日志窗口变更：系统日志快照拉满后端 ring 2000、页面渲染最近 500、导出全部匹配；实例详情日志快照 1000/渲染最近 500。
