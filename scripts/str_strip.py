"""字符串剥离器（状态机版，无正则）——bash heredoc 兼容。"""


def make_stripper():
    def sl(line):
        out = []
        mode = None
        i = 0
        while i < len(line):
            ch = line[i]
            if mode:
                out.append(" ")
                if ch == "\\":
                    i += 1
                    if i < len(line):
                        out.append(" ")
                elif ch == mode:
                    mode = None
            else:
                if ch in ('"', "'"):
                    mode = ch
                    out.append(" ")
                else:
                    out.append(ch)
            i += 1
        return "".join(out)
    return sl
