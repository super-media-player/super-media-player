#!/usr/bin/env python3
"""Generate installer screenshot artwork for Windows (NSIS) and macOS (DMG).

Reads screenshots from docs/images/ and writes committed assets to:
  packaging/windows/sidebar.bmp         (164x314, MUI2 welcome/finish sidebar)
  packaging/windows/header.bmp          (150x57,  MUI2 page header banner)
  packaging/windows/preview-video.bmp   (440x272, installer preview page)
  packaging/windows/preview-library.bmp (440x272, installer preview page)
  packaging/windows/preview-music.bmp   (440x272, installer preview page)
  packaging/windows/preview-dvd.bmp     (440x272, installer preview page)
  packaging/macos/dmg-background.png    (660x460, DMG Finder window background)

Requires Pillow (`pip install pillow` / `python3-pil`). Assets are committed so
container/CI builds do not need Pillow installed.
"""

from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
IMAGES = ROOT / "docs" / "images"
WIN_DIR = ROOT / "packaging" / "windows"
MAC_DIR = ROOT / "packaging" / "macos"


def load_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont:
    candidates = (
        [
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ]
        if bold
        else [
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ]
    )
    for path in candidates:
        if Path(path).exists():
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


def vertical_gradient(size: tuple[int, int], top: tuple[int, int, int], bottom: tuple[int, int, int]) -> Image.Image:
    w, h = size
    img = Image.new("RGB", (w, h))
    draw = ImageDraw.Draw(img)
    for y in range(h):
        t = y / max(1, h - 1)
        color = tuple(int(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
        draw.line([(0, y), (w, y)], fill=color)
    return img


def accent_bar(size: tuple[int, int]) -> Image.Image:
    w, h = size
    img = Image.new("RGB", (w, h))
    draw = ImageDraw.Draw(img)
    c1, c2, c3 = (79, 224, 255), (92, 157, 255), (176, 107, 255)
    for x in range(w):
        t = x / max(1, w - 1)
        if t < 0.5:
            u = t * 2
            c = tuple(int(c1[i] + (c2[i] - c1[i]) * u) for i in range(3))
        else:
            u = (t - 0.5) * 2
            c = tuple(int(c2[i] + (c3[i] - c2[i]) * u) for i in range(3))
        draw.line([(x, 0), (x, h)], fill=c)
    return img


def draw_app_badge(size: int) -> Image.Image:
    """Crisp supersampled brand icon matching packaging/linux/super-media-player.svg."""
    s = size * 4
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    pad = int(s * 0.05)
    rad = int(s * 0.22)
    draw.rounded_rectangle([pad, pad, s - pad, s - pad], radius=rad, fill=(17, 21, 42, 255), outline=(92, 157, 255, 90), width=max(2, s // 64))

    # Outer cyan-violet ring
    cx, cy = s // 2, s // 2
    r = int(s * 0.31)
    ring_w = max(4, int(s * 0.055))
    ring = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    rdraw = ImageDraw.Draw(ring)
    rdraw.ellipse([cx - r, cy - r, cx + r, cy + r], outline=(255, 255, 255, 255), width=ring_w)
    grad = accent_bar((s, s)).convert("RGBA")
    grad.putalpha(ring.split()[3])
    img.alpha_composite(grad)

    # Play triangle
    tri = [
        (int(s * 0.43), int(s * 0.36)),
        (int(s * 0.43), int(s * 0.64)),
        (int(s * 0.64), int(s * 0.50)),
    ]
    draw.polygon(tri, fill=(242, 246, 255, 255))
    return img.resize((size, size), Image.Resampling.LANCZOS)


def framed_shot(path: Path, size: tuple[int, int], radius: int = 8, border_alpha: int = 120) -> Image.Image:
    w, h = size
    shot = Image.open(path).convert("RGBA")
    # Center-crop to target aspect ratio before Lanczos resize.
    sw, sh = shot.size
    target_ar = w / h
    src_ar = sw / sh
    if src_ar > target_ar:
        nw = int(sh * target_ar)
        x0 = (sw - nw) // 2
        shot = shot.crop((x0, 0, x0 + nw, sh))
    else:
        nh = int(sw / target_ar)
        y0 = (sh - nh) // 2
        shot = shot.crop((0, y0, sw, y0 + nh))
    shot = shot.resize((w, h), Image.Resampling.LANCZOS)

    mask = Image.new("L", (w, h), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, w - 1, h - 1], radius=radius, fill=255)
    out = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    out.paste(shot, (0, 0), mask)
    ImageDraw.Draw(out).rounded_rectangle(
        [0, 0, w - 1, h - 1], radius=radius, outline=(130, 175, 255, border_alpha), width=1
    )
    return out


def paste_with_shadow(canvas: Image.Image, card: Image.Image, pos: tuple[int, int], blur: int = 10) -> None:
    x, y = pos
    pad = blur * 2
    sh = Image.new("RGBA", (card.width + pad * 2, card.height + pad * 2), (0, 0, 0, 0))
    alpha = card.split()[3]
    dark = Image.new("RGBA", card.size, (0, 0, 0, 150))
    sh.paste(dark, (pad, pad + 3), alpha)
    sh = sh.filter(ImageFilter.GaussianBlur(blur))
    canvas.alpha_composite(sh, (x - pad, y - pad))
    canvas.alpha_composite(card, (x, y))


def make_windows_sidebar() -> None:
    w, h = 164, 314
    canvas = vertical_gradient((w, h), (15, 20, 38), (9, 12, 24)).convert("RGBA")
    canvas.paste(accent_bar((w, 3)), (0, 0))

    badge = draw_app_badge(42)
    canvas.alpha_composite(badge, ((w - 42) // 2, 16))

    draw = ImageDraw.Draw(canvas)
    f_title = load_font(13, bold=True)
    f_sub = load_font(10, bold=False)
    for text, y, font, color in [
        ("Super Media Player", 64, f_title, (240, 245, 255)),
        ("Videos · Music · Discs", 82, f_sub, (148, 172, 214)),
    ]:
        bbox = draw.textbbox((0, 0), text, font=font)
        tw = bbox[2] - bbox[0]
        draw.text(((w - tw) // 2, y), text, font=font, fill=color)

    shot1 = framed_shot(IMAGES / "video.png", (140, 86), radius=6)
    shot2 = framed_shot(IMAGES / "music.png", (140, 86), radius=6)
    paste_with_shadow(canvas, shot1, (12, 108), blur=6)
    paste_with_shadow(canvas, shot2, (12, 208), blur=6)

    canvas.convert("RGB").save(WIN_DIR / "sidebar.bmp", format="BMP")


def make_windows_header() -> None:
    w, h = 150, 57
    canvas = vertical_gradient((w, h), (18, 24, 46), (11, 15, 30)).convert("RGBA")
    canvas.paste(accent_bar((w, 2)), (0, h - 2))

    badge = draw_app_badge(32)
    canvas.alpha_composite(badge, (10, (h - 32) // 2))

    mini = framed_shot(IMAGES / "video.png", (88, 43), radius=4, border_alpha=150)
    canvas.alpha_composite(mini, (52, 6))

    canvas.convert("RGB").save(WIN_DIR / "header.bmp", format="BMP")


def make_windows_previews() -> None:
    size = (440, 272)
    items = [
        ("video.png", "preview-video.bmp"),
        ("media-library.png", "preview-library.bmp"),
        ("music.png", "preview-music.bmp"),
        ("dvd-menu.jpg", "preview-dvd.bmp"),
    ]
    for src_name, dst_name in items:
        bg = Image.new("RGBA", size, (15, 20, 36, 255))
        card = framed_shot(IMAGES / src_name, size, radius=6, border_alpha=140)
        bg.alpha_composite(card, (0, 0))
        bg.convert("RGB").save(WIN_DIR / dst_name, format="BMP")


def make_macos_dmg_background() -> None:
    w, h = 660, 460
    canvas = vertical_gradient((w, h), (16, 22, 42), (9, 13, 25)).convert("RGBA")
    canvas.paste(accent_bar((w, 4)), (0, 0))

    # Subtle ambient glow behind screenshots
    glow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(glow).ellipse([240, 20, 640, 280], fill=(80, 145, 255, 38))
    glow = glow.filter(ImageFilter.GaussianBlur(45))
    canvas.alpha_composite(glow)

    # Left branding block
    badge = draw_app_badge(50)
    canvas.alpha_composite(badge, (32, 34))

    draw = ImageDraw.Draw(canvas)
    f_h1 = load_font(22, bold=True)
    f_sub = load_font(12, bold=False)
    f_hint = load_font(12, bold=False)

    draw.text((94, 34), "Super Media", font=f_h1, fill=(242, 246, 255))
    draw.text((94, 60), "Player", font=f_h1, fill=(108, 198, 255))
    draw.text((34, 102), "Videos, music, radio, YouTube,", font=f_sub, fill=(170, 190, 226))
    draw.text((34, 120), "casting, CDs, DVDs & Blu-rays.", font=f_sub, fill=(170, 190, 226))

    # Right preview screenshots (back: media library, front: video player)
    shot_back = framed_shot(IMAGES / "media-library.png", (252, 156), radius=8, border_alpha=120)
    shot_front = framed_shot(IMAGES / "video.png", (270, 167), radius=8, border_alpha=175)
    paste_with_shadow(canvas, shot_back, (374, 24), blur=12)
    paste_with_shadow(canvas, shot_front, (272, 74), blur=14)

    # Divider, translucent drop zones, and drag arrow via alpha-composited overlay.
    overlay = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    odraw = ImageDraw.Draw(overlay)
    odraw.line([(32, 266), (w - 32, 266)], fill=(120, 155, 220, 60), width=1)

    # Drop zone panels centered on Finder icon coords: (180, 355) and (480, 355)
    for cx in (180, 480):
        odraw.rounded_rectangle(
            [cx - 88, 286, cx + 88, 424],
            radius=14,
            fill=(255, 255, 255, 14),
            outline=(120, 165, 245, 70),
            width=1,
        )

    # Sleek drag arrow between left and right drop zones
    ay = 355
    odraw.line([(292, ay), (360, ay)], fill=(108, 198, 255, 230), width=4)
    odraw.polygon([(356, ay - 10), (372, ay), (356, ay + 10)], fill=(154, 134, 255, 240))
    canvas.alpha_composite(overlay)

    draw = ImageDraw.Draw(canvas)
    hint = "Drag Super Media Player to Applications to install"
    bbox = draw.textbbox((0, 0), hint, font=f_hint)
    tw = bbox[2] - bbox[0]
    draw.text(((w - tw) // 2, 434), hint, font=f_hint, fill=(155, 176, 212))

    canvas.convert("RGB").save(MAC_DIR / "dmg-background.png", format="PNG", optimize=True)


def main() -> None:
    WIN_DIR.mkdir(parents=True, exist_ok=True)
    MAC_DIR.mkdir(parents=True, exist_ok=True)
    make_windows_sidebar()
    make_windows_header()
    make_windows_previews()
    make_macos_dmg_background()
    print("Generated Windows NSIS and macOS DMG installer artwork.")


if __name__ == "__main__":
    main()
