"""GitHub 风格 markdown 标题 slugify（供 mkdocs toc 使用）。

为什么存在：仓库文档的内链锚按 GitHub 口径书写（em-dash `—` 剥除后留下相邻
双连字符 `--`、`/` 剥除留 `--`、中文保留），mkdocs 内置 slugify_unicode 会把
这些符号折叠成单 `-`，导致同一锚在 GitHub 能跳、站点上 404（或反之）。
本函数实现 GitHub 官方锚算法（小写 → 剥标点留字母数字连字符 → 空格转连字符），
mkdocs.yml 的 toc.slugify 指向它后，站点锚与 GitHub 锚完全一致，一处书写两边可跳。

mkdocs.yml 引用方式：
    slugify: !!python/name:scripts.md_slug.github_slugify
（markdown 的 toc 扩展以 slugify(source, separator) 两参调用。）

维护：纯函数无依赖；改算法 = 全站锚 id 变化，改前 grep `](#` 评估影响面。
"""
import unicodedata


def github_slugify(source: str, separator: str = "-") -> str:
    """GitHub 标题锚算法：lower → 剥标点（留 Unicode 字母/数字/连字符）→ 空格转分隔符。"""
    out = []
    for ch in source.strip().lower():
        if ch == " ":
            out.append(separator)
        elif ch == "-":
            out.append("-")
        elif unicodedata.category(ch)[0] in ("L", "N"):
            out.append(ch)
        # 其余（标点/符号/分隔符类）一律剥除 —— 与 GitHub 行为一致：
        # "1. HNSW — 层次图" -> "1-hnsw--层次图"；"查 / 搜" -> "查--搜"
    return "".join(out)
