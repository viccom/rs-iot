#!/usr/bin/env python3
"""rs-iot 插件级容量压测工装（开箱可用）。

用真实 dataSim / luaClient 插件走完整生产链路（Source → hub → dispatcher →
worker → rtdata 内存 runtime），不是 bench 直推。口径、场景矩阵、踩坑清单与
历史结论见同目录 README.md。

用法：
  python3 scripts/capacity-bench/bench.py list
  python3 scripts/capacity-bench/bench.py smoke
  python3 scripts/capacity-bench/bench.py run --group core
  python3 scripts/capacity-bench/bench.py run --scene lua-1000x100
"""
from __future__ import annotations

import argparse
import json
import os
import signal
import socket
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DEFAULT_BINARY = ROOT / "target" / "release" / "rs-iot"
SCENARIOS = HERE / "scenarios.json"
CONFIG_TEMPLATE = HERE / "bench.toml"
LUA_TEMPLATE = HERE / "lua" / "capbench.lua"


def eprint(*args):
    print(*args, file=sys.stderr)


def http_json(base, path, body=None, token=None, timeout=60):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data,
                                 headers={"Content-Type": "application/json"})
    if token:
        req.add_header("Authorization", token)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode()


def login(base):
    status, body = http_json(base, "/api/v1/user/login",
                             {"user_id": "admin", "pass": "admin"})
    if status != 200:
        raise RuntimeError(f"login failed: {status} {body}")
    return json.loads(body)["token"]


def read_resp(stream):
    line = stream.readline()
    if not line:
        raise RuntimeError("RESP: connection closed")
    kind, payload = line[:1], line[1:-2]
    if kind == b"+":
        return payload.decode()
    if kind == b"-":
        raise RuntimeError("RESP error: " + payload.decode(errors="replace"))
    if kind == b":":
        return int(payload)
    if kind == b"$":
        length = int(payload)
        if length < 0:
            return None
        return stream.read(length + 2)[:-2].decode(errors="replace")
    if kind == b"*":
        count = int(payload)
        return [read_resp(stream) for _ in range(count)]
    raise RuntimeError(f"RESP: unknown reply {line!r}")


def resp_command(port, *args):
    payload = ("*%d\r\n" % len(args)) + "".join(
        "$%d\r\n%s\r\n" % (len(arg.encode()), arg) for arg in args)
    with socket.create_connection(("127.0.0.1", port), timeout=120) as sock:
        sock.sendall(payload.encode())
        with sock.makefile("rb") as stream:
            return read_resp(stream)


def port_free(port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            sock.bind(("127.0.0.1", port))
            return True
        except OSError:
            return False


def wait_ports_free(ports, timeout=15):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if all(port_free(port) for port in ports):
            return
        time.sleep(0.5)
    busy = [port for port in ports if not port_free(port)]
    raise RuntimeError(f"ports still busy after {timeout}s: {busy}")


def get_metrics(base):
    with urllib.request.urlopen(base + "/metrics", timeout=30) as resp:
        text = resp.read().decode()
    metrics = {}
    for line in text.splitlines():
        if line.startswith("rs_iot_") and " " in line:
            key, _, value = line.rpartition(" ")
            try:
                metrics[key] = float(value)
            except ValueError:
                pass
    return metrics


def proc_cpu_rss(pid):
    with open(f"/proc/{pid}/stat", encoding="ascii") as handle:
        fields = handle.read().rsplit(")", 1)[1].split()
    utime, stime = int(fields[11]), int(fields[12])
    with open(f"/proc/{pid}/status", encoding="ascii") as handle:
        rss_kib = 0
        for line in handle:
            if line.startswith("VmRSS:"):
                rss_kib = int(line.split()[1])
                break
    return (utime + stime) / os.sysconf("SC_CLK_TCK"), rss_kib / 1024.0


def write_config(scene_dir, api_port, lux_port):
    text = CONFIG_TEMPLATE.read_text()
    text = text.replace("{{API_PORT}}", str(api_port))
    text = text.replace("{{LUX_PORT}}", str(lux_port))
    text = text.replace("{{DATA_DIR}}", str(scene_dir / "lux"))
    text = text.replace("{{LOG_DIR}}", str(scene_dir / "logs"))
    (scene_dir / "lux").mkdir(parents=True, exist_ok=True)
    (scene_dir / "logs").mkdir(parents=True, exist_ok=True)
    (scene_dir / "bench.toml").write_text(text)


def start_server(binary, scene_dir):
    log_path = scene_dir / "server.log"
    log = open(log_path, "wb")
    proc = subprocess.Popen([str(binary), "--config", str(scene_dir / "bench.toml")],
                            stdout=log, stderr=subprocess.STDOUT,
                            start_new_session=True)
    return proc, log, log_path


def stop_server(proc, log):
    if proc.poll() is None:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)
    log.close()


def wait_ready(base, proc, timeout=30):
    deadline = time.time() + timeout
    last_err = ""
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"rs-iot exited early (code {proc.returncode})")
        try:
            return login(base)
        except Exception as exc:  # noqa: BLE001 - retry loop
            last_err = str(exc)
            time.sleep(0.5)
    raise RuntimeError(f"rs-iot not ready in {timeout}s: {last_err}")


def gen_lua(scene_dir, points):
    script_dir = scene_dir / "scripts" / "capbench"
    script_dir.mkdir(parents=True, exist_ok=True)
    text = LUA_TEMPLATE.read_text().replace("{{POINTS}}", str(points))
    (script_dir / "main.lua").write_text(text)
    return scene_dir / "scripts"


def setup_model(base, token, model_id, points):
    tags = [{"name": f"p{i:04d}", "data_type": "f32", "rw": "r"} for i in range(points)]
    status, body = http_json(base, "/api/v1/devmodel/set",
                             {"model_id": model_id, "tags": tags}, token, timeout=600)
    if status not in (200, 409):
        raise RuntimeError(f"devmodel/set {model_id}: {status} {body}")


def setup_devices(base, token, lux_port, model_id, devids):
    if len(devids) > 50:
        chunk = 200
        for start in range(0, len(devids), chunk):
            fields = []
            for devid in devids[start:start + chunk]:
                entry = {"devid": devid, "model": model_id, "params": {}, "overrides": {}}
                fields += [devid, json.dumps(entry)]
            resp_command(lux_port, "HSET", "devreg", *fields)
        # 触发 effective 缓存 reload：RESP 直写不经过 store 写路径；不触发时
        # lua 校验闸/发现引擎会拿旧快照（本工装早期踩坑）。
        status, body = http_json(base, "/api/v1/devreg/set",
                                 {"devid": devids[0], "model": model_id,
                                  "params": {}, "overrides": {}}, token)
        if status != 200:
            raise RuntimeError(f"devreg/set reload trigger: {status} {body}")
    else:
        for devid in devids:
            status, body = http_json(base, "/api/v1/devreg/set",
                                     {"devid": devid, "model": model_id,
                                      "params": {}, "overrides": {}}, token)
            if status != 200:
                raise RuntimeError(f"devreg/set {devid}: {status} {body}")


def setup_instances(base, token, scene, devids, scene_dir):
    per = len(devids) // scene["instances"]
    if per * scene["instances"] != len(devids):
        raise RuntimeError(f"devices={len(devids)} 不能被 instances={scene['instances']} 整除")
    scripts_root = gen_lua(scene_dir, scene["points"]) if scene["kind"] == "lua" else None
    inst_ids = []
    for index in range(scene["instances"]):
        inst_id = f"bench_{scene['name'].replace('-', '_')}_{index}"
        subset = devids[index * per:(index + 1) * per]
        if scene["kind"] == "dataSim":
            app_code, app_config = "dataSim", {"period": 1}
        else:
            app_code = "luaClient"
            app_config = {
                "script": "capbench",
                "period": 1,
                "scripts_root": str(scripts_root),
                # luaClient 必填 IO 端点（缺失直接 failed）；压测脚本不发起请求，
                # 指向本地占位端口即可（本工装早期踩坑）。
                "kind": "tcp",
                "endpoint": "tcp://127.0.0.1:1",
            }
        inst = {
            "inst_id": inst_id,
            "inst_name": inst_id,
            "app_code": app_code,
            "app_type": "south",
            "auto_start": False,
            "app_config": app_config,
            "devices": [{"devid": devid, "bind": {}} for devid in subset],
            "host_kind": "builtin",
        }
        status, body = http_json(base, "/api/v1/inst/set",
                                 {"inst_id": inst_id, "object": inst}, token, timeout=600)
        if status != 200 or '"status":"ok"' not in body:
            raise RuntimeError(f"inst/set {inst_id}: {status} {body}")
        inst_ids.append(inst_id)
    return inst_ids


def wait_instances_running(base, token, inst_ids, timeout=30):
    deadline = time.time() + timeout
    states = {}
    while time.time() < deadline:
        status, body = http_json(base, "/api/v1/inststatus", None, token)
        if status == 200:
            states = json.loads(body)
            if all(states.get(inst_id) == "running" for inst_id in inst_ids):
                return
        time.sleep(0.5)
    raise RuntimeError(f"instances not running in {timeout}s: {states}")


def verify_rtdata(base, token, devid):
    # 注意参数名是 dev_id（单值）。写成 dev_ids 会被 axum 忽略 → 落进「全量」
    # 分支，百万点场景等于整库扫描（本工装早期踩坑）。单设备返回扁平
    # {field: cell}，全量才套一层 devid。
    status, body = http_json(base, f"/api/v1/rtdatas?dev_id={devid}", None, token)
    if status != 200:
        raise RuntimeError(f"rtdatas verify: {status} {body}")
    payload = json.loads(body)
    cells = payload.get(devid, payload) if devid in payload else payload
    if not isinstance(cells, dict) or not cells:
        raise RuntimeError(f"rtdata for {devid} is empty")
    return len(cells)


def sample(base, token, pid, seconds, points):
    prev = get_metrics(base)
    prev_cpu, _ = proc_cpu_rss(pid)
    rows = []
    for _ in range(seconds):
        time.sleep(1.0)
        metrics = get_metrics(base)
        cpu, rss = proc_cpu_rss(pid)
        src = metrics.get("rs_iot_samples_out_total", 0) - prev.get("rs_iot_samples_out_total", 0)
        written = metrics.get("rs_iot_pipeline_processed_total", 0) - prev.get("rs_iot_pipeline_processed_total", 0)
        rows.append({
            "src_pts": src * points,
            "written_pts": written * points,
            "cpu_cores": cpu - prev_cpu,
            "rss_mib": rss,
            "hub_depth": metrics.get("rs_iot_hub_depth", 0),
            "hub_max": metrics.get("rs_iot_hub_depth_max", 0),
        })
        prev, prev_cpu = metrics, cpu
    return rows, prev


def scan_log(scene_dir):
    lagged = errors = 0
    paths = [scene_dir / "server.log"] + sorted((scene_dir / "logs").glob("*.log*"))
    for path in paths:
        if not path.exists():
            continue
        for line in path.read_text(errors="replace").splitlines():
            if "Lagged" in line:
                lagged += 1
            if " ERROR " in line:
                errors += 1
    return lagged, errors


def run_scene(scene, opts):
    scene_dir = opts.out_root / scene["name"]
    scene_dir.mkdir(parents=True, exist_ok=True)
    wait_ports_free([opts.api_port, opts.lux_port])
    write_config(scene_dir, opts.api_port, opts.lux_port)
    base = f"http://127.0.0.1:{opts.api_port}"
    proc = log = None
    token = None
    inst_ids = []
    try:
        proc, log, log_path = start_server(opts.binary, scene_dir)
        token = wait_ready(base, proc)
        model_id = f"cap_{scene['kind']}_{scene['points']}"
        devids = [f"d{i:05d}" for i in range(scene["devices"])]
        setup_model(base, token, model_id, scene["points"])
        setup_devices(base, token, opts.lux_port, model_id, devids)
        inst_ids = setup_instances(base, token, scene, devids, scene_dir)
        for inst_id in inst_ids:
            status, body = http_json(base, "/api/v1/startinst", {"inst_id": inst_id}, token)
            if status != 200:
                raise RuntimeError(f"startinst {inst_id}: {status} {body}")
        wait_instances_running(base, token, inst_ids)
        time.sleep(scene["warmup"])
        rows, final = sample(base, token, proc.pid, scene["duration"], scene["points"])
        verified = verify_rtdata(base, token, devids[0])
    finally:
        if token:
            for inst_id in inst_ids:
                try:
                    http_json(base, "/api/v1/stopinst", {"inst_id": inst_id}, token)
                except Exception:  # noqa: BLE001 - best effort
                    pass
        if proc is not None and log is not None:
            stop_server(proc, log)
        wait_ports_free([opts.api_port, opts.lux_port])
    lagged, errors = scan_log(scene_dir)
    written = [row["written_pts"] for row in rows]
    cpu = [row["cpu_cores"] for row in rows]
    rss = [row["rss_mib"] for row in rows]
    result = {
        "scene": scene["name"],
        "kind": scene["kind"],
        "devices": scene["devices"],
        "points": scene["points"],
        "instances": scene["instances"],
        "supply_pts_per_s": scene["devices"] * scene["points"],
        "written_mean": round(statistics.mean(written)),
        "written_median": round(statistics.median(written)),
        "written_min": round(min(written)),
        "written_max": round(max(written)),
        "cpu_mean": round(statistics.mean(cpu), 2),
        "cpu_max": round(max(cpu), 2),
        "rss_max_mib": round(max(rss)),
        "hub_max": int(max(row["hub_max"] for row in rows)),
        "write_fail": int(final.get("rs_iot_pipeline_write_fail_total", 0)),
        "dropped": int(sum(value for key, value in final.items() if "samples_dropped" in key)),
        "worker_deaths": int(final.get("rs_iot_pipeline_worker_deaths_total", 0)),
        "lagged_log_lines": lagged,
        "error_log_lines": errors,
        "rtdata_points_verified": verified,
        "duration_s": scene["duration"],
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }
    (scene_dir / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False))
    print(f"| {scene['name']} | {result['supply_pts_per_s']:,} | "
          f"{result['written_mean']:,} / {result['written_min']:,} / {result['written_max']:,} | "
          f"{result['cpu_mean']}/{result['cpu_max']} | {result['rss_max_mib']} | "
          f"{result['write_fail']} | {result['lagged_log_lines']} |")
    return result


def load_scenes():
    return json.loads(SCENARIOS.read_text())["scenes"]


def cmd_list(_opts):
    scenes = load_scenes()
    print(f"{'scene':24s} {'kind':8s} {'devices':>8s} {'points':>7s} {'inst':>5s}  groups")
    for scene in scenes:
        print(f"{scene['name']:24s} {scene['kind']:8s} {scene['devices']:8d} "
              f"{scene['points']:7d} {scene['instances']:5d}  {','.join(scene['group'])}")
    return 0


def cmd_run(opts):
    if not opts.binary.exists():
        eprint(f"binary not found: {opts.binary}\n先执行: cargo build --release -j 2")
        return 1
    scenes = load_scenes()
    if opts.scene:
        scenes = [scene for scene in scenes if scene["name"] == opts.scene]
        if not scenes:
            eprint(f"unknown scene: {opts.scene}")
            return 1
    else:
        group = opts.group
        scenes = [scene for scene in scenes if group == "all" or group in scene["group"]]
    failures = 0
    for scene in scenes:
        try:
            run_scene(scene, opts)
        except Exception as exc:  # noqa: BLE001 - report and continue
            failures += 1
            eprint(f"SCENE FAILED {scene['name']}: {exc}")
            if opts.fail_fast:
                return 1
    eprint(f"done: {len(scenes) - failures}/{len(scenes)} scenes passed, out={opts.out_root}")
    return 1 if failures else 0


def cmd_smoke(opts):
    scene = {"name": "smoke", "group": ["smoke"], "kind": "dataSim",
             "devices": 2, "points": 10, "instances": 1, "warmup": 3, "duration": 5}
    run_scene(scene, opts)
    return 0


def add_common(parser):
    parser.add_argument("--binary", type=Path, default=DEFAULT_BINARY,
                        help=f"rs-iot 二进制（默认 {DEFAULT_BINARY}）")
    parser.add_argument("--api-port", type=int, default=29010)
    parser.add_argument("--lux-port", type=int, default=29011)
    parser.add_argument("--out-root", type=Path,
                        default=Path("/tmp/rsiot-capacity-bench") / time.strftime("%Y%m%d-%H%M%S"))
    parser.add_argument("--fail-fast", action="store_true")


def main():
    parser = argparse.ArgumentParser(description="rs-iot 插件级容量压测工装")
    sub = parser.add_subparsers(dest="command", required=True)
    add_common(sub.add_parser("list", help="列出场景矩阵"))
    smoke = sub.add_parser("smoke", help="2 设备×10 点快速自检")
    add_common(smoke)
    run = sub.add_parser("run", help="跑场景矩阵")
    add_common(run)
    run.add_argument("--group", default="core", choices=["core", "extended", "all"])
    run.add_argument("--scene", help="只跑指定场景")
    args = parser.parse_args()
    handlers = {"list": cmd_list, "smoke": cmd_smoke, "run": cmd_run}
    return handlers[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
