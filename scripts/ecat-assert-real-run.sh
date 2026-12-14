#!/usr/bin/env bash
# EtherCAT 真跑门禁：断言一次 `cargo test` 真的跑了「编译进二进制的全部用例」，
# 而不是夹具缺失时静默 SKIP 出来的假绿。
#
# 为什么必须有这条（2026-12-14 两轮 CI 实测）：夹具/工装不可用时，用例走的是
#   eprintln!("SKIP: ...") ; return
# ——libtest 视其为**通过**，日志照样是 `test result: ok. N passed; 0 failed`，
# 作业一片绿而一条都没测。更糟的是不加 `--nocapture` 时连那行 SKIP 都不会出现在
# 日志里（实测：用例 ok、日志 grep 不到 SKIP），所以门禁必须自己追加该参数。
#
# 用法：
#   bash scripts/ecat-assert-real-run.sh <标签> <cargo test 参数…> [-- <libtest 参数…>]
# 例：
#   bash scripts/ecat-assert-real-run.sh lane-b-e2e \
#       --no-default-features --features lua,ethercat \
#       --test ecat_client_relay_e2e -- --test-threads=1
#
# 与 CI 的 ethercat job、justfile 的 check-ecat 共用同一判据，避免两边漂移。
set -euo pipefail

if [[ $# -lt 2 ]]; then
    echo "用法: $0 <标签> <cargo test 参数…> [-- <libtest 参数…>]" >&2
    exit 2
fi

label="$1"
shift

# 拆 cargo 参数与 libtest 参数（以第一个独立的 `--` 为界）。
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
    echo "[$label]   期望: 声明数=$2 实际通过=$3 SKIP 行=$4" >&2
    exit 1
}

# 1) 编译期声明数：`--list` 列出的是真正编译进二进制的用例。
#    实跑数少于它 ⇒ 有用例被 TESTNAME 过滤掉 / 被 cfg 掉，正是要抓的情形。
#    --list 必须带上调用方的 libtest 参数：否则像 `--lib -- ethercat_client`
#    这种带过滤器的用法会把整包 763 例当成声明数，正向被误判成红（本机实测）。
declared="$(
    cargo test "${cargo_args[@]}" -- "${libtest_args[@]}" --list 2>/dev/null |
        sed -n 's/: test$//p' |
        grep -c . || true
)"
[[ -n "$declared" && "$declared" -gt 0 ]] || fail "无法取得 --list 声明数" "?" 0 0

# 2) 实跑：沿用调用方的 libtest 参数并强制 --nocapture（否则 SKIP 不可见）。
#    先落盘再判读：cargo 失败时也要把原始输出交给人看，不能只留一行结论。
out_file="$(mktemp "${TMPDIR:-/tmp}/ecat-gate-${label}-XXXXXX.log")"
trap 'rm -f "$out_file"' EXIT
status=0
cargo test "${cargo_args[@]}" -- "${libtest_args[@]}" --nocapture >"$out_file" 2>&1 || status=$?
cat "$out_file"
[[ $status -eq 0 ]] || fail "cargo test 退出码 $status（见上方原始输出）" "$declared" "?" "?"

passed="$(
    sed -n 's/^test result: ok\. \([0-9]\{1,\}\) passed;.*/\1/p' "$out_file" |
        awk '{ sum += $1 } END { print sum + 0 }'
)"
skips="$(grep -c 'SKIP:' "$out_file" || true)"

# 3) 判据：零 SKIP，且通过数正好等于声明数。
[[ "$skips" -eq 0 ]] || fail "出现 $skips 行 SKIP（夹具未生效 = 假绿）" "$declared" "$passed" "$skips"
[[ "$passed" -eq "$declared" ]] || fail "通过数 != 声明数（有用例没跑）" "$declared" "$passed" "$skips"

echo "[$label] 真跑门禁通过: $passed/$declared 用例，0 SKIP"
