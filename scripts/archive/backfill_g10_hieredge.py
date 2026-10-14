# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-10 层级图边终判（入口论定谳，破局终判）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = '唯一剩路径=层级图边：medoid 间真建边（上层稀疏图）承接同一 cluster_medoids 基建， 🟢-10 立项'
new = ('唯一剩路径=层级图边：medoid 间真建边（上层稀疏图）承接同一 cluster_medoids 基建， 🟢-10 立项。'
 '**🟢-10 层级图边终判（2026-10-15，SIFT1M_DISKANN_HIER_EDGE + SIFT1M_DISKANN_K_UPPER env 口）**：'
 'medoid 间真建边（top-K=16 最近 medoid 双向对称化，构建 0.1s）+ 查询两阶段（上层贪心走路→底层束）。'
 '**@1M/R=96（缓存图）：rerank 79.93 / 纯 PQ 61.80——与 🟢-9 线性扫逐位一致**'
 '（上层贪心与线性扫同终点：C=1000 尺度线性扫本就精确，且 medoid 尺度的长程边不改变底层束可达域）。'
 '**层级图战役（🟢-8/9/10 三连）全终账：入口论三级形态（静态散布/动态定位/上层图贪心）+ 上层通路全部判负'
 '——1M 缺口定谳为底层图边结构本身**（贪心建图在 1M 无跨盆地边，任何入口策略都救不了束内断路）。'
 '**破局终判：真长程边必须在底层建图时注入**——①Vamana 论文 RobustPrune 全局候选池口径（建图搜索混合远近候选）'
 '②多起点建图（分片建后 merge，跨片边显式保留）③SSD 两级架构（compressed-data-first，缓存感知布局）。'
 '三路径均属重写建图器量级，56-🟢-6~10 参数/搜索/层级三战役全部收官，1M 现役口径定格 80.37%（u8+R96），新战役待立项。'
 '基建复利：100k+1M 双缓存图 + 十二个 env 诊断口（R/L/OS/ROUNDS/CENT/M/OPQ/TRAIN_SAMPLE/REFINE/ENTRIES/HIER/HIER_EDGE/K_UPPER），'
 '搜索侧实验全规模分钟级')
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('G10 verdict finalized')
