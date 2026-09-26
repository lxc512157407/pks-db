"""扫 untracked *tests*.rs 的括号平衡（字面量感知），报断尾文件。"""
import pathlib
import re
import subprocess

CHAR_RE = re.compile(r"'(?:[^'\\]|\\.)'")
STR_RE = re.compile(r'"(?:[^"\\]|\\.)*"')
COMMENT_RE = re.compile(r"//[^\n]*$")


def balance(text):
    depth = 0
    for line in text.split("\n"):
        s = STR_RE.sub('""', line)
        s = CHAR_RE.sub("''", s)
        s = COMMENT_RE.sub("", s)
        depth += s.count("{") - s.count("}")
    return depth


def main():
    rs = subprocess.run(
        ["git", "status", "--porcelain"], capture_output=True, text=True, cwd="."
    )
    untracked = set()
    for line in rs.stdout.splitlines():
        if line.startswith("?? ") and line[3:].strip().endswith(".rs"):
            pp = pathlib.Path(line[3:].strip())
            if pp.is_dir():
                untracked.update(
                    str(f).replace("\\", "/") for f in pp.rglob("*.rs")
                )
            else:
                untracked.add(line[3:].strip().replace("\\", "/"))
    print("untracked .rs files:", len(untracked))
    for u in sorted(untracked):
        text = pathlib.Path(u).read_text(encoding="utf-8", errors="replace")
        depth = balance(text)
        if depth != 0:
            print("%+d %s" % (depth, u))


if __name__ == "__main__":
    main()
