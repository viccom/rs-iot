# rsiot-mcp 并入核心实施计划（A：stdio 子命令 + 薄壳兼容）

> **状态**：implemented（A 阶段 2026-12-28 实施完成；B 阶段另立）
> **日期**：2026-12-28
> **实施**：2026-12-28 完成 MCPC-T1–T8——`src/mcp/` 迁入、`rs-iot mcp` 子命令、`rsiot-mcp` 薄壳、协议/CLI 测试、门禁与体积/编译实测；本机 warden reasonix 配置切主形态
> **代码**：`src/mcp/mod.rs`、`src/mcp/backend.rs`、`src/mcp/server.rs`、`src/bin/rsiot-mcp.rs`、`src/main.rs`、`Cargo.toml`
> **测试**：`tests/mcp_protocol.rs`、`tests/mcp_cli.rs`、`src/mcp/{server,tools_ops,tools_lua,tools_hmi}.rs` 内单测（58 mcp 单测 + 6 协议 + 2 CLI）
> **遗留**：B（核心进程内 Streamable HTTP MCP 端点）不在本计划，另立后续任务
> **决策**：[产品形态规划](2026-12-28-product-distribution-forms.md) §4.1（用户裁决：A+B 都做、A 先行）
> **任务前缀**：MCPC

**Goal:** 把 `rsiot-mcp` 从独立 crate 并入 `rs-iot` 主 crate：feature `mcp`（默认开启）+ `rs-iot mcp` stdio 子命令，工具实现/risk 三档/25 工具语义与 `RSIOT_BASE`/`RSIOT_JWT` 环境变量全部保持；同时保留 `rsiot-mcp` 薄壳二进制，使既有 reasonix `[[plugins]]` 配置零改动可用。

**Architecture:** 原 crate 的 `backend.rs`（REST 客户端）与 `server.rs`（工具与 risk）原样迁入 `src/mcp/`，仅把 crate 内相对路径改为模块路径；入口逻辑从独立 `main.rs` 收敛为 `mcp::run_stdio()`，由主二进制的 `mcp` 子命令和薄壳二进制共同调用。`mcp` 模块不依赖 `crate::api`，分层图保持无环；后续 B 阶段可在 API 路由挂 Streamable HTTP 服务并复用同一 `server.rs`。

**Tech Stack:** 既有 Rust 栈（tokio / axum 0.8 / reqwest）+ rmcp 3.12（`transport-io`、`macros`；B 阶段再加 `transport-streamable-http-server`）+ schemars 1。

---

## 一、裁决表（执行不再议）

| # | 裁决 | 依据 |
|---|---|---|
| D1 | **A 先行**，B 后续单独立项 | 用户裁决；[产品形态规划](2026-12-28-product-distribution-forms.md) §4.1 |
| D2 | feature `mcp` **默认开启**，可 `--no-default-features` 裁剪 | 同 §4.1；裁剪站点不应被迫携带 rmcp |
| D3 | **保留 `rsiot-mcp` 薄壳二进制**（R2 裁决） | 既有部署 `command = "<dir>/rsiot-mcp"` 零改动；薄壳只是 `rs-iot mcp` 的同进程入口 |
| D4 | 部署主形态为 **`rs-iot mcp`**，薄壳仅兼容过渡 | 用户裁决：后期部署以核心集成 MCP 为主 |
| D5 | 25 工具、risk 三档、`RSIOT_BASE`/`RSIOT_JWT` 语义**零变化** | 工具层是纯 REST 翻译，迁移不改变契约 |
| D6 | `src/mcp/` **不得依赖 `crate::api`** | 分层门禁无环；B 阶段复用 REST 后端而非直接拿 `AppState` |

## 二、代码事实（迁移前核对）

| # | 事实 | 证据 |
|---|---|---|
| C-1 | 独立 workspace 成员，二进制 `rsiot-mcp` | `Cargo.toml:8`（迁移前） |
| C-2 | 入口只读 `RSIOT_BASE`/`RSIOT_JWT` 后 `serve(stdio())` | 原 `crates/rsiot-mcp/src/main.rs` 已删除 |
| C-3 | 后端是 REST 客户端（reqwest + Bearer），不触核心库内部 | 原 `crates/rsiot-mcp/src/backend.rs` 已删除；迁入 `src/mcp/backend.rs` |
| C-4 | 25 个 `#[tool]`；risk 三档（14 只读 / 7 写 / 4 关键写） | 原 `crates/rsiot-mcp/src/server.rs` 已删除；迁入 `src/mcp/server.rs` |
| C-5 | 主 crate 已有 reqwest/serde/serde_json/async-trait/thiserror；缺 rmcp/schemars | 根 `Cargo.toml`；`cargo tree -p rsiot-mcp --depth 1` |
| C-6 | 主 crate 开 `missing_docs`/`missing_debug_implementations`/`unreachable_pub` | `src/lib.rs:10` |
| C-7 | 全路由 JWT 中间件 + `X-Access-Key` 直通 | `src/api/auth.rs:72` |
| C-8 | 分层门禁扫描 `src/` 顶层模块并建无环图 | `scripts/check_layers.py` |

## 三、目标布局

```
src/mcp/mod.rs        # 模块出口 + run_stdio()（原 main.rs 逻辑）
src/mcp/backend.rs    # RsiotBackend / WebBackend / BackendError（原样）
src/mcp/server.rs     # 25 工具 + RiskPolicy + 单测（仅改 crate::backend 路径）
src/bin/rsiot-mcp.rs  # 薄壳：调用 rs_iot::mcp::run_stdio()（required-features=["mcp"]）
tests/mcp_protocol.rs # 原 protocol.rs，导入改 rs_iot::mcp::
tests/mcp_cli.rs      # 子命令与薄壳存在性冒烟
```

workspace members 去掉 `crates/rsiot-mcp`，回到 `[".", "crates/rsiot-gateway", "crates/rsiot-web"]`。

## 四、任务表（TDD）

### MCPC-T1 基线锁定

**Step 1** 迁移前跑现有测试记绿（行为 pin）：

```bash
cargo test -j 2 -p rsiot-mcp
```

预期：43 单测 + 6 协议测全过（2026-12-28 实测；文中早期“48 单测”为旧记录）。此结果作为迁移后的等价基线。

### MCPC-T2 子命令测试先行（RED）

**Files:** Create `tests/mcp_cli.rs`

```rust
#![cfg(feature = "mcp")]

#[test]
fn rs_iot_binary_exposes_mcp_subcommand() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rs-iot"))
        .args(["mcp", "--help"])
        .output()
        .expect("spawn rs-iot");
    assert!(out.status.success(), "mcp --help must exit 0; stderr={:?}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn rsiot_mcp_shim_binary_is_built() {
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_rsiot-mcp")).exists());
}
```

**Step 2** 跑测试确认失败（`mcp` 子命令尚不存在）：

```bash
cargo test -j 2 --test mcp_cli
```

预期：FAIL（clap 报 unrecognized subcommand，退出码非 0）。

### MCPC-T3 迁移模块 + 接线（GREEN）

**Files:**
- Move: 原 `crates/rsiot-mcp/src/backend.rs`、`crates/rsiot-mcp/src/server.rs` 已删除 → `src/mcp/backend.rs`、`src/mcp/server.rs`
- Create: `src/mcp/mod.rs`、`src/bin/rsiot-mcp.rs`
- Modify: `src/lib.rs`、`src/main.rs`、`Cargo.toml`

要点：
1. `server.rs:19` 的 `use crate::backend::…` 改 `use crate::mcp::backend::…`。
2. `src/mcp/mod.rs` 顶部按 `src/api/mod.rs:16` 同款 `#![expect(missing_docs, missing_debug_implementations)]`（`RsiotMcpServer` 持 trait 对象，不便 derive Debug）。
3. `src/lib.rs` 加 `#[cfg(feature = "mcp")] pub mod mcp;`。
4. `src/main.rs` 的 `Command` 加 `#[cfg(feature = "mcp")] Mcp`，分发到 `rs_iot::mcp::run_stdio().await?`。
5. Cargo：`rmcp`/`schemars` optional；`features.mcp = ["dep:rmcp", "dep:schemars", "dep:reqwest"]`；`default` 追加 `mcp`；`[[bin]] name = "rsiot-mcp"` 用 `required-features = ["mcp"]`。

**Step 3** 跑 MCPC-T2 测试确认转绿：

```bash
cargo test -j 2 --test mcp_cli
```

### MCPC-T4 协议层回归（pin）

**Files:** Move 原 `crates/rsiot-mcp/tests/protocol.rs` 已删除 → `tests/mcp_protocol.rs`；导入改 `rs_iot::mcp::{RsiotBackend, RsiotMcpServer, RiskPolicy, BackendError}`；文件首行 `#![cfg(feature = "mcp")]`。

```bash
cargo test -j 2 --test mcp_protocol
cargo test -j 2 --lib mcp::
```

预期：6 协议测 + 43 模块单测全过；`list_tools` 仍为 25 个（2026-12-28 实测）。

### MCPC-T5 裁剪守护

```bash
cargo tree --no-default-features --features lua -e features | grep -c rmcp   # 期望 0
```

并把断言加进 justfile `check-mcp`（失败即红，参照 `check-southbound-extra` 的 chronix 守卫写法）。

### MCPC-T6 门禁

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --no-default-features --features lua --all-targets -- -D warnings
cargo test -j 2 --lib
cargo test -j 2 --test mcp_protocol --test mcp_cli
python3 scripts/check_layers.py
python3 scripts/check_docs.py
```

### MCPC-T7 成本实测回写

实测默认档（含 mcp）与显式裁剪档的 release 二进制体积差、以及 rmcp 依赖编译耗时，写回 [产品形态规划](2026-12-28-product-distribution-forms.md) §4.1 并记录测量方法。

### MCPC-T8 部署面回写

- `AGENTS.md`：workspace 结构、crate 表、MCP 工具扩展点、常用命令。
- `docs/README.md`：AI 网关集成行改指 `src/mcp/`。
- `docs/ops/deploy-gateway-and-mcp.md`、`docs/ops/field-e2e-windows.md`、`field-kit/`：构建命令与 `[[plugins]]` 示例改为 `rs-iot mcp` 主形态，注明薄壳兼容。
- `warden/reasonix-rsiot/reasonix.toml`：切到 `rs-iot` + `args=["mcp"]`（本机测试环境）。

## 五、风险

| # | 风险 | 级别 | 对策 |
|---|---|---|---|
| R1 | reasonix spawn 契约漂移 | 中 | 薄壳保留旧命令；主形态 `args=["mcp"]` 双通道 |
| R2 | 裁剪档误拉 rmcp | 中 | `cargo tree` 断言 + justfile `check-mcp` |
| R3 | lint（missing_docs/debug/unreachable_pub） | 低 | 模块级 `#![expect]`（api 同款） |
| R4 | 协议测被 feature 排除不跑 | 中 | `#![cfg(feature="mcp")]` + 独立 `check-mcp` 门禁 |
| R5 | 分层成环 | 低 | mcp 不依赖 api；跑 `check_layers.py` |
| R6 | 默认 feature 体积/编译时间增长 | 低 | 实测回写；裁剪站点可关 |
| R7 | 部署侧旧路径失效 | 中 | 薄壳 + 文档同步 + 本机 warden 配置切换 |

## 六、验收

1. `crates/rsiot-mcp` 目录不存在，workspace 三 crate。
2. `cargo build -j 2 -p rs-iot` 默认含 mcp；`--no-default-features --features lua` 的 `cargo tree` 无 `rmcp`。
3. `cargo test --test mcp_protocol` 6 例全过，`list_tools` = 25。
4. `rs-iot mcp` 与 `rsiot-mcp` 均可被 stdio 客户端握手；对真实核心 `RSIOT_BASE` 调 `rsiot_read_tags` 返回数据。
5. fmt/clippy（默认与裁剪）/test/`check_layers.py`/`check_docs.py` 全绿。

## 七、B 阶段边界（本计划不做）

进程内 Streamable HTTP MCP 端点（`/api/v1/mcp`、JWT/`X-Access-Key` 复用、`CatchPanicLayer`、`[mcp]` 配置）留待 B 计划；本阶段只保证 `server.rs`/`backend.rs` 可被 B 直接复用，且 `mcp` 模块不反向依赖 API 层。

## 八、实施记录（2026-12-28）

### 8.1 结果

| 项 | 结果 | 证据 |
|---|---|---|
| 目录收敛 | `crates/rsiot-mcp` 已删除，workspace = 根 + `rsiot-gateway` + `rsiot-web` | `ls crates/`；`Cargo.toml` members |
| 子命令 | `rs-iot mcp --help` 退出 0 | `tests/mcp_cli.rs` |
| 薄壳 | `rsiot-mcp` 真实 spawn + stdio 握手暴露 25 工具 | `tests/mcp_cli.rs`（`TokioChildProcess`） |
| 协议层 | 6 例全过，`list_tools`=25 | `cargo test --test mcp_protocol` |
| 模块单测 | 43 例全过 | `cargo test --lib mcp::` |
| 全库单测 | 1032 passed / 0 failed / 9 ignored | `cargo test --lib` |
| 真实核心闭环 | `rs-iot mcp` 与薄壳均 25 工具；`rsiot_read_tags` 返回 `dev_wm1` 实时值 | `/tmp/mcp_probe.py`（stdio JSON-RPC，`RSIOT_BASE=http://127.0.0.1:20000`） |
| 裁剪 | `cargo tree --no-default-features --features lua -e normal,build` 无 `rmcp` | 门禁 `just check-mcp` |
| 分层/文档 | 27 模块 72 边无环；126 篇 md 全过 | `check_layers.py`、`check_docs.py` |

### 8.2 成本实测（默认 feature 含 mcp）

测量方法：`cargo clean -p rs-iot -p rmcp -p schemars` 后 `touch src/lib.rs`，
`/usr/bin/time -f` 计时；同一机器 `-j 2`，release（lto=thin、codegen-units=1、strip）。

| 档位 | 二进制 | 体积 | 增量编译耗时 |
|---|---|---|---|
| 默认（含 mcp） | `target/release/rs-iot` | 32,536,184 B（约 31.0 MiB） | 353.99 s |
| 裁剪（`lua,lua-http,opcua,modbus`） | `target/release/rs-iot` | 30,291,784 B（约 28.9 MiB） | 246.96 s |
| 差值 | — | **+2,244,400 B（约 +2.14 MiB，+7.4%）** | **+107.0 s（约 +43%，含 rmcp/schemars 从零编译 + 重链）** |
| 兼容薄壳 | `target/release/rsiot-mcp` | 23,122,384 B（约 22.1 MiB） | 与 `rs-iot` 同源构建（增量≈0） |

说明：耗时为“依赖已热的增量重编”，不是冷启动全量；`rs-iot` 重复构建字节级一致
（`cmp` 相同），说明构建可复现。

## 九、覆盖扩面（2026-12-28，A 后续）

**目标**：Agent 完全接管 rs-iot。A 阶段按 D5 只保持 25 工具；本节记录随后的覆盖扩面，
把“可暴露的操作/控制接口”全部工具化。

### 9.1 覆盖口径

默认构建 REST 路由 **118 条路径 / 129 个 path+method 端点**（解析 `src/api/mod.rs`）。
扩面后 MCP 触达 **98 条路径 / 109 个端点（约 84%）**；剩余 20 个端点全部是**刻意排除**：

| 排除族 | 端点 | 理由 |
|---|---|---|
| 用户/组/accesskey/secret | 17 | 账号与凭据面，暴露给 Agent 等于提权；留在人工/管理面 |
| `/events`、`/rtdatas/subscribe` | 2 | SSE 流式，不是 request-response 工具；后续可按 MCP resources/subscriptions 做 |
| `/metrics` | 1 | Prometheus 文本；`sysstatus` + `inststats` 已覆盖 Agent 所需 |

### 9.2 工具分族（92 = 45 只读 / 14 写 / 33 关键写）

| 族 | 工具数 | 说明 |
|---|---|---|
| 核心（原有） | 25 | 设备/实例/实时值/日志/报文 trace/脚本保存/模型只读/系统信息 |
| 日志/报文补充（`server.rs`） | 2 | `rsiot_get_packet_trace_logs`（`io_trace` 原始报文行）+ `rsiot_get_log_file_tail`（`log.dir` 历史日志文件尾部，早于 ring buffer 的问题） |
| 运维控制（`tools_ops.rs`） | 41 | 告警（list/ack/clear）、历史（query/stats/batch）、标签写、devreg（读写/批量/retarget/migrate）、模型（set/update/clone/delete/export/catalog/pull）、平台同步（status/apply/adopt/detach/retire）、发现队列、rtdata 摘要、insts/inststatus、外部集成（list/detail/config/action/logs/view）、purge |
| Lua（`tools_lua.rs`） | 17 | 脚本回读/版本/回滚/校验；包 capabilities/list/detail/catalog/import/pack/sync/rollback/detach/clone/remove；stdlib 清单/同步 |
| HMI 文档（`tools_hmi.rs`） | 7 | screens/themes/symbols/scenes 的 list/get/put/delete/versions/version/rollback（`resource` 参数分派；symbols 无版本史，工具层显式报错） |

### 9.3 架构变化

- **多 impl 块命名路由器**：`tool_router_core` + `tool_router_ops` + `tool_router_lua` +
  `tool_router_hmi`，在 `RsiotMcpServer::new` 合并；`call_tool` 走合并后的
  `self.tool_router`，risk 闸门仍在唯一入口。
- **`TOOL_RISKS` 单一权威源**：工具名 → risk 档全量表；未登记名字 fail-closed
  `CriticalWrite`。`tests/mcp_protocol.rs` 断言 `list_tools` 集合 == 本表，
  `server::tests::all_tools_registered_in_risk_table` 锁无重复/计数/家族覆盖。
- **`RsiotBackend::put`**：HMI 文档与集成配置写入口（此前仅 get/post/delete）。
- 共享测试支撑 `src/mcp/test_support.rs`（FakeBackend 记录 get/post/put/delete）。

### 9.4 验证（2026-12-28）

- `cargo test --lib mcp::`：56 passed（`server` 42 + `backend` 3 + ops 5 + lua 3 + hmi 3）。
- `cargo test --test mcp_protocol`：6 passed（含 list_tools == `TOOL_RISKS`）。
- `cargo test --test mcp_cli`：2 passed（子命令 + 薄壳真实 spawn，工具数取 `TOOL_RISKS.len()`）。
- 真实核心 stdio 探测：`rs-iot mcp` 与 `rsiot-mcp` 均暴露 91 工具，`rsiot_read_tags`
  返回现场值。
- 刻意排除的安全族不新增工具；risk 三档仍由 `RSIOT_MCP_DENY_CRITICAL_WRITES` 总开关兜底。
- 工具始终注册；对应 REST 端点被 feature 裁剪（如 `lua`/`lua-http` 关闭）时按 REST 原语义返回 404/501，
  与直接调 REST 一致。

### 9.5 体积增量（扩面后）

release（`-j 2`，lto=thin）：`rs-iot` **33,285,424 B**（25 工具版 32,536,184 B，
**+749,240 B ≈ +0.71 MiB / +2.3%**）；薄壳 `rsiot-mcp` 23,848,656 B（2026-12-28 审查修复后，92 工具）。

### 9.6 远程 Agent 授权与真实 Agent 测试（2026-12-28）

**远程形态**：MCP 进程跑在 Agent 侧，`RSIOT_BASE` 指远端核心（直连 `:8790` 或经
rsiot-web `https://host/api/rsiot` 前缀）。新增：

- `RSIOT_ACCESS_KEY`（`X-Access-Key`，长期凭据；与 `RSIOT_JWT` 可同时/择一）。
- `RSIOT_MCP_CONNECT_TIMEOUT_SECS`（默认 2）、`RSIOT_MCP_TIMEOUT_SECS`（默认 30）。
- `rsiot_get_packet_trace_logs`：直接按 `target=io_trace` 读原始报文行（远程诊断）。

**修复的既有缺陷**：`src/api/auth.rs` 的 `X-Access-Key` 直通只匹配
`EmbeddedValue::Simple`，而 RESP `GET` 返回 **Bulk** → accesskey 路径恒 401。
已抽 `embedded_key()` 同时接受 Simple/Bulk，并加回归测试
`api::auth::tests::embedded_key_accepts_simple_and_bulk`；临时实例实测
JWT 200 / `X-Access-Key` 200。**线上核心仍是 `2734e7f`（修复前构建），
下次按 buildinfo 全 feature 重编并 restart 后生效**；本次 Reasonix 测试用 JWT。

**Reasonix 真实 Agent 测试**（v2.60.0，本地模型 `local-ccsr/combo-v`）：

1. 本机直连（`RSIOT_BASE=http://127.0.0.1:20000` + JWT）：7 步全部真实调用成功——
   `rsiot_list_instances` → `rsiot_list_devices` → `rsiot_read_tags(dev_wm1)` →
   `rsiot_list_alarms` → `rsiot_query_history(battery,last=1)` →
   `rsiot_list_hmi_docs(screen)` → `rsiot_start_packet_trace(mb_gateway,30s)` →
   `rsiot_get_packet_trace_logs(20)` → `rsiot_stop_packet_trace`；期间一次
   `duration_secs` 传字符串被 MCP schema 拒绝，Agent 自行改正为整数后成功。
2. 远程宿主形态（`RSIOT_BASE=http://127.0.0.1:20020/api/rsiot` + JWT，模拟异地
   Agent 经 Web 宿主）：`read_tags` / `list_alarms` / `list_hmi_docs` /
   `get_packet_trace_logs` 全部返回真实数据。

### 9.7 深度审查修复（2026-12-28）

对 MCP 集成代码做深度审查（含 MCP 进程与 Reasonix 实测）后按优先级修复：

| # | 问题 | 修复 |
|---|---|---|
| H1 | `rsiot_import_lua_packages` 发 JSON `null`，REST 要求二进制 Content-Type → 恒 415 | `RsiotBackend::post_bytes` + 工具改 `package_base64`（`bundle` 选 luapkg/luabundle）；单测断言 content-type + 字节逐字一致 |
| H2 | `catalog_url` 覆盖时仍回退配置 `catalog_token` → 配置 token 可被发往任意 URL | 新增 `src/api/catalog_policy.rs::resolve_catalog_token`：仅 URL 等于配置 URL 才回退配置 token，覆盖 URL 必须显式 token；4 个入口接入 + 7 单测；`validate_catalog_url` 仅 http(s)/≤2048/无空白控制字符 |
| M1 | `RSIOT_BASE` 尾斜杠 → 全部 404 | 构造期 `trim().trim_end_matches('/')`，空基址拒绝；单测 |
| M2 | 明文凭据可能进入 Agent 会话/轨迹 | `rsiot_set_instance`/`rsiot_set_integration_config` 描述引导 `secret:<ref>`；catalog 工具描述说明 token 回退策略；文档同步 |
| M3 | 远程只能读 ring buffer，读不到历史日志文件 | 新增 `GET /api/v1/logs/file`（`log.dir` 内 `rs-iot.log*`，日期严格 `YYYY-MM-DD`，8 MiB 窗口 / 最多 2000 行）+ 工具 `rsiot_get_log_file_tail`；纯函数单测 |
| M4 | `rsiot_get_history_stats` schema 与 REST 不一致（REST 必填 start/end） | 独立 `HistoryStatsRequest`（start/end 必填） |
| L1 | `limit`/`ack`/`last` 用字符串建模 | 改 `u32`/`bool`，内部转字符串 |
| L2 | DENY 拦截文案自相矛盾 | 改为“DENY 已设置，取消或改用显式策略” |
| L3 | 非法 header 字符在首个请求 panic | 构造期校验 `RSIOT_JWT`/`RSIOT_ACCESS_KEY`，返回 `BackendError` |
| L4 | 注释/描述漂移（25 工具、未脱敏、旧读报文指引） | 全部校正（`rsiot_get_instance_config` 实际已脱敏） |
| L5 | 报文日志可能含上次 trace 残留 | 工具描述提示检查时间戳 |
| L6 | `schemars` 直接依赖未使用 | 删除 `dep:schemars` 与 Cargo 依赖 |
| L7 | 每实例重建 91 条路由 | `OnceLock` 共享路由表 |
| L10 | `catalog_url` 仅 scheme 校验 | 统一 `validate_catalog_url`（http(s)/长度/控制字符） |

未做（记录）：L8 `tools_ops.rs` 按域拆分（结构性重构，另立）；L9 `rsiot_clear_alarm` 保持
Write（与 ack 同档，告警处置属运维操作，是否提级待业务确认）。
