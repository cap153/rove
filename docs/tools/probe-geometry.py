#!/usr/bin/env python3
"""截图几何测量：把一张 Rove 截图量成「内容列簇 + 横向滚动条」。

配合 probe-window.ps1 用。起因是多列视图里肉眼判断「右边空了一截还是没空」
根本看不准：背景是纯色，空白和内容在缩略图上几乎一样。所以直接把图拆成
逐列的「非背景像素数」，得到内容从哪开始、到哪结束，以及滚动条滑块的位置/
宽度 —— 「内容右边界 < 窗口右边界」就是真空档，「滑块没到轨道右端」就是
没滚到底。

依赖：python3 + ImageMagick（`magick` / `identify`）。不依赖 PIL。

用法：
    python3 docs/tools/probe-geometry.py C:\\Users\\captain\\Downloads\\ptest_b.png
    python3 docs/tools/probe-geometry.py a.png b.png     # 多张，逐张打印
"""
import collections
import subprocess
import sys

# 文件区起点（避开左侧栏）：默认 340；可用 --x0 覆盖。
DEFAULT_X0 = 340


def load(path):
    size = subprocess.run(
        ["identify", "-format", "%w %h", path], capture_output=True, check=True
    ).stdout.split()
    w, h = int(size[0]), int(size[1])
    buf = subprocess.run(
        ["magick", path, "-depth", "8", "rgb:-"], capture_output=True, check=True
    ).stdout
    return w, h, buf


def measure(path, x0=DEFAULT_X0):
    w, h, buf = load(path)

    def px(x, y):
        i = (y * w + x) * 3
        return buf[i], buf[i + 1], buf[i + 2]

    y0, y1 = int(h * 0.16), h - 100

    hist = collections.Counter()
    for y in range(y0, y1, 4):
        for x in range(x0, w, 4):
            hist[px(x, y)] += 1
    bg = hist.most_common(1)[0][0]

    clusters, cur = [], None
    for x in range(x0, w):
        n = 0
        for y in range(y0, y1, 2):
            c = px(x, y)
            if max(abs(c[i] - bg[i]) for i in range(3)) > 22:
                n += 1
        if n >= 3:
            cur = [x, x] if cur is None else [cur[0], x]
        else:
            if cur and cur[1] - cur[0] >= 5:
                clusters.append(tuple(cur))
            cur = None
    if cur and cur[1] - cur[0] >= 5:
        clusters.append(tuple(cur))

    # 横向滚动条：在底部 220 行里找「一段 ≥30px、颜色均匀、且那一行其余部分
    # 全是背景」的横条。不写死灰度阈值：滑块颜色随主题变（深色主题里它只比
    # 背景亮一点点），按 bg 做差值判断更稳。
    def nonbg(c):
        return max(abs(c[i] - bg[i]) for i in range(3)) > 10

    thumb = None
    for y in range(h - 1, max(0, h - 220), -1):
        runs = []
        start = None
        for x in range(w):
            if nonbg(px(x, y)):
                start = x if start is None else start
            else:
                if start is not None and x - start >= 30:
                    runs.append((start, x - 1))
                start = None
        if start is not None and w - start >= 30:
            runs.append((start, w - 1))
        for a, b in runs:
            mid = px((a + b) // 2, y)
            uniform = all(
                max(abs(px(x, y)[i] - mid[i]) for i in range(3)) <= 6
                for x in range(a + 2, b - 1, 7)
            )
            # 滑块之外那一行必须是纯背景（否则可能是文件名行）
            outside = sum(1 for x in range(0, w, 5) if nonbg(px(x, y))) - (b - a) // 5
            if uniform and outside <= max(3, w // 60):
                thumb = (y, (a, b))
                break
        if thumb:
            break

    # 竖向滚动条：从右往左找「最长的一段非背景竖条」（滑块本体，不连轨道）。
    def nonbg2(c):
        return max(abs(c[i] - bg[i]) for i in range(3)) > 12

    vthumb = None
    for x in range(w - 1, max(0, w - 40), -1):
        runs, st = [], None
        for y in range(int(h * 0.16), h - 110):
            if nonbg2(px(x, y)):
                st = y if st is None else st
            else:
                if st is not None and y - st >= 20:
                    runs.append((st, y - 1))
                st = None
        if st is not None and h - 110 - st >= 20:
            runs.append((st, h - 111))
        if runs:
            vthumb = (x, runs[0])
            break

    return {
        "path": path,
        "vthumb": vthumb,
        "size": (w, h),
        "bg": bg,
        "clusters": clusters,
        "content_right": clusters[-1][1] if clusters else None,
        "thumb": thumb,
    }


def main(argv):
    x0 = DEFAULT_X0
    paths = []
    for a in argv[1:]:
        if a.startswith("--x0="):
            x0 = int(a.split("=", 1)[1])
        else:
            paths.append(a)
    if not paths:
        print(__doc__.strip().splitlines()[0])
        print("usage: probe-geometry.py [--x0=340] shot.png [shot2.png ...]")
        return 2
    for p in paths:
        m = measure(p, x0)
        w, h = m["size"]
        right = m["content_right"]
        gap = (w - right) if right else None
        print(f"== {p}  {w}x{h}  bg={m['bg']}")
        print(f"   内容簇 {len(m['clusters'])} 个，最右内容 x={right}（距窗口右边界 {gap}px）")
        if m["clusters"]:
            print(f"   首簇 {m['clusters'][0]}  末簇 {m['clusters'][-1]}")
        if m["vthumb"]:
            x, (a, b) = m["vthumb"]
            print(f"   竖向滚动条 x={x} 滑块 y={a}..{b}（高 {b - a + 1}）")
        if m["thumb"]:
            y, (a, b) = m["thumb"]
            print(f"   横向滚动条 y={y} 滑块 x={a}..{b}（宽 {b - a + 1}）")
        else:
            print("   横向滚动条：未找到（可能没有可滚内容）")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
