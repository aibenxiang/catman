#!/usr/bin/env python3
"""catman 图标阶段 2：从 candidate_A 构图（白 squircle + 圆形徽标）生成 iconset / icns / ico 与 Tauri 图标。

用法: python3 scripts/build_app_icon.py [--source icon/concepts/candidate_A.png] [--install-only]
输出: icon/final/master_1024.png, icon/final/icon.iconset/*, icon/final/catman.icns,
      gui/src-tauri/icons/*（替换）
"""
import argparse, os, shutil, subprocess, sys
from PIL import Image, ImageDraw, ImageOps

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "icon/concepts/candidate_A.png")
OUT = os.path.join(ROOT, "icon/final")
TAURI_ICONS = os.path.join(ROOT, "gui/src-tauri/icons")
BG = (255, 255, 255, 255)


def make_squircle_mask(size, radius_frac=0.2237):
    m = Image.new("L", (size * 4, size * 4), 0)
    d = ImageDraw.Draw(m)
    r = int(size * 4 * radius_frac)
    d.rounded_rectangle([0, 0, size * 4 - 1, size * 4 - 1], radius=r, fill=255)
    return m.resize((size, size), Image.LANCZOS)


def build_master(src):
    im = Image.open(src).convert("RGB")
    S = im.size[0]
    # 徽标外接框：non-white
    import numpy as np
    a = np.asarray(im).astype(int)
    nz = (a.min(axis=2) < 245)
    ys, xs = np.nonzero(nz)
    cx, cy = (xs.min() + xs.max()) / 2.0, (ys.min() + ys.max()) / 2.0
    r = max(xs.max() - xs.min(), ys.max() - ys.min()) / 2.0
    r_pad = r + 6  # 留一点抗锯齿边
    box = (int(cx - r_pad), int(cy - r_pad), int(cx + r_pad), int(cy + r_pad))
    emblem = im.crop(box)
    # 遮罩成圆
    em_size = 1024
    emblem = emblem.resize((em_size, em_size), Image.LANCZOS)
    cmask = Image.new("L", (em_size, em_size), 0)
    ImageDraw.Draw(cmask).ellipse([2, 2, em_size - 3, em_size - 3], fill=255)
    # 目标：徽标直径 ≈ 0.78 * 1024
    target_d = int(round(1024 * 0.78))
    emblem_t = emblem.resize((target_d, target_d), Image.LANCZOS)
    cmask_t = cmask.resize((target_d, target_d), Image.LANCZOS)
    canvas = Image.new("RGBA", (1024, 1024), BG)
    off = (1024 - target_d) // 2
    canvas.paste(emblem_t, (off, off), cmask_t)
    # 白底 squircle 透明角
    sq = make_squircle_mask(1024)
    canvas.putalpha(sq)
    return canvas


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--source", default=SRC)
    ap.add_argument("--install-only", action="store_true")
    a = ap.parse_args()
    os.makedirs(OUT, exist_ok=True)
    if a.install_only and os.path.exists(os.path.join(OUT, "master_1024.png")):
        master = Image.open(os.path.join(OUT, "master_1024.png")).convert("RGBA")
    else:
        master = build_master(a.source)
        master.save(os.path.join(OUT, "master_1024.png"))

    iconset = os.path.join(OUT, "icon.iconset")
    shutil.rmtree(iconset, ignore_errors=True)
    os.makedirs(iconset)
    mapping = [
        ("icon_16x16.png", 16), ("icon_16x16@2x.png", 32),
        ("icon_32x32.png", 32), ("icon_32x32@2x.png", 64),
        ("icon_128x128.png", 128), ("icon_128x128@2x.png", 256),
        ("icon_256x256.png", 256), ("icon_256x256@2x.png", 512),
        ("icon_512x512.png", 512), ("icon_512x512@2x.png", 1024),
    ]
    for name, sz in mapping:
        master.resize((sz, sz), Image.LANCZOS).save(os.path.join(iconset, name))
    icns = os.path.join(OUT, "catman.icns")
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", icns], check=True)
    print("icns:", icns, os.path.getsize(icns))

    # 替换 Tauri 图标
    os.makedirs(TAURI_ICONS, exist_ok=True)
    for name, sz in [("32x32.png", 32), ("64x64.png", 64), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon.png", 1024)]:
        master.resize((sz, sz), Image.LANCZOS).save(os.path.join(TAURI_ICONS, name))
    shutil.copyfile(icns, os.path.join(TAURI_ICONS, "icon.icns"))
    master.resize((256, 256), Image.LANCZOS).save(os.path.join(TAURI_ICONS, "icon.ico"), format="ICO",
                                                   sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    # 小尺寸预览表（浅/深底）
    prev = Image.new("RGB", (760, 300), (245, 245, 245))
    d = ImageDraw.Draw(prev)
    d.rectangle([380, 0, 760, 300], fill=(28, 30, 36))
    x = 20
    for sz in (16, 24, 32, 48, 64):
        t = master.resize((sz, sz), Image.LANCZOS)
        prev.paste(t, (x, 60), t)
        prev.paste(t, (380 + x, 60), t)
        x += sz + 36
    prev.save(os.path.join(OUT, "preview_small.png"))
    print("master_1024:", os.path.join(OUT, "master_1024.png"))
    print("tauri icons:", sorted(os.listdir(TAURI_ICONS)))


if __name__ == "__main__":
    main()
