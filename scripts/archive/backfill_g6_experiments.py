# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 行回填实验①②中场数据（组合终审待补）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "下一战役入口：按 ①→③ 顺序实验（每轮 ~2.2h 夜巡） | 根修①②已合且保留（100k 口径双升不回退）；1M 未达门，算法层缺口另立战役 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，终判 55.26% 已录） |"
new = "下一战役入口：按 ①→③ 顺序实验（每轮 ~2.2h 夜巡）——**实验①②已执行（中场数据，2026-10-12）**：①两段式 alpha 调度（首轮 1.0 收紧局部边/后续 1.2，论文 Algorithm 2 口径，optimize_neighbors 覆写实现）——100k：rerank 88.45→90.46（+2pt）/ 纯 PQ +1pt / build 反快 11%；**1M：rerank 55.26→62.83（+7.6pt）/ 纯 PQ 46.72→52.42——收益随规模放大，局部边质量在 1M 更稀缺的直接佐证**。②R 提档敏感性曲线（100k，新增 SIFT1M_DISKANN_R env 诊断口）：R=64→96 rerank 88.45→98.61（+10.2pt，最大杠杆）/ R=128→99.79（边际 +1.2pt 递减），build 280→611→869s 近线性；甜蜜点 R=96（质量/成本平衡，QPS 反超 R=128 5%）。**组合终审（两段式 + R=96，1M 全量）进行中**，结果回填本行；预期：100k 两杠杆独立叠加（+7.6 与 +10.2 的量级）→ 1M 62.83% 基础上 R=96 若等效贡献 +10~15pt 可冲击 0.85 门 | 根修①②+实验①（alpha 两段式）+实验② env 口已合；R 生产默认值改动待组合终审定档（96 vs 128，取舍挂 QPS/build 证据） | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，实验① 62.83% 已录） |"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('exp1+exp2 midterm backfilled')
