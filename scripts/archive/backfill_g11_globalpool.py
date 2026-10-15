# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-11 RobustPrune 全局候选池终判（路径①关闭）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = '搜索侧实验全规模分钟级'
new = ('搜索侧实验全规模分钟级。'
 '**🟢-11 RobustPrune 全局候选池终判（2026-10-15，SIFT1M_DISKANN_GLOBAL_POOL env 口，默认关）**：'
 '修真缺陷——optimize_neighbors 候选池只取 search_full 贪心结果，random_init 随机长程边第一轮被近点顶掉后永久丢失'
 '（后续轮候选全为搜索产物）；论文 Algorithm 1 口径候选池=当前邻居∪搜索结果并集。'
 '**判决：@100k rerank 98.61→98.65（+0.04）/ 纯 PQ 79.56→79.59；@1M（build 11801s）rerank 79.73→79.89（+0.16）/ 纯 PQ 61.62→61.76'
 '——双尺度无实质增益，路径①关闭**。鉴别诊断价值：并集池救不了 ⇒ 长程边不是选择期丢失而是**从未被建图搜索发现**'
 '（贪心视野在 1M 无跨盆地候选原料，池再全也无米下锅）。破局收敛更新：路径①（候选池）已关闭，'
 '剩②多起点分片建图+merge 显式跨片边（建图器重写量级）③SSD 两级架构（compressed-data-first 布局）。'
 'GLOBAL_POOL 口保留（正收益方向但幅度 <0.2pt，默认关）')
assert old in s, 'anchor missing'
s = s.replace(old, new, 1)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('G11 verdict finalized')
