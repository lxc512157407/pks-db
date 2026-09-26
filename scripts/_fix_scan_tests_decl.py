# -*- coding: utf-8 -*-
"""split_pax_table_scan 的后处理：mod.rs 测试声明对齐实际文件。"""
import pathlib

d = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\pax_table_scan")
mp = d / "mod.rs"
mt = mp.read_text(encoding="utf-8")
actual = sorted(f.stem for f in d.glob("*_tests.rs"))
dyn = "\n".join("#[cfg(test)]\nmod %s;" % n for n in actual)
import re
mt = re.sub(r"#[cfg\(test\)]\nmod scan_probe_tests;\n#[cfg\(test\)]\nmod scan_gather_tests;\n#[cfg\(test\)]\nmod scan_more_tests;", dyn, mt)
mp.write_text(mt, encoding="utf-8")
print("decls:", actual)
