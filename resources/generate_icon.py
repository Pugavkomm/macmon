#!/usr/bin/env python3
"""
Generate crisp macOS AppIcon.icns for MacMon.app.
Renders all macOS standard icon resolutions (16x16 to 1024x1024)
and packs them into a native Apple ICNS container.
"""

import math
import os
import struct
import subprocess
import time
import zlib

def save_png(width, height, rgba_data, filepath):
    raw = bytearray((width * 4 + 1) * height)
    stride = width * 4
    for y in range(height):
        offset_out = y * (stride + 1)
        raw[offset_out] = 0  # Filter type None
        offset_in = y * stride
        raw[offset_out + 1 : offset_out + 1 + stride] = rgba_data[offset_in : offset_in + stride]

    compressed = zlib.compress(raw, 6)

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", compressed)
        + chunk(b"IEND", b"")
    )
    with open(filepath, "wb") as f:
        f.write(png)


def render_master_icon(size=1024):
    """Render a crisp, high-tech macOS squircle icon for MacMon."""
    w = size
    h = size
    scale = size / 1024.0
    rgba = bytearray(w * h * 4)

    def pt(x, y):
        return (x * scale, y * scale)

    def sdf_box(px, py, cx, cy, hw, hh, r):
        dx = abs(px - cx) - (hw - r)
        dy = abs(py - cy) - (hh - r)
        dx = max(dx, 0.0)
        dy = max(dy, 0.0)
        return math.sqrt(dx * dx + dy * dy) - r

    def dist_to_segment(px, py, x1, y1, x2, y2):
        dx = x2 - x1
        dy = y2 - y1
        l2 = dx * dx + dy * dy
        if l2 == 0.0:
            return math.hypot(px - x1, py - y1)
        t = max(0.0, min(1.0, ((px - x1) * dx + (py - y1) * dy) / l2))
        proj_x = x1 + t * dx
        proj_y = y1 + t * dy
        return math.hypot(px - proj_x, py - proj_y)

    # Stylized M waveform points (centered across the chip)
    wave_pts = [
        (310, 485),
        (380, 485),
        (400, 510),
        (440, 395),
        (512, 475),
        (584, 395),
        (624, 510),
        (644, 485),
        (714, 485),
    ]
    scaled_wave = [(x * scale, y * scale) for x, y in wave_pts]

    # Chip parameters
    chip_cx, chip_cy = pt(512, 512)
    chip_hw, chip_hh = 240 * scale, 240 * scale
    chip_r = 54 * scale

    # Squircle parameters
    squircle_cx, squircle_cy = pt(512, 520)
    squircle_hw, squircle_hh = 412 * scale, 412 * scale
    squircle_r = 186 * scale

    # Metric gauges (CPU cyan, RAM green, TEMP amber)
    bars = []
    groups = [
        (380, [(True, 6, 182, 212), (True, 6, 182, 212), (True, 6, 182, 212), (False, 30, 41, 59)]),
        (512, [(True, 16, 185, 129), (True, 16, 185, 129), (False, 30, 41, 59), (False, 30, 41, 59)]),
        (644, [(True, 245, 158, 11), (True, 245, 158, 11), (True, 245, 158, 11), (False, 30, 41, 59)]),
    ]
    for center_x, segs in groups:
        total_w = len(segs) * 20 - 4
        start_x = center_x - total_w / 2
        for idx, (lit, r, g, b) in enumerate(segs):
            seg_x = start_x + idx * 20 + 8
            bars.append((seg_x * scale, 630 * scale, 8 * scale, 5 * scale, 2 * scale, lit, r, g, b))

    # Gold connector pins along 4 chip edges
    pins = []
    for i in range(7):
        offset = (i - 3) * 44 * scale
        pins.append((chip_cx + offset, chip_cy - chip_hh - 6 * scale, 6 * scale, 8 * scale))
        pins.append((chip_cx + offset, chip_cy + chip_hh + 6 * scale, 6 * scale, 8 * scale))
        pins.append((chip_cx - chip_hw - 6 * scale, chip_cy + offset, 8 * scale, 6 * scale))
        pins.append((chip_cx + chip_hw + 6 * scale, chip_cy + offset, 8 * scale, 6 * scale))

    for py in range(h):
        row_offset = py * w * 4

        for px in range(w):
            idx = row_offset + px * 4

            # Ambient drop shadow
            shadow_dist = sdf_box(px, py, squircle_cx, squircle_cy + 24 * scale, squircle_hw + 8 * scale, squircle_hh + 8 * scale, squircle_r)
            shadow_alpha = 0.0
            if shadow_dist < 40 * scale:
                shadow_alpha = max(0.0, 0.45 * (1.0 - max(0.0, shadow_dist + 20 * scale) / (60 * scale)) ** 2)

            sq_d = sdf_box(px, py, squircle_cx, squircle_cy, squircle_hw, squircle_hh, squircle_r)
            if sq_d > 2.0:
                if shadow_alpha > 0.001:
                    rgba[idx] = 0
                    rgba[idx + 1] = 0
                    rgba[idx + 2] = 0
                    rgba[idx + 3] = int(shadow_alpha * 255)
                continue

            sq_cov = max(0.0, min(1.0, 0.5 - sq_d))

            # Dark obsidian gradient
            t_grad = (py - (squircle_cy - squircle_hh)) / (2.0 * squircle_hh)
            t_grad = max(0.0, min(1.0, t_grad))

            # Ambient radial glow at top
            rad_dx = (px - squircle_cx) / squircle_hw
            rad_dy = (py - (squircle_cy - squircle_hh * 0.7)) / (squircle_hh * 0.8)
            rad_hl = max(0.0, 1.0 - math.sqrt(rad_dx * rad_dx + rad_dy * rad_dy)) * 0.15

            base_r = (28 + (10 - 28) * t_grad) + rad_hl * 40
            base_g = (36 + (14 - 36) * t_grad) + rad_hl * 45
            base_b = (50 + (22 - 50) * t_grad) + rad_hl * 60

            # Squircle edge highlight
            if 0 > sq_d > -3.5 * scale:
                edge_factor = (sq_d + 3.5 * scale) / (3.5 * scale)
                top_light = max(0.0, 1.0 - t_grad)
                hl = edge_factor * (0.2 + 0.3 * top_light)
                base_r += hl * 180
                base_g += hl * 190
                base_b += hl * 220

            # Gold pins
            for pin_cx, pin_cy, pin_hw, pin_hh in pins:
                pin_d = sdf_box(px, py, pin_cx, pin_cy, pin_hw, pin_hh, 1.5 * scale)
                if pin_d < 0.5:
                    cov = max(0.0, min(1.0, 0.5 - pin_d))
                    base_r = base_r * (1.0 - cov) + 217 * cov
                    base_g = base_g * (1.0 - cov) + 130 * cov
                    base_b = base_b * (1.0 - cov) + 20 * cov

            # Central chip
            chip_d = sdf_box(px, py, chip_cx, chip_cy, chip_hw, chip_hh, chip_r)
            if chip_d < 1.0:
                chip_cov = max(0.0, min(1.0, 0.5 - chip_d))

                chip_t = (py - (chip_cy - chip_hh)) / (2.0 * chip_hh)
                chip_t = max(0.0, min(1.0, chip_t))
                cr = 16 + (8 - 16) * chip_t
                cg = 20 + (10 - 20) * chip_t
                cb = 28 + (14 - 28) * chip_t

                # Chip inner bevel
                if chip_d > -3.0 * scale:
                    b_factor = max(0.0, 1.0 - abs(chip_d + 1.5 * scale) / (1.5 * scale))
                    cr += b_factor * 50
                    cg += b_factor * 60
                    cb += b_factor * 80

                # Oscilloscope grid
                rel_x = px - chip_cx
                rel_y = py - chip_cy
                grid_spacing = 40.0 * scale
                grid_x = abs((rel_x % grid_spacing) - grid_spacing / 2)
                grid_y = abs((rel_y % grid_spacing) - grid_spacing / 2)
                if grid_x < 0.8 * scale or grid_y < 0.8 * scale:
                    cr += 6
                    cg += 14
                    cb += 22

                if abs(rel_x) < 0.9 * scale or abs(rel_y) < 0.9 * scale:
                    cr += 10
                    cg += 25
                    cb += 38

                # Metric LED bars
                for bar_cx, bar_cy, bar_hw, bar_hh, bar_r, lit, lr, lg, lb in bars:
                    bd = sdf_box(px, py, bar_cx, bar_cy, bar_hw, bar_hh, bar_r)
                    if bd < 0.5:
                        bcov = max(0.0, min(1.0, 0.5 - bd))
                        if lit:
                            cr = cr * (1.0 - bcov) + lr * bcov
                            cg = cg * (1.0 - bcov) + lg * bcov
                            cb = cb * (1.0 - bcov) + lb * bcov
                        else:
                            cr = cr * (1.0 - bcov) + 30 * bcov
                            cg = cg * (1.0 - bcov) + 40 * bcov
                            cb = cg * (1.0 - bcov) + 55 * bcov

                # M waveform
                min_wave_d = 9999.0
                for i in range(len(scaled_wave) - 1):
                    x1, y1 = scaled_wave[i]
                    x2, y2 = scaled_wave[i + 1]
                    d = dist_to_segment(px, py, x1, y1, x2, y2)
                    if d < min_wave_d:
                        min_wave_d = d

                # Wave glow
                if min_wave_d < 24.0 * scale:
                    glow_i = math.exp(-min_wave_d / (6.0 * scale)) * 0.75
                    cg += glow_i * 210
                    cb += glow_i * 255

                # Wave core
                stroke_r = 3.2 * scale
                if min_wave_d < stroke_r + 1.0:
                    cov_line = max(0.0, min(1.0, (stroke_r + 0.5 - min_wave_d)))
                    core_t = max(0.0, 1.0 - min_wave_d / stroke_r)
                    lr = 180 + core_t * 75
                    lg = 235 + core_t * 20
                    lb = 255
                    cr = cr * (1.0 - cov_line) + lr * cov_line
                    cg = cg * (1.0 - cov_line) + lg * cov_line
                    cb = cb * (1.0 - cov_line) + lb * cov_line

                # Green status LED at top of chip
                dot_d = math.hypot(px - chip_cx, py - (chip_cy - 160 * scale)) - 4.5 * scale
                if dot_d < 12 * scale:
                    dot_glow = math.exp(-max(0.0, dot_d) / (3.0 * scale)) * 0.8
                    cr += dot_glow * 16
                    cg += dot_glow * 185
                    cb += dot_glow * 129
                if dot_d < 0.5:
                    dcov = max(0.0, min(1.0, 0.5 - dot_d))
                    cr = cr * (1.0 - dcov) + 200 * dcov
                    cg = cg * (1.0 - dcov) + 255 * dcov
                    cb = cb * (1.0 - dcov) + 220 * dcov

                base_r = base_r * (1.0 - chip_cov) + cr * chip_cov
                base_g = base_g * (1.0 - chip_cov) + cg * chip_cov
                base_b = base_b * (1.0 - chip_cov) + cb * chip_cov

            final_a = sq_cov + shadow_alpha * (1.0 - sq_cov)
            rgba[idx] = min(255, max(0, int(base_r)))
            rgba[idx + 1] = min(255, max(0, int(base_g)))
            rgba[idx + 2] = min(255, max(0, int(base_b)))
            rgba[idx + 3] = min(255, max(0, int(final_a * 255)))

    return rgba


def pack_icns(iconset_dir, output_icns_path):
    """Pack an iconset directory into a native Apple ICNS file."""
    type_map = [
        ("icp4", "icon_16x16.png"),
        ("ic11", "icon_16x16@2x.png"),
        ("icp5", "icon_32x32.png"),
        ("ic12", "icon_32x32@2x.png"),
        ("ic07", "icon_128x128.png"),
        ("ic13", "icon_128x128@2x.png"),
        ("ic08", "icon_256x256.png"),
        ("ic14", "icon_256x256@2x.png"),
        ("ic09", "icon_512x512.png"),
        ("ic10", "icon_512x512@2x.png"),
    ]

    chunks = []
    for ostype, filename in type_map:
        path = os.path.join(iconset_dir, filename)
        with open(path, "rb") as f:
            png_data = f.read()
        chunk_len = 8 + len(png_data)
        chunks.append(ostype.encode("ascii") + struct.pack(">I", chunk_len) + png_data)

    total_len = 8 + sum(len(c) for c in chunks)
    icns_data = b"icns" + struct.pack(">I", total_len) + b"".join(chunks)

    with open(output_icns_path, "wb") as f:
        f.write(icns_data)


def main():
    script_dir = os.path.dirname(os.path.abspath(__file__))
    master_png = os.path.join(script_dir, "icon_1024.png")
    iconset_dir = os.path.join(script_dir, "AppIcon.iconset")
    output_icns = os.path.join(script_dir, "AppIcon.icns")

    os.makedirs(iconset_dir, exist_ok=True)

    print("==> Rendering 1024x1024 master icon...")
    rgba = render_master_icon(1024)
    save_png(1024, 1024, rgba, master_png)
    print(f"Master icon saved to {master_png}")

    sizes = [
        (16, "icon_16x16.png", 72.0),
        (32, "icon_16x16@2x.png", 144.0),
        (32, "icon_32x32.png", 72.0),
        (64, "icon_32x32@2x.png", 144.0),
        (128, "icon_128x128.png", 72.0),
        (256, "icon_128x128@2x.png", 144.0),
        (256, "icon_256x256.png", 72.0),
        (512, "icon_256x256@2x.png", 144.0),
        (512, "icon_512x512.png", 72.0),
        (1024, "icon_512x512@2x.png", 144.0),
    ]

    print("==> Generating icon resolutions with sips...")
    for dim, filename, dpi in sizes:
        dst = os.path.join(iconset_dir, filename)
        if dim == 1024:
            subprocess.run(["sips", "-z", "1024", "1024", "-s", "dpiWidth", str(dpi), "-s", "dpiHeight", str(dpi), master_png, "--out", dst], check=True, stdout=subprocess.DEVNULL)
        else:
            subprocess.run(["sips", "-z", str(dim), str(dim), "-s", "dpiWidth", str(dpi), "-s", "dpiHeight", str(dpi), master_png, "--out", dst], check=True, stdout=subprocess.DEVNULL)

    print("==> Packing into AppIcon.icns...")
    pack_icns(iconset_dir, output_icns)
    print(f"==> AppIcon.icns successfully created: {output_icns} ({os.path.getsize(output_icns)} bytes)")


if __name__ == "__main__":
    main()
