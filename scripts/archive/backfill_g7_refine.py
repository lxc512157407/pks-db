# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-7 邻居传播精修终判（100k +8.2pt / 1M 消失，尺度依赖定档）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "1M 档 u16 配置（CENT=65536+TRAIN_SAMPLE=50k）保留 env 口供高纯 PQ 场景 opt-in（1M 纯 PQ 提升 +14.6pt 有独立价值：粗排阶段）"
new = "1M 档 u16 配置（CENT=65536+TRAIN_SAMPLE=50k）保留 env 口供高纯 PQ 场景 opt-in（1M 纯 PQ 提升 +14.6pt 有独立价值：粗排阶段）。**🟢-7 邻居传播精修终判（2026-10-14，SIFT1M_DISKANN_REFINE env 口）**：NN-descent 思想 2 跳交叉配对+alpha_select 重选，optimize_neighbors 尾部精修轮（默认 0 关）。**@100k/R=96：纯 PQ +4.6pt、rerank 90.46→98.63（+8.2pt，全战役单杠杆最大增益），build 零代价；@1M/R=96：纯 PQ/rerank 全持平（79.86 vs 80.37 微降 0.5）——尺度依赖定档**：100k 域主缺陷=2 跳局部盲区（精修对症），1M 域缺口=更长程图结构（全局连通性/入口单点/长程边），2 跳修补不增量。REFINE 轮数 20k 曲线 1 轮即饱和（1 轮 57s/99.76% = 3 轮 79s/99.76% 逐位一致），加深无益。**精修定性：小语料（≤100k）真实有效杠杆保留 env 口，非 1M 解药；1M 破局仍收敛于长程图结构改造（新战役）**"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('refine verdict backfilled')
