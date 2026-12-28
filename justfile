# rs-iot 本地质量门禁（背压优先：CI 不可达时的真实拦截层）
# 与 CI 的分工：本地门禁 = 每次改动必跑（秒~分钟级）；CI = 远端全量矩阵（依赖私库可达）。
# 历史教训（2026-10-27 审查 P1）：`.github/workflows/ci.yml` 的全部 Rust job 依赖
# `viccom/lux`，该库在 GitHub 上匿名 404 → CI 从未跑通，`-D warnings`/矩阵守护全是
# 纸面承诺。本文件让门禁在本机真实生效。

set shell := ["bash", "-c"]

# 默认：全套本地门禁（约 3~6 分钟）
default:
    @just check

# 全套：格式 + 文档 + 分层 + lint 三档（含 workspace）+ 单测 + s7/eip、四协议、101/PMU、S7 PPI 显式档
[group('quality')]
check: fmt docs layers lint test check-mcp check-s7-eip check-protocols check-southbound-extra check-s7ppi check-dlt645 check-ecat
    @echo "✅ rs-iot 本地门禁全过"

# 全 workspace 门禁（含 crates/rsiot-gateway 与 crates/rsiot-web）
[group('quality')]
check-ws:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace --lib

[group('quality')]
fmt:
    cargo fmt --all --check

# 发布前冒烟：构建示例 luapkg → 本地 rs-iot import?dry_run=true（需 RSIOT_TOKEN）
[group('quality')]
lua-pkg-smoke:
    bash tools/lua-pkg-smoke.sh

# 文档宪法：状态块/实施块/索引/链接（documentation.md §8）
[group('quality')]
docs:
    python3 scripts/check_docs.py

# 分层依赖门禁：生产段模块图必须无环 + 禁止越层引用（2026-11-01 耦合审查）
[group('quality')]
layers:
    python3 scripts/check_layers.py

# lint 双档：默认裁剪面（现场形态）+ 全开。history 档依赖同级
# ../chronix-fork；缺失时跳过并显式提示（不是静默通过）。
[group('quality')]
lint:
    @echo "── clippy 默认档（default = lua,lua-http,opcua,modbus）──"
    cargo clippy --all-targets -- -D warnings
    @echo "── clippy 子 crate（--workspace）──"
    cargo clippy --workspace --all-targets -- -D warnings
    @echo "── clippy 最小裁剪档（--no-default-features --features lua）──"
    cargo clippy --no-default-features --features lua --all-targets -- -D warnings
    @echo "── clippy all-features（history 依赖 ../chronix-fork）──"
    @if [[ ! -f ../chronix-fork/crates/chronix/Cargo.toml ]]; then \
        echo "⚠️  ../chronix-fork 不存在—— history 档不可编译，跳过 all-features"; \
    else \
        cargo clippy --all-features --all-targets -- -D warnings; \
    fi

# MCP 并入核心（feature `mcp`，2026-12-28）：模块单测 + 协议层/子命令冒烟 +
# 裁剪档断言（--no-default-features --features lua 不得带入 rmcp；fail-closed：
# cargo tree 失败或输出为空均判红）。
[group('quality')]
check-mcp:
    cargo test -j 2 --lib mcp::
    cargo test -j 2 --test mcp_protocol --test mcp_cli
    @tree="$$(cargo tree --no-default-features --features lua -e normal,build)" && \
        test -n "$$tree" && ! printf '%s\n' "$$tree" | grep -q rmcp

# 单测 + e2e（默认 feature 面；history 档由 lint 的 all-features 覆盖）
[group('quality')]
test:
    cargo test --lib
    # e2e 目标串行（部分用例依赖进程级 OnceLock 单例，跨文件并行会互相污染）
    cargo test --tests --no-default-features --features lua -- --test-threads=4

# 插件级容量压测（真实 dataSim/luaClient，隔离实例；先 cargo build --release -j 2）
# 口径/场景矩阵/踩坑见 scripts/capacity-bench/README.md
[group('quality')]
bench-capacity-smoke:
    python3 scripts/capacity-bench/bench.py smoke

[group('quality')]
bench-capacity:
    python3 scripts/capacity-bench/bench.py run --group core

# s7/eip 显式启用档（非默认 feature，ADR default-compile-surface 要求有门禁）
[group('quality')]
check-s7-eip:
    cargo test --features "s7,eip" --test s7_e2e --test eip_client_e2e --test feature_gate_e2e

# 四协议插件显式启用档（iec104/melsec/dlms/fins；不含 history/chronix）
# simulator e2e 在 SIMULATOR_BIN 可用时真跑，否则各用例显式 SKIP。
[group('quality')]
check-protocols:
    cargo test --no-default-features --features "lua,proto-extra"

# IEC 60870-5-101 + PMU 显式启用档（独立 feature；不含 history/chronix）。
# e2e 对 ../simulator 真进程：101 需要 socat PTY（缺失时用例 SKIP），PMU 用回环 TCP；
# 对端二进制必须由 simulator 当前 HEAD 构建（T0a 守卫会对过期二进制判红）。
# 101 的 e2e 串行执行：每用例自建 PTY 对，避免内核回收的 PTY 号被并发复用。
[group('quality')]
check-southbound-extra:
    cargo check -j 2 --no-default-features --features "lua,iec101"
    cargo check -j 2 --no-default-features --features "lua,pmu"
    # 裁剪档守卫必须 fail-closed：`cargo tree` 无 -j 参数（此前 `-j 2` 报错、
    # 命令替换输出空 → grep -c 恒 0 → 守卫静默通过）。cargo tree 失败或
    # 输出为空均判红；只有成功且输出不含 chronix 才通过。
    @tree="$$(cargo tree --no-default-features --features 'lua,iec101' -e features)" && \
        test -n "$$tree" && ! printf '%s\n' "$$tree" | grep -q chronix
    @tree="$$(cargo tree --no-default-features --features 'lua,pmu' -e features)" && \
        test -n "$$tree" && ! printf '%s\n' "$$tree" | grep -q chronix
    cargo test -j 2 --no-default-features --features "lua,iec101,pmu" --lib
    cargo test -j 2 --no-default-features --features "lua,iec101" --test iec101_client_sim_e2e -- --test-threads=1
    cargo test -j 2 --no-default-features --features "lua,pmu" --test pmu_client_sim_e2e -- --test-threads=1
    cargo test -j 2 --no-default-features --features "lua,iec101,pmu" --test plugin_nonblocking_probe

# S7-200 PPI 独立插件（feature s7ppi；不含 history/chronix）。
# 进程内 mock e2e 默认跑；对 simulator-v2 真从站的插件级互通见 tests/s7ppi_sim_e2e.rs
# （需 ../simulator-v2 带 s7-ppi feature 构建；夹具缺失时按夹具规则 SKIP）。
[group('quality')]
check-s7ppi:
    cargo test -j 2 --no-default-features --features "lua,s7ppi" --lib s7ppi_client
    cargo test -j 2 --no-default-features --features "lua,s7ppi" --test s7ppi_e2e -- --test-threads=1
    cargo test -j 2 --no-default-features --features "lua,s7ppi" --test plugin_nonblocking_probe

# DL/T 645-2007 电能表插件（feature dlt645；不含 history/chronix）。
# 默认对进程内手写 TCP/PTY 从站跑通读多 DI、写回读、只读拒写、密码异常与坏 CRC 重连；
# 跨仓真对端见 tests/dlt645_sim_e2e.rs（需带 dlt645 feature 的 simulator-v2
# 二进制；缺失按 skip_or_fail 规则 SKIP，RS_IOT_REQUIRE_TEST_FIXTURE=1 时判红）。
[group('quality')]
check-dlt645:
    cargo test -j 2 --no-default-features --features "lua,dlt645" --lib dlt645_client
    cargo test -j 2 --no-default-features --features "lua,dlt645" --test dlt645_e2e -- --test-threads=1
    cargo test -j 2 --no-default-features --features "lua,dlt645" --test plugin_nonblocking_probe

# 跨仓真对端：simulator-v2 的 protocol: dlt645 从站。先
# `cd ../simulator-v2 && cargo build -j 2 --features dlt645`。缺二进制/feature 时
# 打印 SKIP 并通过；严格模式必须真跑。
[group('quality')]
check-dlt645-sim:
    cargo test -j 2 --no-default-features --features "lua,dlt645" --test dlt645_sim_e2e -- --test-threads=1

# 跨仓真对端：simulator-v2 的 Modbus TCP 从站（多 unit + FC01/02/03/04 + 写回读）。
# 先 `cd ../simulator-v2 && cargo build -j 2 --features "modbus,rest,lua"`。
# 严格模式：夹具缺失/feature 未编入时判红，不允许静默 SKIP。
[group('quality')]
check-modbus-sim2:
    RS_IOT_REQUIRE_TEST_FIXTURE=1 cargo test -j 2 --test modbus_client_sim2_e2e -- --test-threads=1

# 跨仓真对端：simulator-v2 的 IEC104 从站（GI/自发 + 写回执/模型效果 + SBO + 重连）。
# 先 `cd ../simulator-v2 && cargo build -j 2 --features "iec104,rest,lua"`。
[group('quality')]
check-iec104-sim2:
    RS_IOT_REQUIRE_TEST_FIXTURE=1 cargo test -j 2 --no-default-features --features "lua,iec104" --test iec104_client_sim2_e2e -- --test-threads=1

# EtherCAT 显式启用档（Linux-only，独立 feature，不进 proto-extra）。
# 三档都过真跑门禁：夹具缺失时用例走 `return`，libtest 视同通过（日志照样
# `test result: ok`）。门禁设 RS_IOT_REQUIRE_TEST_FIXTURE=1 让它就地 panic，
# 并核对「实跑数 == --list 声明数」。切勿改成 --nocapture 抓日志（设计 §16）。
# 背景见 docs/designs/2026-12-13-ethercat-integration-design.md §15/§16。
# 判据与 CI 的 ethercat job 共用 scripts/ecat-assert-real-run.sh，避免两边漂移：
# KickCAT 工装缺失时真红，而不是静默假绿。
[group('quality')]
check-ecat:
    bash scripts/ecat-assert-real-run.sh ecat-lib -j 2 --no-default-features --features "lua,ethercat" --lib -- ethercat_client
    bash scripts/ecat-assert-real-run.sh lane-b-e2e -j 2 --no-default-features --features "lua,ethercat" --test ecat_client_relay_e2e -- --test-threads=1
    bash scripts/ecat-assert-real-run.sh kickcat-diff -j 2 --no-default-features --features "lua,ethercat" --test ecat_kickcat_diff

# ── Chronix 历史引擎可复现测试（脚本与轻量 POC 在 scripts/history-bench/）──────
# 首次运行会编译 release 测试/POC；结果默认写到 $HOME/rsiot-history-bench-runs。

[group('history')]
history-check-env:
    bash scripts/history-bench/check-env.sh

[group('history')]
history-quick:
    bash scripts/history-bench/run-quick.sh

[group('history')]
history-canonical:
    bash scripts/history-bench/run-canonical.sh

[group('history')]
history-soak-a:
    bash scripts/history-bench/run-profile-a.sh

[group('history')]
history-soak-b:
    bash scripts/history-bench/run-profile-b.sh

[group('history')]
history-crash-replay:
    bash scripts/history-bench/run-crash-replay.sh

[group('history')]
history-poc-p0:
    bash scripts/history-bench/run-poc-p0.sh

# ── 编译缓存维护（2026-11-01 实测 target/debug 积到 132G：换 feature 组合会累积
#    新 deps，旧产物 cargo 永不回收；全盘 81% 用量就是这么来的）─────────────────

# 硬清：删 target/debug（可重建，下次 cargo test 冷构建约 3~5 分钟）。
# 保留 target/release——dev 栈（warden dev-rs-iot/dev-gateway）正从它运行。
# 注意：simulator 的 release 因 IEC104 依赖仓缺失不可重编，本配方绝不动本仓之外的 target。
[group('maintenance')]
clean-cache:
    @echo "删除 target/debug（下次 cargo test 冷构建约 3~5 分钟）..."
    @rm -rf target/debug
    @du -sh target 2>/dev/null || echo "target/ 已不存在"
    @df -h / | tail -1

# 温和清：只删 N 天未访问的陈旧产物（保留近期热缓存；需 cargo-sweep，
# 安装：cargo binstall cargo-sweep）。建议季度跑一次，替代 clean-cache 的大轰炸。
[group('maintenance')]
sweep days="30":
    cargo sweep --time {{days}}
