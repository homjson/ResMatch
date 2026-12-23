#!/usr/bin/env python3
"""生成 ResMatch 的图标资源。

图形为「四角取景框 + 水平双向箭头」：
- crates/resmatch-gui/assets/app.ico：深色圆角底 + 白色图形，含 16~256 多尺寸
- crates/resmatch-gui/assets/tray-alpha.bin：32×32 单通道透明度蒙版，托盘按状态着色

依赖 Pillow：python -m pip install pillow
"""

from __future__ import annotations

import math
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

# 逻辑画布为 256×256，放大 4 倍绘制后缩回，获得平滑边缘
SIZE = 256
SS = 4
S = SIZE * SS

BG = (24, 24, 27, 255)      # 应用图标底色 #18181b
FG = (250, 250, 250, 255)   # 应用图标图形色 #fafafa

STROKE = 24                 # 图形线宽（逻辑坐标）
RADIUS = 26                 # 取景框圆角半径
BRACKET = [(88, 38), (64, 38), (38, 64), (38, 88)]  # 左上角折线（含圆角前的直段端点）

OUT_DIR = Path(__file__).resolve().parent.parent / "crates" / "resmatch-gui" / "assets"
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]


def sc(value: float) -> int:
    return int(round(value * SS))


def thick_polyline(draw: ImageDraw.ImageDraw, points: list[tuple[float, float]]) -> None:
    """绘制带圆角端点与圆角连接的粗折线。"""
    pts = [(sc(x), sc(y)) for x, y in points]
    width = sc(STROKE)
    radius = width / 2
    for (x1, y1), (x2, y2) in zip(pts, pts[1:]):
        draw.line([(x1, y1), (x2, y2)], fill=255, width=width)
    for x, y in pts:
        draw.ellipse([x - radius, y - radius, x + radius, y + radius], fill=255)


def top_left_bracket() -> Image.Image:
    """左上角取景框折线：端点 → 圆角 → 端点。"""
    layer = Image.new("L", (S, S), 0)
    draw = ImageDraw.Draw(layer)

    # 圆角弧：圆心 (64, 64)，从上方 (64, 38) 逆时针到左侧 (38, 64)
    cx, cy, r = 64, 64, RADIUS
    arc = []
    for i in range(25):
        theta = math.radians(-90 - 90 * i / 24)
        arc.append((cx + r * math.cos(theta), cy + r * math.sin(theta)))

    points = [(88, 38), *arc, (38, 88)]
    thick_polyline(draw, points)
    return layer


def bracket_mask() -> Image.Image:
    """四个角的取景框。"""
    tl = top_left_bracket()
    tr = tl.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
    bl = tl.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
    br = tl.transpose(Image.Transpose.ROTATE_180)
    mask = ImageChops.lighter(ImageChops.lighter(tl, tr), ImageChops.lighter(bl, br))
    return mask


def arrow_mask() -> Image.Image:
    """水平双向箭头。"""
    layer = Image.new("L", (S, S), 0)
    draw = ImageDraw.Draw(layer)
    thick_polyline(draw, [(82, 128), (174, 128)])
    thick_polyline(draw, [(104, 106), (82, 128), (104, 150)])
    thick_polyline(draw, [(152, 106), (174, 128), (152, 150)])
    return layer


def glyph_mask() -> Image.Image:
    return ImageChops.lighter(bracket_mask(), arrow_mask())


def rounded_bg() -> Image.Image:
    """深色圆角方形底。"""
    layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    radius = sc(SIZE * 0.225)  # 22.5% 圆角，接近 Windows 11 图标规范
    draw.rounded_rectangle([0, 0, S - 1, S - 1], radius=radius, fill=BG)
    return layer


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)

    mask = glyph_mask()

    # 应用图标：底色 + 白色图形
    icon = rounded_bg()
    fg = Image.new("RGBA", (S, S), FG)
    fg.putalpha(mask)
    icon = Image.alpha_composite(icon, fg)

    icon_256 = icon.resize((256, 256), Image.Resampling.LANCZOS)
    ico_path = OUT_DIR / "app.ico"
    icon_256.save(ico_path, format="ICO", sizes=[(s, s) for s in ICO_SIZES])

    # 托盘蒙版：裁到图形边界并留少量边距，让 32×32 下图形尽量大
    bbox = mask.getbbox()
    margin = int(S * 0.035)
    box = (
        max(0, bbox[0] - margin),
        max(0, bbox[1] - margin),
        min(S, bbox[2] + margin),
        min(S, bbox[3] + margin),
    )
    tray = mask.crop(box).resize((32, 32), Image.Resampling.LANCZOS)
    (OUT_DIR / "tray-alpha.bin").write_bytes(tray.tobytes())

    print(f"已生成 {ico_path} ({ico_path.stat().st_size} 字节)")
    print(f"已生成 {OUT_DIR / 'tray-alpha.bin'}")


if __name__ == "__main__":
    main()
