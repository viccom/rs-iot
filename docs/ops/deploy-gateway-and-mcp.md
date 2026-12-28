# 部署指南：rsiot-gateway + rsiot-mcp + reasonix

> **状态**：implemented（注意：写于 2026-08-12，gateway 仍为单 crate（`crates/rsiot-gateway`），未见 gateway-core 拆分更新）
> **形态演进注记（2026-12-28）**：gateway 已功能冻结、规划最终下线；rsiot-mcp **已并入核心 A 阶段**（`rs-iot mcp` 子命令 + `rsiot-mcp` 兼容薄壳，见 [实施计划](../designs/2026-12-28-rsiot-mcp-core-merge-plan.md)）。部署主形态已改为 `rs-iot` + `args = ["mcp"]`，旧 `rsiot-mcp` 命令仍兼容。在过渡完成前本文其余步骤仍是现行部署权威（gateway 在线运行中），下线时回写归档。
> v3 AI Agent 集成的现场部署。三件套：rsiot-mcp（MCP server 子进程）+ rsiot-gateway（API Gateway）+ reasonix serve（AI agent）。
> 前置：rs-iot 主程序已部署运行（:8790）。设计见 `../designs/2026-08-11-ai-agent-integration-v3-design.md` + `../decisions/2026-08-12-gateway-tech-selection.md`。
> **版本兼容**：本文 §三.1 按 reasonix **v1.25.3** 基线原样保留；**v2.35.0** 起行为有变（[serve] token 失效 / MCP 审批门 / --config 移除），差异与对策见 §三.2 与权威文档 [reasonix-version-compat.md](reasonix-version-compat.md)。本机 reasonix 已到 **v2.58.1**：§三.2 三条对策经代码核对仍成立；另 `-dir` flag 可显式指定项目根（v2.43.0 起已有，相对本文基线 v2.35.0 是新增）、v2.58.0 移除了一批任务/配置键（rs-iot 模板未用到）；v2.58.1 下未复跑端到端，详见兼容文档 §四。

## 一、二进制构建

```bash
# 在 rs-iot 仓库根（workspace 根）
cargo build -j 2 --release -p rs-iot -p rsiot-gateway
# 产物：target/release/rs-iot（含 `mcp` 子命令与 `rsiot-mcp` 兼容薄壳）+ target/release/rsiot-gateway
```

拷贝到现场运行目录（与 rs-iot 二进制同目录）：
- `rs-iot`（主程序；reasonix 以 `rs-iot mcp` 子命令 spawn，**2026-12-28 起的部署主形态**）
- `rsiot-mcp`（兼容薄壳，等价 `rs-iot mcp`；仅旧配置过渡用，可不再分发）
- `rsiot-gateway`（OS 服务常驻）
- `rs-iot`（主程序）

## 二、rsiot-gateway 配置 + OS 服务化

### gateway.toml（放运行目录，与 rs-iot config.toml 同级）

```toml
listen      = "0.0.0.0:8080"
rsiot_base  = "http://127.0.0.1:8790"   # rs-iot 主程序
serve_base  = "http://127.0.0.1:8787"   # reasonix serve（下一节起）
jwt_secret  = "<与 rs-iot config.toml 顶层 jwt_secret 同值>"
serve_token = "<reasonix serve --auth token，见下节>"
```

> **jwt_secret 必须与 rs-iot 同值**（层1 复用 JWT，gateway 颁的 token 直通 rs-iot，见选型报告 §四层1）。

可选：`hmi_dist = "/opt/rs-iot/hmi-dist"`（agent-hmi Web HMI 前端静态产物目录，W2 集成）。
配置后 gateway 在 `/hmi` 前缀**运行时文件系统** serve 该目录（tower-http ServeDir，非 rust-embed
——agent-hmi dist 与 gateway 二进制独立部署演进，更新 HMI 不需重编 gateway）；未命中的无扩展名
路径回 `index.html`（SPA fallback），带扩展名未命中 404。未配置则不挂 `/hmi`。`/hmi` 非
`/api/` 前缀，免 JWT（同主前端，登录页要先加载）。agent-hmi 的画面/主题数据经
`/api/rsiot/api/v1/screens|themes` 反代到 rs-iot（rest-api.md §4.19）。

可选 `[reasonix]` 段：`home_dir`（REASONIX_HOME，供应商管理用）、`warden_url` + `service_name`
（改配置后重启 reasonix）、`workspace_dir`（附件/工作区浏览沙箱，须与 reasonix 工作区一致）、
`tool_hint`（缺省 `true`：`POST /api/agent/submit` 的 input 前缀注入 rsiot 工具提示；注入文本会
进入会话标题/历史气泡，工作区 AGENTS.md 已承担工具面指引时可设 `false` 关闭）。

### Windows Service

```powershell
sc create rsiot-gateway binPath= "C:\path\to\rsiot-gateway.exe C:\path\to\gateway.toml" start= auto
sc description rsiot-gateway "rs-iot AI Agent API Gateway"
sc start rsiot-gateway
```

### Linux systemd（/etc/systemd/system/rsiot-gateway.service）

```ini
[Unit]
Description=rs-iot AI Agent API Gateway
After=network.target rs-iot.service

[Service]
ExecStart=/opt/rs-iot/rsiot-gateway /opt/rs-iot/gateway.toml
Restart=on-failure
User=rsiot

[Install]
WantedBy=multi-user.target
```

```bash
systemctl daemon-reload && systemctl enable --now rsiot-gateway
```

## 三、reasonix serve 配置 + OS 服务化

### 3.1 reasonix.toml（v1.25.3 基线，原文保留）

> 按文档记载的测试版本 v1.25.3 编写；存量现场沿用本节无需改动。

```toml
default_model = "deepseek"          # 或本地 Ollama provider（数据不出厂）

[serve]
addr       = "127.0.0.1:8787"       # gateway 反代目标（同机 loopback）
auth_mode  = "token"
token      = "<生成的高熵 token，与 gateway.toml serve_token 同值>"

[[providers]]
name     = "deepseek"
kind     = "openai"
base_url = "https://api.deepseek.com"
models   = ["deepseek-v4-flash"]
api_key_env = "DEEPSEEK_API_KEY"

# MCP：让 agent 调网关工具（read_tags/send_command/save_script...）
# 主形态（2026-12-28 起）：复用核心二进制 `rs-iot mcp`，单分发物。
[[plugins]]
name    = "rsiot"
command = "<运行目录>/rs-iot"
args    = ["mcp"]
env     = { RSIOT_BASE = "http://127.0.0.1:8790", RSIOT_JWT = "<预签发 JWT>" }
# 旧配置兼容：`command = "<运行目录>/rsiot-mcp"` 仍可用（薄壳等价）。

[sandbox]
workspace_root = "<运行目录>"
allow_write    = ["<运行目录>/scripts"]   # 仅脚本可写
forbid_read    = ["<运行目录>/data"]      # 隔离 lux 数据
bash           = "off"                    # Windows 无 OS 级 bash 沙箱
network        = true                     # 允许连模型 API
```

> **RSIOT_JWT**：rs-iot 主进程签发一次（登录后取 token），写入此处。MCP 子进程用它调 rs-iot REST（层2 Authorization）。

### 3.3 远程 Agent（MCP 与核心不同机）

Agent 通常不在 rs-iot 同一台机器：MCP 进程跑在 Agent 侧，经 `RSIOT_BASE` 连远端核心。

- **基址**：直连核心 `http://<host>:8790`，或经 rsiot-web `https://<host>/api/rsiot`
  （工具路径 `/api/v1/...` 会拼成 `/api/rsiot/api/v1/...`，由 rsiot-web 反代）。
- **授权**：优先 `RSIOT_ACCESS_KEY`（lux accesskey，长期有效）；或 `RSIOT_JWT`
  （会过期，需轮换）。两者可同时设置，REST 侧先认 `X-Access-Key`。
- **超时**：`RSIOT_MCP_CONNECT_TIMEOUT_SECS`（默认 2）、`RSIOT_MCP_TIMEOUT_SECS`
  （默认 30）；跨公网或大历史查询按需调大。
- **日志/报文**：`rsiot_get_recent_logs`（ring buffer）、`rsiot_get_packet_trace_logs`（先用
  `rsiot_start_packet_trace` 激活，再读 `io_trace` 原始行）、`rsiot_get_log_file_tail`
  （`log.dir` 历史日志文件尾部，日期 `YYYY-MM-DD`）——远程诊断的读口。
- **凭据**：实例密码/集成 secrets 优先写 `secret:<ref>`（避免明文进入 Agent 会话）；
  catalog token 仅在 URL 等于配置 URL 时回退配置值，覆盖 URL 必须显式 token。
- **凭据边界**：accesskey/JWT 等同管理凭据，只放 Agent 侧环境变量或密钥管理，
  不入仓库、不进日志；`users`/`user/*`/`accesskey/set`/`secret/*` **不暴露为 MCP 工具**。
- **核心版本**：`X-Access-Key` 直通在 2026-12-28 修复了 RESP `Bulk` 误判（此前恒 401，
  见 [MCPC §9.6](../designs/2026-12-28-rsiot-mcp-core-merge-plan.md)）；旧核心需按 buildinfo
  全 feature 重编并 restart 后才能用 accesskey，过渡期可用 JWT。

### 3.2 v2.35.0+ 差异（2026-10-11 实测；v2.58.1 代码核对仍成立，模板见 `field-kit/config/reasonix-v2.35.toml.template`）

相对 §3.1 的四点变更（细节与证据见 [reasonix-version-compat.md](reasonix-version-compat.md) §三）：

1. **token 走 flag 不走项目配置**：项目级 `[serve].token` 不生效。启动显式传 `-token "<高熵token>"`（或 `-token-file`），gateway.toml `serve_token` 与之同值——契约恢复为"部署者掌控 token"。
2. **启动后先批准 MCP**：`reasonix mcp enable rsiot`（在运行目录执行，幂等；批准持久化，之后重启免重复）。未批准时 agent 的 rsiot 工具全部 off（SSE 收 `project_mcp_awaiting_approval` 通知）。
3. **`--config` 参数已移除**：OS 服务 unit 用 `WorkingDirectory=` 指到运行目录（项目 reasonix.toml 所在），去掉 `--config`。
4. **监听地址只用 `-addr`**：`[serve].addr` 不是配置键（§3.1 中该行仅 v1.25.3 语义）。

systemd 示例（v2.35.0；v2.58.1 仍适用）：

```ini
[Service]
WorkingDirectory=/opt/rs-iot
ExecStart=/opt/rs-iot/reasonix serve -addr 127.0.0.1:8787 -token-file /opt/rs-iot/serve-token.txt
```

`-dir <项目根>` flag（v2.43.0 起已有，相对 v2.35.0 基线是新增；项目根可显式指定，不必依赖进程 cwd），故也可写成：

```ini
[Service]
ExecStart=/opt/rs-iot/reasonix serve -dir /opt/rs-iot -addr 127.0.0.1:8787 -token-file /opt/rs-iot/serve-token.txt
```

两种写法择一，均需保证项目 `reasonix.toml` 在所指目录下可被发现。

部署后验证除 §四 外加一步：`curl -H "Cookie: reasonix_token=<token>" http://127.0.0.1:8787/status` 返回 JSON（401 = token 未对齐，回查 §三.2 第 1 条）。

### reasonix serve OS 服务化（v1.25.3 基线，原文保留）

Windows Service（同 gateway 模式，`sc create reasonix ...`）或 systemd unit（`ExecStart=/opt/rs-iot/reasonix serve --config /opt/rs-iot/reasonix.toml`；**注意**：`--config` 仅 v1.x 有效，v2.35.0 按 §3.2 第 3 条改写）。

## 四、验证（部署后）

```bash
# 1. gateway health（免 JWT，PUBLIC_PATHS）
curl http://localhost:8080/api/gw/health
# {"rsiot":"online","serve":"online","mcp":"unknown"}

# 2. 前端经 gateway 访 rs-iot（带 JWT）
curl -H "Authorization: Bearer <jwt>" http://localhost:8080/api/rsiot/api/v1/sysstatus

# 3. agent 经 MCP 调网关（在 reasonix 对话里）
#    "列出所有设备" → reasonix 调 rsiot_list_devices → rsiot-mcp → rs-iot /devices
```

## 五、安全边界（对标 plan-ai-agent-integration-v3.md §六）

| 风险 | 对策 |
|---|---|
| gateway 是新单点 | OS 服务化 + `Restart=on-failure`；逻辑 < 500 行易可靠 |
| serve token 泄露 | serve bind loopback（同机）+ `--auth token`；gateway 反代注入，前端不感知 |
| jwt_secret 不同步 | gateway.toml 与 rs-iot config.toml 共享同值（部署时 cp/符号链接）|
| AI 写脚本越权 | rsiot-mcp `save_lua_script` → rs-iot `/lua/script/save` 路径白名单（`[A-Za-z0-9_-]`）|
| AI 读凭据 | `get_config` 返脱敏配置（jwt_secret/mqtt 凭据遮蔽）；reasonix `[sandbox] forbid_read` 隔离 data |
