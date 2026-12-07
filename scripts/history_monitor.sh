#!/usr/bin/env bash
# history_monitor.sh — rs-iot Chronix 历史引擎健康采样
#
# 采样 rs-iot 进程 CPU/RSS、历史旁路计数与 Chronix engine_* 统计：
#   series / segments / measurements / disk / wal_sequence / tombstones /
#   leased_segments / memtable / interner / wal_buffer / catalog。
#
# 用法：
#   history_monitor.sh
#   history_monitor.sh --interval 30 --duration-sec 3600 --out /tmp/history.csv
#   history_monitor.sh --summary /tmp/history.csv
set -u

INTERVAL=60
DURATION_SEC=$((24 * 3600))
MODE=run
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HIST_DIR="${RSIOT_HISTORY_DIR:-$REPO_ROOT/data/history}"
METRICS_URL="${RSIOT_METRICS_URL:-http://127.0.0.1:8790/metrics}"
OUT_CSV="$REPO_ROOT/logs/history_monitor.csv"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --interval)     INTERVAL="$2"; shift 2 ;;
    --duration-sec) DURATION_SEC="$2"; shift 2 ;;
    --out)          OUT_CSV="$2"; shift 2 ;;
    --history-dir)  HIST_DIR="$2"; shift 2 ;;
    --summary)
      MODE=summary; shift
      if [[ $# -ge 1 && "$1" != -* ]]; then OUT_CSV="$1"; shift; fi
      ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

CSV_HEADER="ts_iso,ts_epoch,pid,cpu_total_pct,rss_mb,metrics_ok,sent_total,written_total,errors_total,series,segments,measurements,disk_usage_bytes,wal_sequence,tombstones,leased_segments,memtable_bytes,interner_bytes,wal_buffer_bytes,catalog_bytes,dir_bytes,note"

summary() {
  local csv="$1"
  [[ -s "$csv" ]] || { echo "no samples in $csv" >&2; exit 1; }
  awk -F',' '
    function num(v) { return (v == "" || v ~ /[^0-9.\-]/) ? "" : v + 0 }
    NR == 2 { first_ts = $2 }
    NR >= 2 {
      n++
      cpu = num($4); if (cpu != "") { sum += cpu; if (max_cpu == "" || cpu > max_cpu) max_cpu = cpu }
      rss = num($5); if (rss != "") { if (first_rss == "") first_rss = rss; last_rss = rss; if (rss > max_rss) max_rss = rss }
      for (i = 7; i <= 8; i++) { v = num($i); if (v != "") { if (prev[i] != "" && v >= prev[i]) delta[i] += v - prev[i]; prev[i] = v; last[i] = v } }
      for (i = 10; i <= 20; i++) { v = num($i); if (v != "") last[i] = v }
      d = num($21); if (d != "") { if (first_dir == "") first_dir = d; last_dir = d }
      if ($22 != "") notes = notes (notes ? " | " : "") $22
      last_ts = $2
    }
    END {
      span = last_ts - first_ts
      printf "===== history_monitor 汇总 =====\n"
      printf "样本 %d，跨度 %.2f h\n", n, span / 3600
      if (n > 0) printf "CPU 均值 %.2f%% / 峰值 %.2f%%；RSS 首 %.0fMB / 峰 %.0fMB / 末 %.0fMB\n", sum / n, max_cpu, first_rss, max_rss, last_rss
      printf "errors 增量 %s；written 增量 %s（%.1f 点/秒）\n", delta[8] + 0, delta[7] + 0, (span > 0 ? delta[7] / span : 0)
      printf "末值: series %s / segments %s / measurements %s / disk %s B / wal_seq %s / tombstones %s / leased %s\n", last[10], last[11], last[12], last[13], last[14], last[15], last[16]
      printf "内存: memtable %s B / interner %s B / wal_buffer %s B / catalog %s B\n", last[17], last[18], last[19], last[20]
      printf "数据目录: %s → %s B\n", first_dir, last_dir
      if (notes != "") printf "样本内事件: %s\n", notes
      if (delta[8] + 0 == 0) printf "[PASS] errors 零增量\n"; else printf "[FAIL] errors 增量 %s\n", delta[8] + 0
    }
  ' "$csv"
}

[[ "$MODE" == summary ]] && { summary "$OUT_CSV"; exit $?; }

mkdir -p "$(dirname "$OUT_CSV")"
[[ -s "$OUT_CSV" ]] && cp "$OUT_CSV" "$OUT_CSV.bak"
echo "$CSV_HEADER" > "$OUT_CSV"

CLK_TCK=$(getconf CLK_TCK)
PAGE_KB=$(( $(getconf PAGESIZE) / 1024 ))
PREV_PID=""; PREV_UT=""; PREV_ST=""
END_TS=$(( $(date +%s) + DURATION_SEC ))

finish() {
  echo "[$(date -Is)] monitor ${1:-duration_reached}, CSV=$OUT_CSV" >&2
  summary "$OUT_CSV" >&2 || true
  exit 0
}
trap 'finish terminated_by_signal' TERM INT

while :; do
  now=$(date +%s)
  [[ $now -ge $END_TS ]] && break
  note=""
  metrics_port="${METRICS_URL##*:}"; metrics_port="${metrics_port%%/*}"
  pid=$(ss -ltnpH "sport = :${metrics_port}" 2>/dev/null | sed -n 's/.*pid=\([0-9][0-9]*\).*/\1/p' | head -n1)
  [[ -z "$pid" ]] && pid=$(pgrep -x rs-iot | head -n1)

  cpu_t=""; rss=""
  if [[ -n "$pid" ]]; then
    read -r ut st _ < <(awk '{ i = index($0, ") "); f = substr($0, i + 2); split(f, a, " "); print a[12], a[13], a[24] }' "/proc/$pid/stat" 2>/dev/null)
    read -r rss_pages _ < <(awk '{print $2}' "/proc/$pid/statm" 2>/dev/null)
    if [[ -n "$ut" && -n "$PREV_UT" ]]; then
      du=$((ut - PREV_UT)); ds=$((st - PREV_ST))
      cpu_t=$(awk -v d="$((du + ds))" -v iv="$INTERVAL" -v t="$CLK_TCK" 'BEGIN{printf "%.3f", d / (iv * t) * 100}')
    fi
    [[ -n "$rss_pages" ]] && rss=$(awk -v p="$rss_pages" -v k="$PAGE_KB" 'BEGIN{printf "%.1f", p * k / 1024}')
    PREV_UT="$ut"; PREV_ST="$st"
  fi
  PREV_PID="$pid"

  metrics_ok=1
  METRICS=$(curl -fsS --max-time 5 "$METRICS_URL" 2>/dev/null) || metrics_ok=0
  mval() { grep -m1 -E "^$1 " <<<"$METRICS" | awk '{print $2}'; }
  sent=$(mval rs_iot_history_sent_total)
  written=$(mval rs_iot_history_written_total)
  errors=$(mval rs_iot_history_errors_total)
  series=$(mval rs_iot_history_series)
  segments=$(mval rs_iot_history_engine_segment_count)
  measurements=$(mval rs_iot_history_engine_measurement_count)
  disk=$(mval rs_iot_history_engine_disk_usage_bytes)
  wal_seq=$(mval rs_iot_history_engine_wal_sequence)
  tombstones=$(mval rs_iot_history_engine_tombstone_count)
  leased=$(mval rs_iot_history_engine_leased_segments)
  memtable=$(mval rs_iot_history_engine_memtable_bytes)
  interner=$(mval rs_iot_history_engine_interner_bytes)
  wal_buf=$(mval rs_iot_history_engine_wal_buffer_bytes)
  catalog=$(mval rs_iot_history_engine_catalog_bytes)
  dir_bytes=$(du -sb "$HIST_DIR" 2>/dev/null | awk '{print $1}')
  [[ "$metrics_ok" == 1 && -n "$errors" && "$errors" != "0" ]] && note="ALERT_errors=$errors"

  printf '%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s\n' \
    "$(date -Is)" "$now" "${pid:-}" "$cpu_t" "$rss" "$metrics_ok" \
    "${sent:-}" "${written:-}" "${errors:-}" "${series:-}" "${segments:-}" \
    "${measurements:-}" "${disk:-}" "${wal_seq:-}" "${tombstones:-}" "${leased:-}" \
    "${memtable:-}" "${interner:-}" "${wal_buf:-}" "${catalog:-}" "${dir_bytes:-}" "$note" >> "$OUT_CSV"

  sleep "$INTERVAL"
done

finish duration_reached
