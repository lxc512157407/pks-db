# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 组合终判回填（两段式+R=96 @1M = 79.72%，未达门差 5.3pt）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**组合终审（两段式 + R=96，1M 全量）进行中**，结果回填本行；预期：100k 两杠杆独立叠加（+7.6 与 +10.2 的量级）→ 1M 62.83% 基础上 R=96 若等效贡献 +10~15pt 可冲击 0.85 门 | 根修①②+实验①（alpha 两段式）+实验② env 口已合；R 生产默认值改动待组合终审定档（96 vs 128，取舍挂 QPS/build 证据） | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 夜巡口径红=现状即锚，实验① 62.83% 已录） |"
new = "**组合终判已出（两段式 + R=96，1M 全量，build 11051s）：纯 PQ 61.63% / rerank 79.72%——vs 实验①基线 62.83% 再 +16.9pt，vs 战役原点 42.47% 累计 +37.3pt，距 0.85 门差 5.3pt，未收口但趋势收敛**。QPS 819（R=64 档 1179 的 69%，R 增大搜索邻接遍历代价）；build 11051s（R=64 档 7974s 的 1.39 倍）。战役四层杠杆终账：搜索深度(🟠-4)+10pt / 建图深度(根修①)+8pt / PQ→全精度选边(根修②)+1.9pt / 两段式 alpha(实验①)+7.6pt / R=64→96(实验②组合)+16.9pt。剩余 5.3pt 研判（按成本收益序）：①L 搜索深度 300→600（零 build 代价，纯搜索侧，QPS 减半量级——最便宜先试）；②R=128（100k 曲线 +1.2pt 且 build 再 ×1.4）；③optimize_rounds 2→3。R 生产默认值裁定：**维持 64 不动**（1M 未达门不足以背书翻倍 build 成本为默认；R=96 经 env 口按需启用，场景=召回优先且可承受 build/QPS 代价），此裁定待剩余杠杆出数后复核 | 根修①②+实验①+实验②env 口已合（全部口径零回退）；1M 79.72% 未达 0.85 门，剩 5.3pt 三杠杆待试 | crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs::test_sift1m_diskann_recall（100k 冒烟绿；1M 口径 79.72% 已录——红=现状即锚） |"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('combo verdict backfilled')
