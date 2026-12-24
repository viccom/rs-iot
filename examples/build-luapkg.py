#!/usr/bin/env python3
"""打包 examples/lua-packages/<pkg>/ 为可上传 iot-script-hub 的 .luapkg。

用法：
    python3 examples/build-luapkg.py [pkg-dir ...]     # 不传则打包全部

产出 examples/lua-packages/dist/<publisher>__<name>-<version>.luapkg。
条目固定 0644 权限、固定时间戳，保证同一版本可复现（Hub 侧同 id@version 内容不可变）。
"""

from __future__ import annotations

import json
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent / "lua-packages"
DIST = ROOT / "dist"
ENTRIES = ("manifest.json", "main.lua", "README.md", "LICENSE")


def build(pkg: Path) -> Path:
    manifest = json.loads((pkg / "manifest.json").read_text(encoding="utf-8"))
    if not (pkg / "main.lua").is_file():
        raise SystemExit(f"{pkg}: 缺少 main.lua")
    DIST.mkdir(parents=True, exist_ok=True)
    out = DIST / f"{manifest['id'].replace('/', '__')}-{manifest['version']}.luapkg"
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zf:
        for name in ENTRIES:
            path = pkg / name
            if not path.is_file():
                continue
            info = zipfile.ZipInfo(name, date_time=(2026, 12, 24, 0, 0, 0))
            info.external_attr = 0o100644 << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(info, path.read_bytes())
    print(out)
    return out


def main(argv: list[str]) -> int:
    dirs = [Path(a) for a in argv] if argv else sorted(p for p in ROOT.iterdir() if (p / "manifest.json").is_file())
    for d in dirs:
        build(d)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
