#!/usr/bin/env python3
"""dudect 时序泄露检测输出解析器（Plan 14 S14.5）。

解析 `cargo bench` 的 dudect 输出，提取每个测试的 |tau| 值，
超过阈值则退出码非 0（CI 阻断）。

学术依据：Reparaz et al. 2017（eprint 2017/203）的 "dude, is my code
constant time?" 方法学。|tau| < 0.20 是学术界公认的"常量时间"通过阈值。

用法:
    python3 scripts/parse_dudect.py <file> [--threshold 0.20]

输入文件格式（dudect bench 标准输出）:
    测试名: |tau| = 0.0342 (threshold 0.20) PASS
    测试名: |tau| = 0.2341 (threshold 0.20) FAIL
    或者 cargo bench + dudect crate 的输出:
    |tau|: 0.0342

退出码:
    0 = 全部通过（|tau| < threshold）
    1 = 有测试超出阈值（时序泄露）
    2 = 解析失败（无有效 tau 值找到）
"""
import sys
import re
import argparse


def parse_tau_values(filepath):
    """从 dudect 输出文件提取所有 |tau| 值。

    支持多种输出格式：
    - "|tau| = 0.0342"
    - "|tau|: 0.0342"
    - "tau = 0.0342"
    - "max |tau| = 0.0342"

    返回 [(测试名或行号, tau 值), ...] 列表。
    """
    results = []
    tau_pattern = re.compile(
        r'\|?tau\|?\s*[=:]\s*([\d]+\.?[\d]*)',
        re.IGNORECASE
    )

    with open(filepath, 'r', encoding='utf-8', errors='replace') as f:
        for line_num, line in enumerate(f, 1):
            match = tau_pattern.search(line)
            if match:
                tau = float(match.group(1))
                results.append((line_num, tau))

    return results


def main():
    parser = argparse.ArgumentParser(
        description='dudect 时序泄露检测输出解析器'
    )
    parser.add_argument(
        'file',
        help='dudect bench 输出文件路径'
    )
    parser.add_argument(
        '--threshold',
        type=float,
        default=0.20,
        help='|tau| 通过阈值，默认 0.20（学术界标准）'
    )
    args = parser.parse_args()

    results = parse_tau_values(args.file)

    if not results:
        print(f"ERROR: 在 {args.file} 中未找到任何 |tau| 值", file=sys.stderr)
        print("提示：确认 dudect bench 已正确运行并输出到指定文件", file=sys.stderr)
        sys.exit(2)

    print(f"dudect 时序检测报告（阈值 |tau| < {args.threshold}）")
    print("-" * 60)

    max_tau = 0.0
    failed_count = 0

    for line_num, tau in results:
        status = "PASS" if tau < args.threshold else "FAIL"
        print(f"  行 {line_num:>4}: |tau| = {tau:.4f}  {status}")
        max_tau = max(max_tau, tau)
        if tau >= args.threshold:
            failed_count += 1

    print("-" * 60)
    print(f"最大 |tau| = {max_tau:.4f}（阈值 {args.threshold}）")
    print(f"总计 {len(results)} 个测试，{failed_count} 个超标")

    if max_tau > args.threshold:
        print(f"FAIL: 检测到时序泄露（|tau| > {args.threshold}）")
        print("::error::dudect 检测到时序泄露，密码学原语存在数据依赖的执行时间差异")
        sys.exit(1)

    print("PASS: 所有测试通过常量时间检测")
    sys.exit(0)


if __name__ == '__main__':
    main()
