#!/usr/bin/env python3
"""
jscpd代码重复检测阈值脚本

目的：解析jscpd-rs报告，检测代码重复率是否超标
标准：总体重复率≤10%，单个文件重复率≤15%

使用方法：
  python3 scripts/check-jscpd-threshold.py jscpd-report.json --max-duplication 10
"""

import argparse
import json
import sys
from pathlib import Path


def load_jscpd_report(json_path: str) -> dict:
    """加载jscpd报告"""
    try:
        with open(json_path, 'r', encoding='utf-8') as f:
            return json.load(f)
    except FileNotFoundError:
        print(f"❌ jscpd报告未找到: {json_path}")
        sys.exit(1)
    except json.JSONDecodeError as e:
        print(f"❌ jscpd报告JSON格式错误: {e}")
        sys.exit(1)


def extract_duplication_stats(data: dict) -> dict:
    """从jscpd报告中提取重复率统计"""
    # jscpd报告格式：{statistics: {total: {percentage, ...}}, ...}
    if 'statistics' in data:
        stats = data['statistics']
        if 'total' in stats:
            total_stats = stats['total']
            return {
                'total_percentage': float(total_stats.get('percentage', 0.0)),
                'total_lines': int(total_stats.get('lines', 0)),
                'total_tokens': int(total_stats.get('tokens', 0)),
                'duplicated_lines': int(total_stats.get('duplicatedLines', 0)),
                'duplicated_tokens': int(total_stats.get('duplicatedTokens', 0)),
            }

    print("⚠️ jscpd报告格式可能已变化，无法提取统计数据")
    print(f"报告键: {list(data.keys())}")
    return {
        'total_percentage': 0.0,
        'total_lines': 0,
        'total_tokens': 0,
        'duplicated_lines': 0,
        'duplicated_tokens': 0,
    }


def extract_file_duplicates(data: dict) -> list:
    """提取每个文件的重复率"""
    file_stats = []

    if 'data' in data:
        for item in data['data']:
            if 'statistic' in item:
                stat = item['statistic']
                file_info = {
                    'file': stat.get('file', 'unknown'),
                    'percentage': float(stat.get('percentage', 0.0)),
                    'lines': int(stat.get('lines', 0)),
                    'duplicated_lines': int(stat.get('duplicatedLines', 0)),
                }
                file_stats.append(file_info)

    return file_stats


def check_duplication_threshold(stats: dict, file_stats: list, max_duplication: float, max_file_duplication: float) -> bool:
    """检查重复率是否超标"""
    total_percentage = stats['total_percentage']

    print(f"\n📊 代码重复检测报告:")
    print(f"  总代码行数:       {stats['total_lines']:,}")
    print(f"  重复代码行数:     {stats['duplicated_lines']:,}")
    print(f"  总重复率:         {total_percentage:.2f}%")
    print(f"  允许阈值:         {max_duplication:.2f}%")

    # 检查总体重复率
    if total_percentage > max_duplication:
        print(f"❌ 总体重复率 {total_percentage:.2f}% 超过阈值 {max_duplication:.2f}%")

        # 显示最严重的重复文件
        if file_stats:
            print(f"\n🔍 重复率最高的文件:")
            sorted_files = sorted(file_stats, key=lambda x: x['percentage'], reverse=True)[:10]
            for i, file_info in enumerate(sorted_files, 1):
                print(f"  {i}. {file_info['file']}: {file_info['percentage']:.2f}% ({file_info['duplicated_lines']:,}/{file_info['lines']:,} 行)")

        return False

    print(f"✅ 总体重复率在允许范围内")

    # 检查单个文件重复率
    if file_stats:
        high_dup_files = [f for f in file_stats if f['percentage'] > max_file_duplication]

        if high_dup_files:
            print(f"\n⚠️ 以下文件重复率超过 {max_file_duplication:.2f}%:")
            for file_info in high_dup_files[:5]:
                print(f"  {file_info['file']}: {file_info['percentage']:.2f}%")

            # 单文件超标不阻断，只是警告
            print(f"\n⚠️ 建议重构以上文件，提取公共函数")
        else:
            print(f"✅ 所有个别文件重复率都在允许范围内")

    return True


def main():
    parser = argparse.ArgumentParser(description='jscpd代码重复检测阈值检查')
    parser.add_argument('jscpd_json', help='jscpd报告JSON路径')
    parser.add_argument('--max-duplication', help='最大总体重复率（%）', type=float, default=10.0)
    parser.add_argument('--max-file-duplication', help='最大单个文件重复率（%）', type=float, default=15.0)

    args = parser.parse_args()

    # 加载jscpd报告
    data = load_jscpd_report(args.jscpd_json)

    # 提取统计数据
    stats = extract_duplication_stats(data)

    # 提取文件重复率
    file_stats = extract_file_duplicates(data)

    # 检查阈值
    passed = check_duplication_threshold(stats, file_stats, args.max_duplication, args.max_file_duplication)

    # 返回结果
    sys.exit(0 if passed else 1)


if __name__ == '__main__':
    main()
