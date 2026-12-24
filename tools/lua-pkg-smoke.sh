#!/usr/bin/env bash
# 发布前冒烟门禁：构建示例包 → 对本地 rs-iot 做 import?dry_run=true（完整归档/清单/能力校验，不落盘）。
#
# 用法：
#   RSIOT_TOKEN=<JWT> tools/lua-pkg-smoke.sh [pkg.luapkg ...]
# 环境变量：
#   RSIOT_BASE  默认 http://127.0.0.1:20000
#   RSIOT_TOKEN 必填（POST /api/v1/user/login 获取）
set -euo pipefail
cd "$(dirname "$0")/.."

base="${RSIOT_BASE:-http://127.0.0.1:20000}"
if [[ -z "${RSIOT_TOKEN:-}" ]]; then
  echo "RSIOT_TOKEN 未设置：先登录 POST /api/v1/user/login 取 token" >&2
  exit 2
fi

files=("$@")
if [[ ${#files[@]} -eq 0 ]]; then
  mapfile -t files < <(python3 examples/build-luapkg.py)
fi
if [[ ${#files[@]} -eq 0 ]]; then
  echo "没有可校验的 .luapkg（先运行 examples/build-luapkg.py）" >&2
  exit 2
fi

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT
fail=0
for f in "${files[@]}"; do
  code="$(curl -s -m 20 -o "$tmp" -w '%{http_code}' -X POST \
    -H "Authorization: Bearer $RSIOT_TOKEN" \
    -H 'Content-Type: application/vnd.iot.luapkg' \
    --data-binary @"$f" \
    "$base/api/v1/lua/packages/import?dry_run=true")"
  if [[ "$code" == "200" ]]; then
    echo "OK   $f"
  else
    echo "FAIL $f (HTTP $code): $(cat "$tmp")" >&2
    fail=1
  fi
done
exit "$fail"
