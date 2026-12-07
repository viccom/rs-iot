#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
bin=./target/release/chronix-poc
mkdir -p out

echo "== gates 4-8 =="
"$bin" gates-fast --dir out/gates

echo "== gate 9 (scaled retention) =="
"$bin" retention --dir out/retention

echo "== gate 3 (kill -9) =="
"$bin" crash-verify --dir out/crash --ack-file out/crash.ack --kill-after-secs 8

echo "== gate 1 (30 min, 100k/s) =="
"$bin" write-bench \
  --dir out/write-gate1 \
  --series 100001 \
  --rate 100000 \
  --duration-secs 1800 \
  --writers 4 \
  --batch-size 5000 \
  --memory-limit-mb 4096 \
  --wal-size-mb 1024 \
  --clean --gate1 \
  --csv out/write-gate1.csv \
  --meta out/write-meta.json

echo "== gate 2 (200 QPS) =="
"$bin" read-bench \
  --dir out/write-gate1 \
  --qps 200 \
  --duration-secs 60 \
  --concurrency 16 \
  --meta out/write-meta.json \
  --gate2

echo "== gate 10 (host Linux) =="
cargo check -j 2
