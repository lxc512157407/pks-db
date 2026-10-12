# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 第四域 a 项终判（池 40x 零变化，a 关闭）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "按成本 b<a<c 排序待续"
new = "按成本 b<a<c 排序待续。**a 已试毕（os=40+L=600+R=96，1M 全量，build 11905s）：纯 PQ 62.03 / rerank 80.37——与 os=20 逐位一致零变化，QPS 273→178 纯亏，a 项关闭**（beam 600 深域候选不含新增合格近邻，L 饱和结论获双重实验确证；测试侧新增 SIFT1M_DISKANN_OS env 诊断口随本轮入库）。剩 4.6pt 仅余 b（码本 m=8×4bit 量化地板——纯 PQ 62% 封顶为其投影，rerank 上限=62%+池内真值密度）与 c（optimize_rounds=3/两段式 L_build）；**b 项修法为 m=16 或 8bit 码本（内存×2/×2），预判收益 rerank +2~4pt 仍难独力达门，b+c 组合或为终解，每轮 ~3.3h 夜巡节奏待续**"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('a-lever closed, backfilled')
