#!/usr/bin/env python
"""陈旧路径门（plan34 §7 S6 承诺补落地，20260825-todo 🟠-5 项 2）。

拆分战役后，root src/ 下一批模块是**纯转发 shim**（真身在 crates/*）。
门的语义：这些路径不得回归实体实现——一旦有人往 shim 文件塞回 fn/struct
（而非 pub use 转发），全库 `crate::x::y` 路径会静默绑回根包巨石，
crates 成员 crate 的改动对根包失效（双源漂移，比编译错更危险）。

判定规则（宽容误报、抓真回归）：
- shim 文件允许：use/pub use/mod/注释/属性/类型别名 re-export；
- 出现 `fn `（除 #[cfg(test)] 测试块内）、`pub struct`、`pub enum`、
  `pub trait`、`impl ` 之一即报 STALE-REGRESSION；
- 不在清单里的文件不查（新文件自由）。
退出码：发现回归 = 1（justfile doc-check 失败），干净 = 0。
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 已 shim 化的旧路径清单（真身所在 crate 注释于侧；新增 shim 时在此登记）
SHIMS = {
    "src/hooks/mod.rs": "真身 crates/pks-engine/src/hooks",
    "src/protocol/mod.rs": "validate/rate_limiter 等转发 pks-protocol",
    # saga_types/bitcask 等整目录迁移位：文件不存在即合法（防重建实体）
}

# 这些前缀目录下若出现新实体文件（真身已迁 crates/），同样算回归
MOVED_DIRS = {
    "src/storage/saga/": "真身 crates/pks-common/src/saga_types.rs（types.rs 等）",
    "src/protocol/audit": "真身 crates/pks-executor/src/audit/audit_log.rs",
}

BODY_RE = re.compile(r"^\s*(pub\s+)?(fn|struct|enum|trait)\b|^\s*impl\b")


def check_shim(path: Path) -> list[str]:
    """shim 文件内出现实现体即违规。"""
    violations = []
    in_test = False
    for i, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        s = line.strip()
        if s.startswith("#[cfg(test)]"):
            in_test = True
            continue
        if in_test and (s.startswith("}") or re.match(r"^(pub )?(fn|mod|struct)", s)):
            # 测试块内的 fn 合法；粗略退出：顶层非缩进 pub/fn 视为测试块结束
            if not line.startswith("    "):
                in_test = False
        if not in_test and BODY_RE.match(line):
            violations.append(f"  {path}:{i}: 实现体回归 shim -> {s[:60]}")
    return violations


def main() -> int:
    errors = []
    for rel, note in SHIMS.items():
        p = ROOT / rel
        if not p.exists():
            continue  # 文件不存在 = 合法（防重建由 MOVED_DIRS 前缀守）
        errors.extend(check_shim(p))
    for prefix, note in MOVED_DIRS.items():
        d = ROOT / prefix
        if d.exists():
            for p in d.rglob("*.rs"):
                errors.append(f"  {p}: 整目录迁移位出现实体文件（{note}）")

    if errors:
        print("STALE-REGRESSION: shim 路径回归实体实现（plan34 拆分承诺被破坏）")
        print("\n".join(errors))
        print("\n修复：实现放真身 crate（见行侧注释），shim 只留 pub use 转发。")
        return 1
    print(f"stale-path gate: OK（{len(SHIMS)} shim + {len(MOVED_DIRS)} 迁移位核验通过）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
