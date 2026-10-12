# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 b 项终判（M 饱和=架构地板，关闭）+ M env 口入库
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**b 项修法为 m=16 或 8bit 码本（内存×2/×2），预判收益 rerank +2~4pt 仍难独力达门，b+c 组合或为终解，每轮 ~3.3h 夜巡节奏待续**"
new = "**b 项已试毕并关闭（2026-10-13）**：先纠登记册前误写——DiskANN 侧码本实际是 num_subspaces=dim/4=32、sub_dim=4、256 中心/段（8bit 单字节码），非 ivf_pq 的 m=8。M 诊断口（SIFT1M_DISKANN_M，index.rs new_in_memory）probe 实证生效（env=Some(\"64\")→num_subspaces=64）后 20k/100k 双规模与 M=32 **逐位一致零变化**（20k 纯 PQ 90.97/rerank 93.99；100k 纯 PQ 74.92/rerank 90.46；build 时长 +38% 证明确实重训了码本）。物理解释：总码长 bits=M×8 不变时量化误差 MSE 量级不变（M 加倍×每段误差减半相抵）——教科书结论，M 是码字分配维度不是总精度。**b 项真修法=突破单字节码架构（16bit 码字或 OPQ 旋转），超出参数面属新战役**。剩 c 项（optimize_rounds=3/两段式 L_build）单杠杆独跑，预期 +1~3pt 也难达门——**🟢-6 终局预判：当前 PQ 单字节架构下 1M rerank 天花板 ≈80~82%，0.85 门需架构级改造（16bit 码/OPQ/SSD 两级索引），登记为长期战役不动现役代码**"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('b-lever closed (architectural floor)')
