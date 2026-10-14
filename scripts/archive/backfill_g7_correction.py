# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-7 精修终判更正（测量事故自纠：+8.2pt 系对照组污染）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**🟢-7 邻居传播精修终判（2026-10-14，SIFT1M_DISKANN_REFINE env 口）**：NN-descent 思想 2 跳交叉配对+alpha_select 重选，optimize_neighbors 尾部精修轮（默认 0 关）。**@100k/R=96：纯 PQ +4.6pt、rerank 90.46→98.63（+8.2pt，全战役单杠杆最大增益），build 零代价；@1M/R=96：纯 PQ/rerank 全持平（79.86 vs 80.37 微降 0.5）——尺度依赖定档**：100k 域主缺陷=2 跳局部盲区（精修对症），1M 域缺口=更长程图结构（全局连通性/入口单点/长程边），2 跳修补不增量。REFINE 轮数 20k 曲线 1 轮即饱和（1 轮 57s/99.76% = 3 轮 79s/99.76% 逐位一致），加深无益。**精修定性：小语料（≤100k）真实有效杠杆保留 env 口，非 1M 解药；1M 破局仍收敛于长程图结构改造（新战役）**"
new = "**🟢-7 邻居传播精修终判（2026-10-14 初判，2026-10-15 更正——初判系测量事故，自纠）**：NN-descent 思想 2 跳交叉配对+alpha_select 重选，optimize_neighbors 尾部精修轮（默认 0 关）。**初判错误**：声称 @100k/R=96 rerank 90.46→98.63（+8.2pt）——90.46 实为 R=64 口径，被错当 R=96 基线（对照组污染）。**更正后全表**：R=64 默认 90.46（2026-10-15 干净树复验）；R=96 无精修 98.61（真实基线）；R=96+REFINE=1 98.63——**精修净贡献 +0.02pt，全尺度无增益**（1M 域 79.86 vs 80.37 还微降 0.5）。98.61 的真实来源=R 杠杆在 100k 域的显现（1M 域 R=96 为 80.37）。REFINE 轮数 20k 曲线 1 轮即饱和与全尺度无效自洽（2 跳信息在两轮 optimize 已自然传播）。**精修定性：无效杠杆（干净负结果），env 口保留供复现验证；1M 破局仍收敛于长程图结构改造（新战役）。教训入 SOP：跨杠杆对比必须同参数基线，'基线数字'必须当日重测不可凭记忆引用（铁律'先验证再断言'的测量版）**。图缓存基建（🟢-8 战役）在同批实验中就绪：GRAPH_CACHE env 口 + save/load_graph_cache 紧凑二进制（46MB@100k，命中 0.1s 逐位无损），搜索侧杠杆实验从 ~550s/轮降至 ~2s/轮"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('G7 verdict corrected (measurement incident self-correction)')
