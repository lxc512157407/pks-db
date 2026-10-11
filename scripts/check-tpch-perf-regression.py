#!/usr/bin/env python3
"""
TPC-H SF=0.5 性能回归门禁 + 基线棘轮回写（plan41 V5 / #9 baseline auto-writeback）

用法:
  # 只判不写（手动核查 / CI）
  python scripts/check-tpch-perf-regression.py benches/reports/tpch_run.log
  python scripts/check-tpch-perf-regression.py benches/reports/tpch_report.md
  python scripts/check-tpch-perf-regression.py benches/reports/main_sf05_run*.log   # 多轮取中位数

  # 判 + 全绿后自动回写基线（夜巡专用，benches/tasks.json tpch 组接线）
  python scripts/check-tpch-perf-regression.py benches/reports/tpch_report.md --update-baseline

规则:
  - 单查询中位数必须在基线 median_ms 的 ±阈值 内（默认 ±20%，--threshold 可调）。
  - 带宽分层（棘轮）: 基线 samples < 7 沿用用户阈值；>= 7 自动收窄至 ±15%
    （用户显式传更小阈值时取更小者）。样本攒够 → 带宽收紧，#9 收窄前置的落地。

  - --update-baseline 四守卫（任一触发都不回写，基线原地不动）:
      1. 红不回写   任何查询超阈值/缺失 → 只报红，绝不把回归固化进基线;
      2. 整体迟滞   全绿但全 suite 几何平均变慢 > 5% → 拒写并提示人工决策
                    （单项 ±20% 内全绿也可能整体漂移，防温水煮青蛙）;
      3. 新鲜度     输入文件 mtime 距今 > --max-age-hours（默认 12h，0=关闭）
                    → 拒写。防陈旧报告重复计数 / 跨口径旧档混入;
      4. 原子写     .tmp + os.replace，中途失败不留半截基线。

  - 基线格式 v2（向后兼容 v1）: 每查询保留 median_ms/samples/floor_ms/cap_ms，
    新增 history[]（滚动样本 {at, ms}，FIFO 上限 14 条）。回写 = 追加本次样本后
    按历史中位数重算 median/floor/cap。v1 基线首写自动用旧 median_ms 播种。

退出码: 0 = 全绿（--update-baseline 时含"已回写/守卫拒写"两种，看输出区分）,
        1 = 至少一查询超阈值, 2 = 参数/解析错误。
"""

import argparse
import datetime as dt
import glob
import json
import os
import re
import statistics
import sys
from pathlib import Path

# FIX 2026-09-04: GBK 控制台（夜巡 powershell 默认码页 936）打印 ❌/✅ emoji 触发
# UnicodeEncodeError 崩溃，门禁形同虚设——stdout/stderr 统一重配 UTF-8，坏字符替换不炸。
for _s in (sys.stdout, sys.stderr):
    try:
        _s.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

# ── 常量 ────────────────────────────────────────────────────────────────────────

HISTORY_CAP = 14    # 每查询滚动样本上限（FIFO）
TIGHTEN_AT = 7      # samples >= 此值 → 带宽收窄
TIGHTENED = 0.15    # 收窄后的阈值（±15%）
SUITE_LAG = 1.05    # 守卫2: 全 suite 几何平均变慢超过 5% 拒绝回写

BASELINE_PATH = Path("benches/reports/tpch_sf05_baseline.json")

# ── 解析（与 V4 同口径） ────────────────────────────────────────────────────────

# benches/reports/main_sf05_run*.log / tpch_bench 打印口径:
#   "  Q1 ✓ 2 rows in 23257.7ms"
LOG_LINE_RE = re.compile(r"^\s*Q(\d+)\s+✓.*?\s+in\s+([0-9]+(?:\.[0-9]+)?)\s*ms", re.M)

# benches/reports/tpch_report.md 查询结果表:
#   "| Q1 | 2 | 451.1 | ✅ OK |"
MD_TABLE_RE = re.compile(r"^\|\s*Q(\d+)\s*\|\s*[0-9,]+\s*\|\s*([0-9]+(?:\.[0-9]+)?)\s*\|", re.M)


def parse_log_file(path: Path) -> dict[int, list[float]]:
    text = path.read_text(encoding="utf-8-sig", errors="ignore")
    per_query: dict[int, list[float]] = {}
    for m in LOG_LINE_RE.finditer(text):
        per_query.setdefault(int(m.group(1)), []).append(float(m.group(2)))
    return per_query


def parse_md_report(path: Path) -> dict[int, list[float]]:
    text = path.read_text(encoding="utf-8-sig", errors="ignore")
    per_query: dict[int, list[float]] = {}
    for m in MD_TABLE_RE.finditer(text):
        per_query.setdefault(int(m.group(1)), []).append(float(m.group(2)))
    return per_query


def parse_input(paths: list[Path]) -> dict[int, float]:
    """把多源/多轮归并成 {query: median_ms}（与 tpch_bench median_merge_rounds 同口径）。"""
    per_query: dict[int, list[float]] = {}
    for p in paths:
        if not p.exists():
            print(f"❌ 文件不存在: {p}")
            sys.exit(2)
        text = p.read_text(encoding="utf-8-sig", errors="ignore")
        # plan41 V4 数据口径防线（2026-09-01）：tpch_report.md 是共享争写资源
        # （sf300_loop 等压测每轮覆写），曾把 SF=3 的 20s 级数据混进 SF=0.5 基线。
        # .md 输入必须声明 SF=0.5，否则拒绝判——宁可红也不比错口径。
        if p.suffix.lower() == ".md":
            header = text.splitlines()[0] if text else ""
            if "SF=0.5" not in header:
                print(f"❌ {p.name} 报告头非 SF=0.5 口径：{header!r}")
                print("   perf gate 基线只对 SF=0.5 定义，拒绝跨口径比对")
                sys.exit(2)
        parsed = parse_md_report(p) if p.suffix.lower() == ".md" else parse_log_file(p)
        for q, vals in parsed.items():
            per_query.setdefault(q, []).extend(vals)

    if not per_query:
        print("❌ 未解析到任何查询结果，请检查输入文件格式")
        sys.exit(2)

    return {q: statistics.median(vals) for q, vals in sorted(per_query.items())}


# ── 基线 ────────────────────────────────────────────────────────────────────────


def load_baseline(path: Path) -> tuple[dict, dict[str, dict]]:
    """读基线，返回 (_meta, {Qn: info})。"""
    if not path.exists():
        print(f"❌ 基线文件不存在: {path}")
        print("   请先用历史日志生成基线，或手动创建该文件")
        sys.exit(2)
    data = json.loads(path.read_text(encoding="utf-8"))
    meta = data.get("_meta", {})
    queries = {k: v for k, v in data.items() if not k.startswith("_")}
    if not queries:
        print(f"❌ 基线不含任何查询条目: {path}")
        sys.exit(2)
    return meta, queries


def eff_threshold(samples: int, user_thr: float) -> float:
    """带宽分层: 样本充足自动收窄（棘轮核心）。"""
    if samples >= TIGHTEN_AT:
        return min(user_thr, TIGHTENED)
    return user_thr


def check(
    current: dict[int, float],
    baseline: dict[str, dict],
    user_thr: float,
) -> tuple[list[str], list[str], list[str], list[float]]:
    """返回 (passed, failed, too_fast, ratios)；ratios = 各查询 got/基线中位数（守卫2用）。

    failed = 慢侧越界（got > cap）或查询缺失——真回归，exit 1。
    too_fast = 快侧越界（got < floor）——闲置夜机器空载常态，⚡ 提示不判失败：
      旧版双向都 exit 1 + 守卫1 红不回写 → 基线永锁 contention 期慢值、
      空闲夜每晚假红（2026-10-11 夜实锤 8 项全为快侧），真回归被噪音淹没。
      快侧绿场下 --update-baseline 棘轮自然下调基线（守卫2 仍拦整体漂移）。
    """
    passed: list[str] = []
    failed: list[str] = []
    too_fast: list[str] = []
    ratios: list[float] = []
    for q_str, info in sorted(baseline.items(), key=lambda x: int(x[0][1:])):
        q = int(q_str[1:])
        med = info["median_ms"]
        thr = eff_threshold(info.get("samples", 1), user_thr)
        floor = med * (1 - thr)
        cap = med * (1 + thr)
        got = current.get(q)
        if got is None:
            failed.append(f"{q_str}: 当前运行未包含该查询（基线 {med:.1f}ms）")
            continue
        ratios.append(got / med)
        if got > cap:
            failed.append(f"{q_str}: {got:.1f}ms（基线 {med:.1f}ms ±{thr*100:.0f}% → [{floor:.1f}, {cap:.1f}]）❌ 慢于上限")
        elif got < floor:
            too_fast.append(f"{q_str}: {got:.1f}ms（基线 {med:.1f}ms ±{thr*100:.0f}% → [{floor:.1f}, {cap:.1f}]）⚡ 优于下限")
        else:
            passed.append(f"{q_str}: {got:.1f}ms（基线 {med:.1f}ms ±{thr*100:.0f}% → [{floor:.1f}, {cap:.1f}]）✅")
    return passed, failed, too_fast, ratios


# ── 回写（V5 新增，#9 baseline auto-writeback） ────────────────────────────────


def freshness_violation(paths: list[Path], max_age_hours: float) -> str | None:
    """守卫3: 任一输入 mtime 过旧 → 返回违规描述（None = 通过）。max_age_hours<=0 关闭。"""
    if max_age_hours <= 0:
        return None
    now = dt.datetime.now().timestamp()
    for p in paths:
        age_h = (now - p.stat().st_mtime) / 3600
        if age_h > max_age_hours:
            return f"{p.name}（mtime 距今 {age_h:.1f}h > {max_age_hours}h）"
    return None


def update_and_write(
    baseline_path: Path,
    meta: dict,
    queries: dict[str, dict],
    current: dict[int, float],
    sources: list[Path],
    user_thr: float,
    now_iso: str,
) -> list[str]:
    """追加样本 → 重算派生字段 → 守卫4 原子写。返回每查询变更摘要行。"""
    changes: list[str] = []
    for q_str, info in queries.items():
        got = current.get(int(q_str[1:]))
        if got is None:
            continue
        hist = [dict(h) for h in info.get("history", [])]
        if not hist:
            # v1 基线播种: 用旧 median_ms 当首个历史样本，时间取 _meta.measured_at
            hist = [{"at": str(meta.get("measured_at", now_iso[:10])), "ms": float(info["median_ms"])}]
        hist.append({"at": now_iso, "ms": float(got)})
        hist = hist[-HISTORY_CAP:]
        vals = [h["ms"] for h in hist]
        med = statistics.median(vals)
        thr = eff_threshold(len(hist), user_thr)
        old_med = float(info["median_ms"])
        old_n = len(hist) - 1
        info["history"] = hist
        info["median_ms"] = round(med, 1)
        info["samples"] = len(hist)
        info["floor_ms"] = round(med * (1 - thr), 1)
        info["cap_ms"] = round(med * (1 + thr), 1)
        changes.append(
            f"  {q_str}: {old_med:.1f} → {info['median_ms']:.1f}ms, samples {old_n}→{len(hist)}, 带宽 ±{thr*100:.0f}%"
        )

    meta = dict(meta)
    meta["format"] = 2
    meta["updated_at"] = now_iso
    meta["last_source"] = ", ".join(p.name for p in sources)
    meta["rule"] = (
        f"per-query median_ms ±{int(user_thr*100)}%（samples>={TIGHTEN_AT} 自动收窄 ±{int(TIGHTENED*100)}%）; "
        f"history FIFO cap {HISTORY_CAP}; 回写守卫: 红/整体迟滞>5%/新鲜度/原子写"
    )

    data = {"_meta": meta, **queries}
    # 守卫4: 原子写（.tmp + os.replace），并保留原文件 EOL 风格
    raw = baseline_path.read_bytes() if baseline_path.exists() else b""
    newline = "\r\n" if b"\r\n" in raw else "\n"
    tmp = baseline_path.with_name(baseline_path.name + ".tmp")
    with open(tmp, "w", encoding="utf-8", newline=newline) as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
        f.write("\n")
    os.replace(tmp, baseline_path)
    return changes


# ── 主流程 ──────────────────────────────────────────────────────────────────────


def main() -> None:
    ap = argparse.ArgumentParser(description="TPC-H SF=0.5 性能回归门禁 + 基线棘轮回写（plan41 V5）")
    ap.add_argument("inputs", nargs="+", help="日志文件 / Markdown 报告 / glob 模式")
    ap.add_argument("--baseline", default=str(BASELINE_PATH), help="基线 JSON 路径")
    ap.add_argument("--threshold", type=float, default=0.20, help="允许偏差比例（默认 0.20 = ±20%；samples>=7 自动收窄 ±15%）")
    ap.add_argument("--update-baseline", action="store_true", help="全绿且过守卫后回写基线（夜巡专用）")
    ap.add_argument("--max-age-hours", type=float, default=12.0, help="守卫3: --update-baseline 时输入 mtime 最大年龄（小时，0=关闭，默认 12）")
    args = ap.parse_args()

    # 展开 glob（Windows Shell 不展开时兜底）
    paths: list[Path] = []
    for pattern in args.inputs:
        expanded = sorted(glob.glob(pattern))
        if expanded:
            paths.extend(Path(p) for p in expanded)
        else:
            paths.append(Path(pattern))

    baseline_path = Path(args.baseline)
    meta, baseline = load_baseline(baseline_path)
    current = parse_input(paths)

    passed, failed, too_fast, ratios = check(current, baseline, args.threshold)

    print(f"\n📊 TPC-H SF=0.5 性能回归报告（用户阈值 ±{args.threshold*100:.0f}%, 基线 {baseline_path}）")
    print(f"   当前查询数: {len(current)} / 基线查询数: {len(baseline)}")
    for line in passed:
        print(f"  {line}")
    for line in too_fast:
        print(f"  {line}")
    for line in failed:
        print(f"  {line}")

    if failed:
        print(f"\n❌ {len(failed)} 个查询慢于上限，性能回归")
        if too_fast:
            print(f"⚡ 另有 {len(too_fast)} 个查询快于下限（闲置空载常态，不计失败；绿场 --update-baseline 会棘轮下调基线）")
        if args.update_baseline:
            print("🛡 守卫1: 红 → 基线未动（回归不固化进基线）")
        sys.exit(1)

    print(f"\n✅ {len(passed)} 个查询在带内，无性能回归")
    if too_fast:
        print(f"⚡ {len(too_fast)} 个查询快于下限（不计失败；如持续偏快属环境性变化，绿场 --update-baseline 会自然棘轮下调基线）")

    if not args.update_baseline:
        sys.exit(0)

    # ── 回写守卫链（编号对应模块 docstring） ──
    if ratios:
        geo = statistics.geometric_mean(ratios)
        print(f"   全 suite 几何平均 vs 基线: {geo:.4f}（守卫2 阈值 {SUITE_LAG}）")
        if geo > SUITE_LAG:
            print(f"🛡 守卫2: 整体变慢 {(geo-1)*100:.1f}% > 5%，拒写基线——单项虽全绿，整体漂移需人工决策")
            print("   （若确认是环境性变慢且可接受，手动编辑基线或次日复测后重试）")
            sys.exit(0)

    fresh_violation = freshness_violation(paths, args.max_age_hours)
    if fresh_violation:
        print(f"🛡 守卫3: 输入过旧，拒写基线 → {fresh_violation}")
        print("   如确要用历史数据播种基线，显式传 --max-age-hours 0")
        sys.exit(0)

    now_iso = dt.datetime.now().strftime("%Y-%m-%dT%H:%M")
    changes = update_and_write(baseline_path, meta, baseline, current, paths, args.threshold, now_iso)
    print(f"💾 基线已回写（原子写, history FIFO ≤{HISTORY_CAP}, {baseline_path}）")
    for line in changes:
        print(line)
    sys.exit(0)


if __name__ == "__main__":
    main()
