# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 行 1M 终判回填（全精度建图 55.26%，未收口）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "根修②已落地（4647cde15）：optimize_neighbors 全精度选边（search_full + alpha_select_full 镜像 PQ 版结构，距离换 distance()；build 持 all_vecs 512MB 至建图尾）；100k 三连升 rerank 87.56→88.04（根修①）→88.45（本修），build 220→313s 可接受。1M 全量考场待补跑：环境连环劫（0:05 系统重启杀首轮进程事件 6006→Git Bash PATH 丢失真身 D:\\Git→E 盘重编被 bm25 WIP 中途态 E0624 拦：limit_aware_budgets 私有但 tests 调，非本改动）；待 bm25 收口后补跑回填本行 | 部分修复保留（根修①+②已合，零回退）；1M 终判待补跑 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，待补跑） |"
new = "根修②已落地（4647cde15）：optimize_neighbors 全精度选边（search_full + alpha_select_full 镜像 PQ 版结构，距离换 distance()；build 持 all_vecs 512MB 至建图尾）；100k 三连升 rerank 87.56→88.04（根修①）→88.45（本修）。**1M 全量终判（补跑完成，build 7812s）：纯 PQ 46.08→46.72% / rerank 53.41→55.26%——全精度选边仅 +1.9pt，显著低于 100k 口径收益（+0.4~0.9pt 同量级但此处应更显著），两根修在 1M 档均已到收益天花板，离 0.85 门仍远，本项未收口**。归因升级（第 4 层）：PQ 选边误差已排除为主矛盾（全精度后仅 +1.9pt）；剩余缺口指向 Vamana 算法层结构性差距——对照论文侧：①缺 RobustNeighborHeuristic 的两段式 prune（先不控度深选后剪枝，先控度选后补 alpha pass 是替代不是等价）；②R=64 在 1M 档可能不足（论文 1M 通常 R=64~96 配 L 更深）；③optimize_rounds=2 或不足（论文迭代至收敛）。下一战役入口：按 ①→③ 顺序实验（每轮 ~2.2h 夜巡） | 根修①②已合且保留（100k 口径双升不回退）；1M 未达门，算法层缺口另立战役 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，终判 55.26% 已录） |"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('g6 final verdict backfilled')
