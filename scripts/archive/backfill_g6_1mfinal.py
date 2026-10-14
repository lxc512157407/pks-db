# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 1M 终考终账（u16 增益被图覆盖稀释，rerank 持平）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "冲击 1M 0.85 门的现实路径就绪：u16 码 + TRAIN_SAMPLE=50k + R=96（参数面最优），夜巡单轮可跑**。"
new = "冲击 1M 0.85 门的现实路径就绪：u16 码 + TRAIN_SAMPLE=50k + R=96（参数面最优），夜巡单轮可跑**。**1M 终考已跑毕（2026-10-14，24027s build）：纯 PQ 62.03→76.58（+14.6pt，u16 码本增益在 1M 复现）但 rerank 80.37→80.22（持平略降）——判决：1M 域剩的 ~20pt 缺口不在码本精度在图覆盖**（rerank 池 200 候选内真 top-10 数量不足，码本再准也排不出没进池的答案；与 L 饱和/池 40x/rounds 不动点三重零变化自洽——贪心图构建在 1M 尺度已达质量极限）。**🟢-6 战役全终账（2026-10-08~14，六天）：42.47%→80.37%（+37.9pt，u8+R96 现役最优口径）；0.85 门未达，缺口归因链完备=图覆盖（主）+码本精度（已被 u16 排除为主因）；破局路径收敛为图结构改造（SSD 两级/增量精修/merge 图）——新战役立项，本战役收官**。1M 档 u16 配置（CENT=65536+TRAIN_SAMPLE=50k）保留 env 口供高纯 PQ 场景 opt-in（1M 纯 PQ 提升 +14.6pt 有独立价值：粗排阶段）"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('1M final verdict backfilled')
