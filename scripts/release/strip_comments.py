"""Remove source comments for the release branch.

Usage: python -I strip_comments.py <root>   (rewrites files under <root> in place)

Tokenizer-aware per language so comment markers inside strings, raw strings,
template literals and char literals survive. Comments that carry meaning are
kept: license/copyright/SPDX notices, `SAFETY:` justifications and tool
directives (eslint, ts, prettier, svelte-ignore, istanbul, c8, vitest/vite).
"""

import re
import sys
from pathlib import Path

KEEP = re.compile(
    r"SAFETY:|SPDX-|[Cc]opyright|[Ll]icen[cs]e|eslint-|@ts-|prettier-ignore|svelte-ignore|istanbul|c8 ignore|@vitest-environment|@vite-ignore|#region|#endregion"
)


def keep(comment: str) -> bool:
    return bool(KEEP.search(comment))


def strip_c_like(src: str, rust: bool) -> str:
    out, i, n = [], 0, len(src)
    prev_sig = ""  # last non-space emitted char, for JS regex detection
    while i < n:
        c = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            j = src.find("\n", i)
            j = n if j < 0 else j
            if keep(src[i:j]):  # keep the whole run of `//` lines (multi-line SAFETY notes)
                while (m := re.match(r"\n[ \t]*//[^\n]*", src[j:])):
                    j += m.end()
                out.append(src[i:j])
            i = j
            continue
        if c == "/" and nxt == "*":
            depth, j = 1, i + 2
            while j < n and depth:
                if rust and src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            text = src[i:j]
            if keep(text):
                out.append(text)
            else:
                out.append("\n" * text.count("\n") if "\n" in text else " ")
            i = j
            continue
        if rust and c in "rb" and re.match(r"(br|r)#*\"", src[i:]):
            m = re.match(r"(br|r)(#*)\"", src[i:])
            close = '"' + m.group(2)
            j = src.find(close, i + m.end())
            j = n if j < 0 else j + len(close)
            out.append(src[i:j])
            i = j
            prev_sig = '"'
            continue
        if c == '"' or (not rust and c in "'`"):
            j = i + 1
            while j < n and src[j] != c:
                if src[j] == "\\":
                    j += 1
                elif c == "`" and src.startswith("${", j):
                    depth, j = 1, j + 2
                    while j < n and depth:
                        depth += {"{": 1, "}": -1}.get(src[j], 0)
                        j += 1
                    continue
                j += 1
            out.append(src[i : j + 1])
            i = j + 1
            prev_sig = c
            continue
        if rust and c == "'":
            m = re.match(r"'(\\.[^']*|[^\\'])'", src[i:])
            if m:  # char literal; otherwise a lifetime, emitted as-is
                out.append(m.group(0))
                i += m.end()
                prev_sig = "'"
                continue
        if not rust and c == "/" and (prev_sig == "" or prev_sig in "(,=:[!&|?{};+-*%<>~^" ):
            m = re.match(r"/(\\.|\[(\\.|[^\]\\\n])*\]|[^/\\\n\[])+/[a-z]*", src[i:])
            if m:
                out.append(m.group(0))
                i += m.end()
                prev_sig = "/"
                continue
        out.append(c)
        if not c.isspace():
            prev_sig = c
        i += 1
    return tidy("".join(out))


def strip_hash(src: str) -> str:
    """TOML: `#` comments outside quoted strings."""
    lines = []
    for line in src.split("\n"):
        q, cut = None, None
        for k, ch in enumerate(line):
            if q:
                if ch == "\\" and q == '"':
                    continue
                if ch == q:
                    q = None
            elif ch in "\"'":
                q = ch
            elif ch == "#":
                cut = k
                break
        if cut is not None and not keep(line[cut:]):
            line = line[:cut]
        lines.append(line)
    return tidy("\n".join(lines))


def strip_sql(src: str) -> str:
    out, i, n = [], 0, len(src)
    while i < n:
        if src[i] == "'":
            j = i + 1
            while j < n and not (src[j] == "'" and src[j + 1 : j + 2] != "'"):
                j += 2 if src[j : j + 2] == "''" else 1
            out.append(src[i : j + 1])
            i = j + 1
        elif src.startswith("--", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            if keep(src[i:j]):
                out.append(src[i:j])
            i = j
        else:
            out.append(src[i])
            i += 1
    return tidy("".join(out))


def strip_svelte(src: str) -> str:
    def block(m: re.Match) -> str:
        return m.group(1) + strip_c_like(m.group(2), rust=False) + m.group(3)

    src = re.sub(r"(<script[^>]*>)(.*?)(</script>)", block, src, flags=re.S)
    src = re.sub(r"(<style[^>]*>)(.*?)(</style>)", block, src, flags=re.S)
    src = re.sub(r"<!--(?!\s*svelte-ignore).*?-->", lambda m: m.group(0) if keep(m.group(0)) else "", src, flags=re.S)
    return tidy(src)


def tidy(src: str) -> str:
    lines = [l.rstrip() for l in src.split("\n")]
    out, blank = [], 0
    for l in lines:
        blank = blank + 1 if l == "" else 0
        if blank <= 1:
            out.append(l)
    return "\n".join(out).strip("\n") + "\n"


HANDLERS = {
    ".rs": lambda s: strip_c_like(s, rust=True),
    ".ts": lambda s: strip_c_like(s, rust=False),
    ".js": lambda s: strip_c_like(s, rust=False),
    ".mjs": lambda s: strip_c_like(s, rust=False),
    ".css": lambda s: strip_c_like(s, rust=False),
    ".svelte": strip_svelte,
    ".sql": strip_sql,
    ".toml": strip_hash,
}


def main(root: str) -> None:
    for path in Path(root).rglob("*"):
        h = HANDLERS.get(path.suffix)
        if h and path.is_file():
            text = path.read_text(encoding="utf-8")
            path.write_text(h(text), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main(sys.argv[1])
