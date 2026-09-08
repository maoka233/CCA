#!/usr/bin/env python3
"""Build transparent CCA application icons from the existing approved artwork.

Developer tool only; requires Pillow. The normal Rust/Node build and installed
application never invoke Python. Preserve the disc, check and orbital artwork;
remove its photographed dark backdrop and center the actual nonrectangular mark.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'assets/branding/cca-approved-master.webp'
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def transparent_artwork() -> Image.Image:
    """Matte this specific existing master, not a generic green-screen filter.

    The disc must remain opaque (including its white check and dark internal
    shading). Outside it, isolate the already drawn orbit/nodes from the dark
    backdrop. In particular the space BETWEEN the disc and orbit is transparent,
    not just the four corners. No new artwork is synthesized.
    """
    with Image.open(SOURCE) as opened:
        original = opened.convert('RGB')
    if original.size != (1024, 1024):
        raise ValueError(f'Expected the approved 1024px master, got {original.size}')
    pixels: list[tuple[int, int, int, int]] = []
    for index, (r, g, b) in enumerate(original.getdata()):
        x, y = index % 1024, index // 1024
        disc = ((x - 510.5) / 330.0) ** 2 + ((y - 478.5) / 322.5) ** 2
        orbit = ((x - 510.5) / 385.0) ** 2 + ((y - 478.5) / 380.0) ** 2
        if disc < 0.970:
            alpha = 1.0
        elif disc < 1.025:
            # The outer rim is bright green. Its antialiased edge is already
            # mixed with the dark backdrop; cut that backdrop, not the rim.
            alpha = min(1.0, max(0.0, (g - 70) / 100.0))
        elif disc > 1.100 and orbit < 1.0:
            # Orbit strokes have red/blue components unlike the diffuse green
            # glow. Keep the original strokes/nodes without a dark annulus.
            alpha = min(1.0, max(0.0, (r - 10) / 10.0), max(0.0, (g - 50) / 20.0))
        else:
            alpha = 0.0
        if alpha <= 0.015:
            pixels.append((0, 0, 0, 0))
        else:
            if alpha < 1.0:
                # Remove backdrop contamination from partially covered edges.
                r, g, b = (max(0, min(255, round((v - (1 - alpha) * bg) / alpha)))
                           for v, bg in zip((r, g, b), (5, 30, 18)))
            pixels.append((r, g, b, round(alpha * 255)))
    cutout = Image.new('RGBA', original.size)
    cutout.putdata(pixels)
    bounds = cutout.getbbox()
    if bounds is None:
        raise ValueError('Background removal produced an empty icon')
    cutout = cutout.crop(bounds)
    scale = 896 / max(cutout.size)
    cutout = cutout.resize(tuple(round(d * scale) for d in cutout.size), Image.Resampling.LANCZOS)
    canvas = Image.new('RGBA', (1024, 1024), (0, 0, 0, 0))
    canvas.alpha_composite(cutout, ((1024 - cutout.width) // 2, (1024 - cutout.height) // 2))
    return canvas


def build_assets() -> dict[Path, bytes]:
    image = transparent_artwork()
    buffer = io.BytesIO()
    image.save(buffer, format='PNG', optimize=True)
    out: dict[Path, bytes] = {ROOT / 'assets/branding/cca-transparent-master.png': buffer.getvalue()}
    for name, size in [('icon.png', 1024), ('32x32.png', 32),
                       ('128x128.png', 128), ('128x128@2x.png', 256)]:
        buffer = io.BytesIO()
        image.resize((size, size), Image.Resampling.LANCZOS).save(buffer, format='PNG', optimize=True)
        out[ROOT / 'src-tauri/icons' / name] = buffer.getvalue()
    out[ROOT / 'public/cca-icon.png'] = out[ROOT / 'src-tauri/icons/128x128.png']
    buffer = io.BytesIO()
    image.save(buffer, format='ICO', sizes=[(s, s) for s in ICO_SIZES])
    out[ROOT / 'src-tauri/icons/icon.ico'] = buffer.getvalue()
    out[ROOT / 'public/favicon.ico'] = buffer.getvalue()
    buffer = io.BytesIO()
    image.save(buffer, format='ICNS')
    out[ROOT / 'src-tauri/icons/icon.icns'] = buffer.getvalue()
    out[ROOT / 'src-tauri/icons/icon.rgba'] = image.resize((64, 64), Image.Resampling.LANCZOS).tobytes()
    return out


def verify_alpha(image: Image.Image, label: str) -> None:
    rgba = image.convert('RGBA')
    alpha = rgba.getchannel('A')
    w, h = rgba.size
    for xy in ((0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)):
        if alpha.getpixel(xy) != 0:
            raise ValueError(f'{label}: opaque rectangular background at {xy}')
    histogram = alpha.histogram()
    # Coverage, rather than only exactly-zero pixels, handles antialiasing at
    # 16/24/32px where a thin orbit covers a fractional part of many pixels.
    transparent_coverage = sum((255 - level) * count for level, count in enumerate(histogram)) / 255
    if transparent_coverage < w * h * 0.35 or histogram[255] < w * h * 0.20:
        raise ValueError(f'{label}: missing transparent backdrop or opaque disc')
    if alpha.getpixel((w // 2, h // 2)) != 255:
        raise ValueError(f'{label}: disc/check became transparent')


def verify(out: dict[Path, bytes]) -> None:
    for path, expected in out.items():
        if not path.is_file() or path.read_bytes() != expected:
            raise ValueError(f'Missing/stale generated icon: {path.relative_to(ROOT)}')
    with Image.open(ROOT / 'src-tauri/icons/icon.ico') as ico:
        if ico.ico.sizes() != {(s, s) for s in ICO_SIZES}:
            raise ValueError('Windows ICO size set is incomplete')
    rgba = (ROOT / 'src-tauri/icons/icon.rgba').read_bytes()
    if len(rgba) != 64 * 64 * 4:
        raise ValueError('Native window/tray RGBA dimensions do not match window_chrome.rs')
    verify_alpha(Image.frombytes('RGBA', (64, 64), rgba), 'Native window/tray RGBA')
    for path in out:
        if path.suffix == '.png':
            with Image.open(path) as image:
                verify_alpha(image, path.name)
    with Image.open(ROOT / 'src-tauri/icons/icon.ico') as ico:
        for size in sorted(ico.ico.sizes()):
            verify_alpha(ico.ico.getimage(size), f'ICO {size}')
    with Image.open(ROOT / 'src-tauri/icons/icon.icns') as icns:
        for size in icns.icns.itersizes():
            verify_alpha(icns.icns.getimage(size), f'ICNS {size}')
    with Image.open(ROOT / 'assets/branding/cca-transparent-master.png') as master:
        for xy in ((512, 110), (110, 512), (512, 917)):
            if master.getpixel(xy)[3] != 0:
                raise ValueError(f'Background remains between disc and orbit at {xy}')
    config = json.loads((ROOT / 'src-tauri/tauri.conf.json').read_text(encoding='utf-8'))
    for name in ('icons/icon.png', 'icons/icon.ico', 'icons/icon.icns'):
        if name not in config['bundle']['icon']:
            raise ValueError(f'Tauri does not bundle {name}')
    if 'favicon.ico' not in (ROOT / 'index.html').read_text(encoding='utf-8'):
        raise ValueError('HTML favicon is not wired')
    if '/cca-icon.png' not in (ROOT / 'src/TitleBar.tsx').read_text(encoding='utf-8'):
        raise ValueError('Title bar is not using the shared CCA artwork')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='Check assets without changing files')
    args = parser.parse_args()
    out = build_assets()
    if not args.check:
        for path, data in out.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        manifest = {
            'design': 'User-approved green circular check, outer orbit and circuit traces; no shield',
            'source': str(SOURCE.relative_to(ROOT)).replace('\\', '/'),
            'source_sha256': digest(SOURCE.read_bytes()),
            'artwork_original_sha256': '34905edfe3b1dd4ba2c375765f8b54d81e27abec9ae90e6905e70f2756dc4008',
            'normalization': 'Existing approved WebP matted to RGBA: dark exterior and disc/orbit gap removed; original disc, check and orbit retained; transparent margins trimmed and mark centered in 1024px canvas at 896px maximum extent',
            'background': 'Fully transparent alpha, including the gap between the disc and orbit; no black rectangle or circular backing',
            'outputs': {str(p.relative_to(ROOT)).replace('\\', '/'): digest(b) for p, b in out.items()},
        }
        (SOURCE.parent / 'ICON_MANIFEST.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8')
    verify(out)
    print(f'PASS: {len(out)} icon assets; ICO 16/24/32/48/64/128/256; ICNS; 64px RGBA; native/web wiring')


if __name__ == '__main__':
    main()
