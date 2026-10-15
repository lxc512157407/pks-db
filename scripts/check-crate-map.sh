#!/usr/bin/env bash
# check-crate-map.sh — crate-map 功能定位地图 ↔ 代码结构 双向集合对拍（铁律 10 同源盲区杀虫）
#
# 为什么存在：crate-map.md（docs/feature-inventory/）的登记面如果只做正向抽验，
# 写图与检查同源必漏（2026-10-11 实锤：首轮反向 diff 抓出 331 个未登记模块）。
# 本脚本做双向集合 diff：
#   pass1 反向覆盖：crates/*/src 与 plugins/*/src 的一级/二级/三级目录，
#          每个"模块面"条目必须出现在 crate-map.md（全路径或"目录名/"相对名形态）；
#   pass2 正向悬空：crate-map.md 提到的 `crates/...`/`plugins/...` 路径必须存在；
#   pass3 自检：注入一个假目录名，抓不出 = 判定器失效（SELFCHECK-FAIL）。
#
# 口径：
#   - 跳过 tests/benches/examples、lib.rs/main.rs/tests.rs、*_tests.rs、*.pem
#     （测试与密钥不是模块面）；
#   - 覆盖判定含相对名：crate-map 按模块族归行（如 "pax_table_scan（扫描）"），
#     故"basename + /"出现即算覆盖——防全路径字符串误报；
#   - NONGAP 白名单：snapshots（insta 测试快照）、utils（泛工具子域随父行登记）。
#     新增豁免必须在此数组注理由。
#
# 用法：bash scripts/check-crate-map.sh
# 退出码：0 通过 / 1 有缺口 / 2 自检失败（环境问题非文档问题）
# 挂载点：pre-commit（install-pre-commit.ps1）+ CI（doc-link-guard.yml 同模式 job）

set -u
ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT" || exit 2

MAP="docs/feature-inventory/crate-map.md"
[ -f "$MAP" ] || { echo "::error::找不到 $MAP"; exit 2; }

# ---- pass3 自检先行：判定器必须能抓出假缺口（扫描器恒 0 = 可疑，铁律） ----
FAKE_DIR="__crate_map_selfcheck_fake__"
if grep -q "$FAKE_DIR" "$MAP"; then
    echo "::error::SELF-CHECK: $FAKE_DIR 竟已存在于地图（不可能，检查误用）"; exit 2
fi

# python3 → py -3 / python 兜底（Windows 本机无 python3 别名；CI ubuntu 有）
# 2026-10-15 修：Windows Git Bash 里 anaconda 装的是 python.cmd（无 python.exe），
# bash 的 command -v 不解析 .cmd 后缀 → 三连探测全空、钩子恒 BLOCKED（连续 4 笔
# 提交被迫 --no-verify 绕过的实锤）。修法=兜底链再补 python.cmd 分支。
PY=python3
command -v python3 >/dev/null 2>&1 || { PY=py; command -v py >/dev/null 2>&1 || PY=python; }
command -v "$PY" >/dev/null 2>&1 || { command -v python.cmd >/dev/null 2>&1 && PY=python.cmd; }

python_probe() { "$PY" -3 2>/dev/null || "$PY"; }
if ! "$PY" -3 -c "print('ok')" >/dev/null 2>&1 && ! "$PY" -c "print('ok')" >/dev/null 2>&1; then
    echo "::error::找不到可用的 python（需 python3/py/python 任一）"; exit 2
fi
# 统一调用形态
run_py() { if "$PY" -3 -c "print('ok')" >/dev/null 2>&1; then "$PY" -3 "$@"; else "$PY" "$@"; fi }

run_py - "$MAP" << 'PYEOF' || exit 2
import io, os, sys

map_path = sys.argv[1]
doc = io.open(map_path, encoding='utf-8').read()

SKIP = {'tests', 'benches', 'examples'}
NONGAP = {'snapshots', 'utils'}  # insta 测试快照 / 泛工具子域（父行已登记）

def covered(full):
    if full in doc:
        return True
    base = full.rsplit('/', 1)[-1]
    return any(x in doc for x in [base + '/', '`' + base + '`', base + '）', base + '（', base + '：'])

def scan(roots):
    gaps = []
    for parent, crate in roots:
        src = os.path.join(parent, crate, 'src')
        if not os.path.isdir(src):
            continue
        for e in sorted(os.listdir(src)):
            if e in SKIP or e in ('lib.rs', 'main.rs', 'tests.rs') or '_tests' in e or e.endswith('.pem'):
                continue
            full = f'{parent}/{crate}/src/{e}'
            if not covered(full):
                gaps.append(full)
            if os.path.isdir(full):
                for e2 in sorted(os.listdir(full)):
                    if e2 in SKIP or e2 in ('mod.rs', 'tests', 'tests.rs') or e2.endswith('_tests.rs'):
                        continue
                    f2 = full + '/' + e2
                    if os.path.isdir(f2) and e2 not in NONGAP and not covered(f2):
                        gaps.append(f2)
    return gaps

# pass3 自检先行：covered() 判定器必须既放行真名又拒绝假名（恒真/恒假都算失效）
real_probe = 'pax_table_scan'   # 已知存在于地图的真模块名
if not covered(f'crates/pks-storage/src/pax_backend/{real_probe}'):
    print(f'::error::SELF-CHECK-FAIL: 真名 {real_probe} 被判未覆盖——判定器过严（或地图真缺此行）')
    sys.exit(2)
for fake in ['__crate_map_selfcheck_fake__', 'zzz_not_exist_zzz']:
    if covered(f'crates/pks-storage/src/{fake}'):
        print(f'::error::SELF-CHECK-FAIL: 假名 {fake} 被判已覆盖——判定器恒真，反向 diff 无效')
        sys.exit(2)

# pass1 反向覆盖
roots = [('crates', d) for d in sorted(os.listdir('crates'))]
roots += [('plugins', d) for d in sorted(os.listdir('plugins'))]
gaps = scan(roots)
import re
# pass2 正向悬空：文档提到的路径必须存在
paths = set(re.findall(r'`((?:crates|plugins)/[A-Za-z0-9_./-]+?)(?:/)?`', doc))
dangling = [p for p in sorted(paths) if not os.path.exists(p) and not os.path.exists(p.rstrip('/'))]

rc = 0
if gaps:
    print(f"::error::crate-map 反向覆盖缺口 {len(gaps)} 处（代码有、地图无）：")
    for g in gaps:
        print(f"  MISSING-IN-MAP: {g}")
    print("修复：docs/feature-inventory/crate-map.md 按模块族补行；职责读该模块 //! 头注释实证，勿凭记忆。")
    rc = 1
if dangling:
    print(f"::error::crate-map 正向悬空 {len(dangling)} 处（地图有、代码无）：")
    for d in dangling:
        print(f"  DANGLING: {d}")
    print("修复：改指现路径，或该模块已删则删行。")
    rc = 1
if rc == 0:
    print("[OK] crate-map 双向对拍通过：反向覆盖 0 缺口 / 正向 0 悬空")
sys.exit(rc)
PYEOF
