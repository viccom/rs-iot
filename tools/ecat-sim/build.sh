#!/usr/bin/env bash
# 构建 EtherCAT 测试工装（Lane B relay 对端 + C++ 差分主站）——rs-iot 侧脚本，
# 不改动 KickCAT 仓库。
#
# 为什么需要脚本：工装静态链接 KickCAT 的 `kickcat` + `kickcat_simulation` 两个库
# （CeCILL-C，仅测试对端，不进产品二进制），需要其头文件与 conan 依赖路径。
# 本脚本从 KickCAT 的 **既有构建树**里读出国标/链接参数，避免把机器路径写死进仓库。
#
# 用法：
#   tools/ecat-sim/build.sh                     # 自动定位 ../../Protocol-Research/KickCAT
#   产物：$OUT_DIR/rs-ecat-relay 与 $OUT_DIR/rs-ecat-master-dump
#   KICKCAT_DIR=/path/to/KickCAT tools/ecat-sim/build.sh
#   OUT_DIR=/tmp/ecat-sim-build tools/ecat-sim/build.sh
#
# 前置：KickCAT 已在本地构建过（其 scripts/configure.sh + cmake --build）。
# 研究克隆来自 zip 解包、全仓 CRLF，脚本会在 OUT_DIR 下做 LF 副本，绝不回写源仓库。
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
KICKCAT_DIR="${KICKCAT_DIR:-$REPO_ROOT/../Protocol-Research/KickCAT}"
OUT_DIR="${OUT_DIR:-/tmp/rs-iot-ecat-sim}"
SRC="$REPO_ROOT/tools/ecat-sim/ecat_relay_simulator.cc"
MASTER_SRC="$REPO_ROOT/tools/ecat-sim/ecat_master_dump.cc"

KICKCAT_DIR="$(cd "$KICKCAT_DIR" && pwd)"

# 找构建树：优先 $KICKCAT_BUILD，其次源仓库 build/，再次 /tmp 下的 LF 副本。
# 为什么会有 /tmp 副本：研究克隆来自 zip 解包，全仓 CRLF，其 scripts/*.sh 直接执行
# 会报 `pipefail: invalid option name`，因此构建必须在一份 LF 副本里做（设计 §2.1）。
find_build() {
    local cand
    for cand in "${KICKCAT_BUILD:-}" "$KICKCAT_DIR/build" /tmp/kickcat-src*/build /tmp/kickcat*/build; do
        [[ -n "$cand" && -f "$cand/lib/libkickcat.a" && -f "$cand/lib/simulation/libkickcat_simulation.a" ]] || continue
        printf '%s\n' "$cand"
        return 0
    done
    return 1
}
if ! BUILD="$(find_build)"; then
    echo "错误：找不到可用的 KickCAT 构建树（需 lib/libkickcat.a + lib/simulation/libkickcat_simulation.a）" >&2
    echo "      做法：把 KickCAT 复制成 LF 副本后按其 scripts/configure.sh + cmake --build 构建，" >&2
    echo "      再用 KICKCAT_BUILD=<该构建树>/build 或 KICKCAT_DIR=<其根目录> 重跑本脚本。" >&2
    echo "      已尝试：$KICKCAT_DIR/build、/tmp/kickcat*/build" >&2
    exit 1
fi
echo "[build] build tree : $BUILD"

# network_simulator 的编译/链接参数即本工装所需（同一套 include + 同两个库）。
# 注意：源仓库是 CRLF，这里一律 tr -d '\r' 后再解析。
FLAGS="$BUILD/simulation/CMakeFiles/network_simulator.dir/flags.make"
LINK="$BUILD/simulation/CMakeFiles/network_simulator.dir/link.txt"
if [[ ! -f "$FLAGS" || ! -f "$LINK" ]]; then
    echo "错误：找不到 KickCAT 的 $FLAGS / $LINK（构建树不完整或 target 名变了）" >&2
    exit 1
fi

INCLUDES="$(tr -d '\r' < "$FLAGS" | sed -n 's/^CXX_INCLUDES = //p')"
CXX_STANDARD="$(tr -d '\r' < "$FLAGS" | sed -n 's/^CXX_FLAGS = -O[0-9s-]* -DNDEBUG -std=\(c++[0-9]*\).*/\1/p' | head -1)"
CXX_STANDARD="${CXX_STANDARD:-c++17}"

# 链接行里的库：-l/-L 原样保留；.a 一律换成构建树里 find 到的绝对路径
# （link.txt 里的 .a 是相对 build/simulation 写的，直接用相对路径会从错误 cwd 找不到库）。
# KickCAT 从站仿真需要**两个**库：libkickcat.a（从站栈 + EmulatedESC）与
# libkickcat_simulation.a（buildSlave/SimulatedSlave/Topology）——只链前者拿不到 buildSlave()。
LIBS=""
for name in libkickcat_simulation.a libkickcat.a; do
    found="$(find "$BUILD" -name "$name" -type f -print -quit)"
    if [[ -z "$found" ]]; then
        echo "错误：构建树里找不到 $name" >&2
        exit 1
    fi
    LIBS="$LIBS $found"
done
EXTRA_LIBS="$(tr -d '\r' < "$LINK" | tr ' ' '\n' \
    | grep -E '^-l|^-L|/lib[^ ]*\.a$' \
    | grep -v 'libkickcat' \
    | tr '\n' ' ')"
LIBS="$LIBS $EXTRA_LIBS"
if [[ -z "${LIBS//[[:space:]]/}" ]]; then
    echo "错误：从 link.txt 没解析出任何库" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
# CRLF → LF 副本（KickCAT 头文件同样是 CRLF；我们的 .cc 是 LF，但 g++ 两者都吃）。
BIN="$OUT_DIR/rs-ecat-relay"
MASTER_BIN="$OUT_DIR/rs-ecat-master-dump"
CXX="${CXX:-g++}"
echo "[build] compiler   : $CXX (std=$CXX_STANDARD)"
echo "[build] kickcat    : $KICKCAT_DIR"
echo "[build] includes   : $(echo "$INCLUDES" | wc -w) 项"
echo "[build] libs       : $(echo "$LIBS" | wc -w) 项"
# shellcheck disable=SC2086
"$CXX" -std="$CXX_STANDARD" -O2 -Wall -Wextra -DNDEBUG \
    $INCLUDES \
    -o "$BIN" "$SRC" \
    $LIBS -lpthread -lrt
"$CXX" -std="$CXX_STANDARD" -O2 -Wall -Wextra -DNDEBUG \
    $INCLUDES \
    -o "$MASTER_BIN" "$MASTER_SRC" \
    $LIBS -lpthread -lrt
echo "[build] ok: $BIN"
echo "[build] ok: $MASTER_BIN"
