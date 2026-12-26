# rs-iot 管理台 v2（frontend-v2）

AUV2 计划的独立前端工程（与 v1 `../frontend/` 平级，v1 零改动）。视觉/交互基线是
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
npx playwright test    # e2e（自动起 127.0.0.1:5296，复用本机 Chromium）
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
  stores/              auth/overview/instances/data/models/scripts/market/syslogs
  components/{ui,layout,domain}  基元 / 壳层 / 各域组件
  views/               12 业务页 + 登录 + 404
  styles/              tokens.css（--iot-*）/ base.css / components.css（原型类名）
e2e/                   每个任务一个 spec，`@T<n>` 标签可 --grep
```

## 测试与依赖

- Vitest：`src/**/*.test.ts`（纯函数/组件/store）；Playwright：`e2e/*.spec.ts`（路由 mock，不依赖真实后端）。
- 测试依赖（devDependencies）：`@vue/test-utils`（MIT）、`@playwright/test`（Apache-2.0）、
  `@vitest/coverage-v8`（MIT）、`@types/node`（MIT）。生产依赖与 v1 相同（Vue/Pinia/vue-router/CodeMirror），
  **无组件库/图标字体/图表库/远程 JS**。
- 覆盖率门槛建议（计划 §6.3）：`lib`/`stores`/`components/ui` ≥80%，`views`/`domain` ≥60%；
  当前未接入 CI 强制阈值（本地 `vitest --coverage` 可看）。

## 与计划的偏差

见 `../docs/designs/2026-12-26-admin-ui-v2-implementation-plan.md` §11：
D-01（独立工程而非 `frontend/src/v2/`）、D-02（用户标记兼作登出）、D-03（视觉核验以像素/DOM 程序化替代目检）、
D-04（阶段 B 切换由 gateway 指向本目录 `dist/`，v1 保留可回退）。
