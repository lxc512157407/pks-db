# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 降采样训练判决（铺满即近似无损，1M 训练墙解锁）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "1M 档 65536 质心训练外推 ~24h + 需≥65 万样本铺满——1M 语料恰好够铺，但训练时长不可行，除非 kmeans 降采样训练（设计保留：codebook 只需代表性样本，10 万抽样训练后 encode 全量，未来战役可试）。"
new = "1M 档 65536 质心训练外推 ~24h + 需≥65 万样本铺满——**降采样训练已实现并判决（2026-10-13，SIFT1M_DISKANN_TRAIN_SAMPLE env 口入库）：均匀 stride 抽样训练码本、encode 仍全量。三档代价-质量曲线 @100k/CENT=65536：全量 8580s/纯 PQ 88.93 → 50k 4038s/87.97（−0.96pt，47% 代价）→ 10k 1024s/84.98（−3.95pt，饥饿域）——铺满质心即近似无损成立（50k>65536 可铺），1M 档 16bit 训练墙从 ~24h 解锁至外推 ~11h（50k 抽样常数化，与语料规模无关），冲击 1M 0.85 门的现实路径就绪：u16 码 + TRAIN_SAMPLE=50k + R=96（参数面最优），夜巡单轮可跑**。"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('subsample verdict backfilled')
