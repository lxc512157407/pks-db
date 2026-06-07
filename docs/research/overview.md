# 前沿研究方向

基于 SIGMOD'25 / ICDE'25 / VLDB'25 最新论文的研究方向。

## v1.1 — Adaptive Quotient Filter + 近似查询

| 方向 | 论文 | 价值 |
|:---|:---|:---|
| Adaptive Quotient Filter | SIGMOD'25 AQF | 替换 Bloom Filter，动态扩容 + 对抗性保证 |
| 近似查询引擎 | ICDE'25 + SIGMOD'25 | 牺牲 5% 精度换取 10x 速度 |

## v1.2 — 文本去重 + Graph Stream

| 方向 | 论文 | 价值 |
|:---|:---|:---|
| One Permutation Hashing | SIGMOD'25 OPH | 文本去重空间优化 |
| HourglassSketch | ICDE'25 | 图流摘要 |

## v1.3 — 混合索引 + 自动调优

| 方向 | 论文 | 价值 |
|:---|:---|:---|
| ALT-Index | ICDE'25 | ART + Learned Index 混合 |
| CAMAL | SIGMOD'25 | LSM-Tree 主动学习调优（有开源代码） |

## v1.4 — 知识图谱推理

| 方向 | 论文 | 价值 |
|:---|:---|:---|
| Atom | SIGMOD'25 | 嵌入式知识图谱推理 |

## v2.0 — GPU 列存

| 方向 | 论文 | 价值 |
|:---|:---|:---|
| L3 | SIGMOD'26 (清华) | GPU-Native 列存加速 |
