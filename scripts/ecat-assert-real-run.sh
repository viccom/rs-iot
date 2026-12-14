#!/usr/bin/env bash
# EtherCAT 真跑门禁：断言一次 cargo test 真的跑了「编译进二进制的全部用例」。
#
# 两道判据，缺一不可：
#   1) 严格模式：设 RS_IOT_REQUIRE_TEST_FIXTURE=1，让夹具/工装缺失在进程内 panic
#      （见 tests/common/mod.rs 的 skip_or_fail）。libtest 把用例里的 return 记成
#      通过，夹具缺失时整套会「绿而没测」——必须让它红。
#   2) 数量核对：实跑通过数 == cargo test … -- <同一组 libtest 参数> --list 的声明数。
#      这条抓的是「用例被 cfg 掉 / 被 TESTNAME 误过滤 / 目标名写错」，严格模式管不到。
#
# 为什么不用 --nocapture + grep SKIP（第一版做法，已回退）：抓日志必须开 --nocapture,
# 而它把用例的 eprintln 全灌进 stdout。GitHub runner 上同一命令实测：
#   不加 --nocapture：32 passed / 197.84s
#   加了 --nocapture： 8 passed / 390.74s
# 输出管道拖慢整套，把依赖 wait_any(12~15s) 固定窗口的用例集体拖红。本机 stdout
# 重定向到文件零代价，所以这坑本地复现不了——判据因此在进程内与计数两处成立，
# 完全不碰日志捕获。
#
# 用法：
#   bash scripts/ecat-assert-real-run.sh <标签> <cargo test 参数> [-- <libtest 参数>]
# 例：
#   bash scripts/ecat-assert-real-run.sh lane-b-e2e -j 2 --no-default-features \
#       --features lua,ethercat --test ecat_client_relay_e2e -- --test-threads=1
#
# 与 CI 的 ethercat job、justfile 的 check-ecat 共用同一脚本，判据不两边各写一份。
set -euo pipefail

if [[ $# -lt 2 ]]; then
    echo "用法: $0 <标签> <cargo test 参数> [-- <libtest 参数>]" >&2
    exit 2
fi

label="$1"
shift

# 拆 cargo 参数与 libtest 参数（以第一个独立的 -- 为界）。
cargo_args=()
libtest_args=()
past_dash=0
for arg in "$@"; do
    if [[ $past_dash -eq 0 && "$arg" == "--" ]]; then
        past_dash=1
        continue
    fi
    if [[ $past_dash -eq 0 ]]; then
        cargo_args+=("$arg")
    else
        libtest_args+=("$arg")
    fi
done

fail() {
    echo "[$label] 真跑门禁失败: $1" >&2
    echo "[$label]   声明数=$2 实跑通过=$3" >&2
    exit 1
}

# 1) 编译期声明数：--list 列出的是真正编译进二进制的用例。
#    --list 必须带上与实跑同一组 libtest 参数：否则像 --lib -- ethercat_client
#    这种带过滤器的用法会把整包 763 例当成声明数，正向被误判成红（本机实测踩过）。
list_err="$(mktemp "${TMPDIR:-/tmp}/ecat-listerr-XXXXXXXX.log")"
if ! list_out="$(cargo test "${cargo_args[@]}" -- "${libtest_args[@]}" --list 2>"$list_err")"; then
    echo "[$label] pwd=$(pwd) cargo=$(cargo --version 2>&1)" >&2
    echo "[$label] toolchain=$(rustup show active-toolchain 2>&1 || true)" >&2
    echo "[$label] --- cargo stderr ---" >&2
    sed -n '1,60p' "$list_err" >&2
    echo "[$label] --- cargo stdout (head) ---" >&2
    printf '%s\n' "$list_out" | sed -n '1,20p' >&2
    df -h . >&2 || true
    rm -f "$list_err"
    fail "--list 无法执行（现场见上）" "?" "?"
fi
rm -f "$list_err"
declared="$(printf '%s\n' "$list_out" | sed -n 's/: test$//p' | grep -c . || true)"
if [[ -z "$declared" || "$declared" -le 0 ]]; then
    echo "[$label] 生效工具链: $(rustup show active-toolchain 2>&1 || true)" >&2
    fail "--list 零结果（用例被 cfg 掉或参数不匹配）" "0" "?"
fi

# 2) 严格模式：夹具缺失 = 用例内 panic = cargo 非零退出（在第 3 步判红）。
export RS_IOT_REQUIRE_TEST_FIXTURE=1

# 3) 实跑。先落盘再判读：cargo 失败时也要把原始输出交给人看，不能只留一行结论。
out_file="$(mktemp "${TMPDIR:-/tmp}/ecat-gate-XXXXXXXX.log")"
trap 'rm -f "$out_file"' EXIT
status=0
cargo test "${cargo_args[@]}" -- "${libtest_args[@]}" >"$out_file" 2>&1 || status=$?
cat "$out_file"
if [[ $status -ne 0 ]]; then
    fail "cargo test 退出码 $status（夹具缺失会在这里红 = 严格模式生效）" "$declared" "?"
fi

# 4) 判据：通过数必须**恰好等于**声明数（少一个就是有用例没跑）。
#    字段：test(1) result:(2) ok.(3) <count>(4) passed;(5)
passed="$(awk '/^test result: ok/ { sum += $4 } END { print sum + 0 }' "$out_file")"
if [[ "$passed" -ne "$declared" ]]; then
    fail "通过数 != 声明数（有用例没跑）" "$declared" "$passed"
fi

echo "[$label] 真跑门禁通过: $passed/$declared 用例（严格模式已开启）"
