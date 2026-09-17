#!/usr/bin/env python3
"""
代码覆盖率回归检测+绝对值门槛检查脚本

目的：
1. 检测PR是否导致覆盖率显著下降（回归检测）
2. 确保覆盖率满足最低绝对值门槛（质量门禁）

标准：
- 最低覆盖率门槛：98%（绝对值，企业级严格标准）
- 允许下降阈值：1%（回归检测，避免噪声误报）

使用方法：
  python3 scripts/check-coverage-regression.py coverage-new.json --minimum 98.0 --threshold 1.0

参数：
  --minimum: 最低覆盖率绝对值门槛（默认98.0%）
  --threshold: 允许下降的百分比阈值（默认1.0%）
  --baseline: 手动指定基线覆盖率（可选）
  --baseline-file: 从文件加载基线覆盖率（可选）
"""

import argparse
import json
import sys
from pathlib import Path


def load_coverage_report(json_path: str) -> dict:
    """加载覆盖率报告"""
    try:
        with open(json_path, 'r', encoding='utf-8') as f:
            return json.load(f)
    except FileNotFoundError:
        print(f"❌ 覆盖率报告未找到: {json_path}")
        sys.exit(1)
    except json.JSONDecodeError as e:
        print(f"❌ 覆盖率报告JSON格式错误: {e}")
        sys.exit(1)


def extract_coverage_percent(data: dict) -> float:
    """从llvm-cov JSON中提取总体覆盖率百分比"""
    try:
        # cargo-llvm-cov JSON格式：summary -> percent
        if 'summary' in data:
            return float(data['summary'].get('percent', 0.0))

        # 备选格式：直接包含percent字段
        if 'percent' in data:
            return float(data['percent'])

        # 另一种格式：coverage数据
        if 'data' in data and len(data['data']) > 0:
            first_data = data['data'][0]
            if 'totals' in first_data:
                totals = first_data['totals']
                if 'percent' in totals:
                    return float(totals['percent'])

        print("⚠️ 无法从覆盖率报告中提取百分比，报告格式可能已变化")
        print(f"报告键: {list(data.keys())}")
        return 0.0

    except (KeyError, ValueError, TypeError) as e:
        print(f"❌ 解析覆盖率百分比时出错: {e}")
        return 0.0


def check_minimum_coverage(new_percent: float, minimum_percent: float) -> bool:
    """检查覆盖率是否满足最低要求"""
    print(f"\n🎯 覆盖率绝对值检查:")
    print(f"  当前覆盖率:   {new_percent:.2f}%")
    print(f"  最低门槛:     {minimum_percent:.2f}%")

    if new_percent < minimum_percent:
        gap = minimum_percent - new_percent
        print(f"❌ 覆盖率低于门槛 {gap:.2f}%，必须达到 {minimum_percent:.2f}%")
        return False

    print(f"✅ 覆盖率满足最低门槛要求")
    return True


def compare_coverage(old_percent: float, new_percent: float, threshold: float) -> bool:
    """比较新旧覆盖率，判断是否显著下降"""
    if old_percent == 0:
        print(f"⚠️ 基线覆盖率为0%，无法进行回归检测")
        return True  # 允许通过（首次建立基线）

    diff = new_percent - old_percent

    print(f"\n📊 覆盖率对比:")
    print(f"  基线覆盖率: {old_percent:.2f}%")
    print(f"  新覆盖率:   {new_percent:.2f}%")
    print(f"  变化:       {diff:+.2f}%")
    print(f"  允许阈值:   -{threshold:.2f}%")

    if diff < -threshold:
        print(f"❌ 覆盖率下降 {diff:.2f}%，超过阈值 {threshold:.2f}%")
        return False

    print(f"✅ 覆盖率变化在允许范围内")
    return True


def main():
    parser = argparse.ArgumentParser(description='代码覆盖率回归检测+绝对值门槛检查')
    parser.add_argument('coverage_json', help='新覆盖率报告JSON路径')
    parser.add_argument('--baseline', help='基线覆盖率百分比（手动指定）', type=float)
    parser.add_argument('--baseline-file', help='基线覆盖率报告JSON路径')
    parser.add_argument('--threshold', help='允许下降的百分比阈值（回归检测）', type=float, default=1.0)
    parser.add_argument('--minimum', help='最低覆盖率绝对值门槛（%）', type=float, default=98.0)

    args = parser.parse_args()

    # 加载新覆盖率报告
    new_data = load_coverage_report(args.coverage_json)
    new_percent = extract_coverage_percent(new_data)

    print(f"🔍 代码覆盖率检测开始...")
    print(f"  最低门槛要求: {args.minimum:.2f}%")
    print(f"  回归检测阈值: -{args.threshold:.2f}%")

    # 检查绝对值门槛
    absolute_passed = check_minimum_coverage(new_percent, args.minimum)

    # 确定基线覆盖率
    if args.baseline:
        old_percent = args.baseline
    elif args.baseline_file:
        baseline_data = load_coverage_report(args.baseline_file)
        old_percent = extract_coverage_percent(baseline_data)
    else:
        # 尝试从已保存的基线文件加载
        baseline_path = Path('scripts/.coverage-baseline')
        if baseline_path.exists():
            try:
                old_percent = float(baseline_path.read_text().strip())
                print(f"📈 从基线文件加载: {old_percent:.2f}%")
            except (ValueError, IOError):
                print(f"⚠️ 基线文件损坏，将建立新基线")
                old_percent = 0.0
        else:
            print(f"⚠️ 未找到基线文件，将建立新基线")
            old_percent = 0.0

    # 比较覆盖率（回归检测）
    regression_passed = compare_coverage(old_percent, new_percent, args.threshold)

    # 综合判断：两个条件都必须满足
    passed = absolute_passed and regression_passed

    # baseline ratchet（2026-09-17 修复：旧逻辑仅 old==0 首跑保存，基线永久
    # 冻结，回归检测退化为一次性）。现语义：检测通过即滚动更新到当前值
    # （codecov project 漂移门同款）；失败不更新=棘轮不下移。
    if passed:
        print(f"\n💾 滚动更新覆盖率基线: {new_percent:.2f}%")
        Path('scripts/.coverage-baseline').write_text(f"{new_percent:.2f}")

    # 返回结果
    sys.exit(0 if passed else 1)


if __name__ == '__main__':
    main()
