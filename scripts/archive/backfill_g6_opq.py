# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 架构战役 OPQ 首战终判（负收益，简化路线关闭）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "0.85 门需架构级改造（16bit 码字/OPQ 旋转/SSD 两级索引），登记为长期战役不动现役代码**；测试门维持 0.85 红态=诚实暴露架构缺口"
new = "0.85 门需架构级改造（16bit 码字/OPQ 旋转/SSD 两级索引），登记为长期战役不动现役代码**；测试门维持 0.85 红态=诚实暴露架构缺口。**架构战役 OPQ 首战已试毕（2026-10-13）：负收益关闭简化路线**——纯 Rust 自研 Jacobi 特征分解（修三 bug：in-place 交叉污染/消元角分母反号 aqq−app/PCA≠均衡需重排），PCA+随机置换与 PCA+蛇形配对两策略 @100k 纯 PQ 一致劣化 74.92→68.31/68.67（rerank 90.46 持平，rerank 池兜底）；归因：SIFT 各维近似各向同性（原始切维已均衡），旋转破坏维度局部性使各段 kmeans 簇结构变差——旋转类方法（含完整 OPQ 交替优化，同地基）对 SIFT 无收益。代码保留默认关闭（rotation=None，serde 兼容），SIFT1M_DISKANN_OPQ env 口留诊断；OPQ 三单测+diskann 35 测绿+默认路径逐位一致回归已证。**架构战役剩余路径：16bit 码字（每段两字节 65536 质心，内存×2）与 SSD 两级（布局改造）**，均为大改造按长期战役节奏"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('OPQ first battle verdict backfilled')
