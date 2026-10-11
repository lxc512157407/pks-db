# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 登记册回填 56-🟢-6 根修②（4647cde15）+ 1M 待跑账
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "修法方向：建图期全精度距离（1M×128×4B=512MB 本机可容）或码本抽样训练+两遍建图；每轮验证成本 ~2h（build 6859s），按夜巡节奏排 | 部分修复保留（l_build 缩放，零回退）；PQ 码空间建图根因未修 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚） |"
new = "根修②已落地（4647cde15）：optimize_neighbors 全精度选边（search_full + alpha_select_full 镜像 PQ 版结构，距离换 distance()；build 持 all_vecs 512MB 至建图尾）；100k 三连升 rerank 87.56→88.04（根修①）→88.45（本修），build 220→313s 可接受。1M 全量考场待补跑：环境连环劫（0:05 系统重启杀首轮进程事件 6006→Git Bash PATH 丢失真身 D:\\Git→E 盘重编被 bm25 WIP 中途态 E0624 拦：limit_aware_budgets 私有但 tests 调，非本改动）；待 bm25 收口后补跑回填本行 | 部分修复保留（根修①+②已合，零回退）；1M 终判待补跑 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，待补跑） |"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('registry backfilled')
