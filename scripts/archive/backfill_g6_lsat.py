# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 L 杠杆饱和终判回填（L=600 仅 +0.65pt，杠杆关闭）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "剩余 5.3pt 研判（按成本收益序）：①L 搜索深度 300→600（零 build 代价，纯搜索侧，QPS 减半量级——最便宜先试）；②R=128（100k 曲线 +1.2pt 且 build 再 ×1.4）；③optimize_rounds 2→3。R 生产默认值裁定：**维持 64 不动**（1M 未达门不足以背书翻倍 build 成本为默认；R=96 经 env 口按需启用，场景=召回优先且可承受 build/QPS 代价），此裁定待剩余杠杆出数后复核"
new = "剩余 5.3pt 研判（按成本收益序）：①L 搜索深度 300→600（零 build 代价，纯搜索侧，QPS 减半量级——最便宜先试）；②R=128（100k 曲线 +1.2pt 且 build 再 ×1.4）；③optimize_rounds 2→3。**①已试毕（L=600+R=96，1M 全量，build 11552s）：纯 PQ 62.03 / rerank 80.37——vs L=300 仅 +0.65pt，QPS 819→273 腰斩，L 杠杆在 1M 已饱和关闭**（搜索 beam 已能触达图的可达域，加深无新候选可挖）。R 生产默认值裁定：**维持 64 不动**（1M 未达门不足以背书翻倍 build 成本为默认；R=96 经 env 口按需启用，场景=召回优先且可承受 build/QPS 代价），此裁定待剩余杠杆出数后复核。剩 4.6pt 归因收敛：搜索侧两杠杆（深度/beam）+建图侧两杠杆（全精度/alpha 调度）+R 已全部试毕，残余缺口指向**未被三杠杆覆盖的第四域**：a) rerank 池 over_sample=20x 在 R=96 图上的覆盖上限（候选池维度，🟢-7 同型问题的 diskann 版）；b) PQ 码本 m=8×4bit 在 1M 档的量化误差地板（纯 PQ 62% 封顶即其投影）；c) optimize_rounds=3 或两段式 L_build 加深（论文迭代至收敛口径）——按成本 b<a<c 排序待续"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('L saturation verdict backfilled')
