# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 c 项终判（rounds 不动点，关闭）+ 参数面战役收官
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "剩 c 项（optimize_rounds=3/两段式 L_build）单杠杆独跑，预期 +1~3pt 也难达门——**🟢-6 终局预判：当前 PQ 单字节架构下 1M rerank 天花板 ≈80~82%，0.85 门需架构级改造（16bit 码/OPQ/SSD 两级索引），登记为长期战役不动现役代码**"
new = "剩 c 项（optimize_rounds=3/两段式 L_build）单杠杆独跑，预期 +1~3pt 也难达门——**c 项已试毕关闭（2026-10-13，SIFT1M_DISKANN_ROUNDS env 口入库）：rounds=4 @100k 与 rounds=2 召回逐位一致（74.92/90.46）但 build 280→364s（+30% 证明确实多跑两轮）——图在第 2 轮后到不动点**（两段式 alpha 1.0→1.2 两轮恰好覆盖局部+长程，第 3+ 轮 1.2 pass 无新边可换，纯烧 CPU）。**参数面战役至此全部杠杆试毕收官（八杠杆终账）：搜索深度+10.9/建图深度+8/全精度选边+1.9/两段式alpha+7.6/R96+16.9/L600+0.65/池40x=0/M64=0/rounds4=0；42.47%→80.37%（+37.9pt）。🟢-6 终局判定：当前 PQ 单字节架构下 1M rerank 天花板 ≈80~82%，0.85 门需架构级改造（16bit 码字/OPQ 旋转/SSD 两级索引），登记为长期战役不动现役代码**；测试门维持 0.85 红态=诚实暴露架构缺口"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('c-lever closed; parameter campaign concluded')
