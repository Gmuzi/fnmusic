# -*- coding: utf-8 -*-
"""
生成 ui/pinyin-dict.js —— 汉字 -> 无声调全拼 的静态映射表。

用途：第 12 项「搜索过滤」的全拼匹配（输入 zhoujielun 命中「周杰伦」）。
做法：从 GB2312 一级+二级字库（6763 字）出发，用 pinyin-data 的读音表取首个读音，
     去声调后拼成两个对齐的字符串，前端一次性建索引，不依赖任何 npm 包。

用法（需要联网一次）：
    python tools/gen_pinyin.py
输出：
    ui/pinyin-dict.js
"""

import json
import os
import re
import sys
import urllib.request

MIRRORS = [
    "https://cdn.jsdelivr.net/gh/mozillazg/pinyin-data@master/pinyin.txt",
    "https://raw.githubusercontent.com/mozillazg/pinyin-data/master/pinyin.txt",
]
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "ui", "pinyin-dict.js")
CACHE = os.path.join(os.environ.get("TEMP", "."), "pinyin.txt")

TONE = {
    "ā": "a", "á": "a", "ǎ": "a", "à": "a",
    "ē": "e", "é": "e", "ě": "e", "è": "e",
    "ī": "i", "í": "i", "ǐ": "i", "ì": "i",
    "ō": "o", "ó": "o", "ǒ": "o", "ò": "o",
    "ū": "u", "ú": "u", "ǔ": "u", "ù": "u",
    "ǖ": "v", "ǘ": "v", "ǚ": "v", "ǜ": "v", "ü": "v",
    "ń": "n", "ň": "n", "ǹ": "n", "ḿ": "m",
}


def strip_tone(s: str) -> str:
    out = []
    for ch in s:
        out.append(TONE.get(ch, ch))
    return "".join(out).lower()


def gb2312_chars():
    """GB2312 全部汉字（一级 3755 + 二级 3008）"""
    chars = []
    for hi in range(0xB0, 0xF8):
        for lo in range(0xA1, 0xFF):
            try:
                ch = bytes([hi, lo]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if len(ch) == 1:
                chars.append(ch)
    return chars


def load_map():
    if os.path.exists(CACHE) and os.path.getsize(CACHE) > 100000:
        raw = open(CACHE, "r", encoding="utf-8").read()
    else:
        raw = ""
        for u in MIRRORS:
            try:
                raw = urllib.request.urlopen(u, timeout=30).read().decode("utf-8")
                open(CACHE, "w", encoding="utf-8").write(raw)
                break
            except Exception as e:  # 换下一个镜像
                print("mirror failed:", u, e)
        if not raw:
            raise SystemExit("下载失败，请手动把 pinyin.txt 放到 " + CACHE)
    table = {}
    for line in raw.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        m = re.match(r"^U\+([0-9A-Fa-f]{4,6}):\s*([^#]+)", line)
        if not m:
            continue
        cp = int(m.group(1), 16)
        first = m.group(2).split(",")[0].strip()
        if not first:
            continue
        table[cp] = strip_tone(first)
    return table


def main():
    table = load_map()
    chars, pys = [], []
    for ch in gb2312_chars():
        py = table.get(ord(ch), "")
        if not py:
            continue
        chars.append(ch)
        pys.append(py)
    body = (
        "/* 自动生成，请勿手改：python tools/gen_pinyin.py\n"
        " * 数据源 mozillazg/pinyin-data（MIT），覆盖 GB2312 全部 %d 个汉字，取首读音、去声调。 */\n"
        "window.FNM = window.FNM || {};\n"
        "window.FNM.pinyinDict = {\n"
        "  chars: %s,\n"
        "  pinyins: %s\n"
        "};\n"
    ) % (
        len(chars),
        json.dumps("".join(chars), ensure_ascii=False),
        json.dumps(",".join(pys), ensure_ascii=False),
    )
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(body)
    print("chars=%d -> %s (%d bytes)" % (len(chars), OUT, os.path.getsize(OUT)))


if __name__ == "__main__":
    main()