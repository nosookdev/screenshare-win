"""앱 아이콘(res/app.ico)을 그려서 만든다. 외부 라이브러리 없이 동작한다.

모양: 파란 둥근 사각형 위에 겹친 화면 두 개(직접 그린 원본 도안).
"""
import struct, sys, zlib

def rounded(px, py, x0, y0, x1, y1, r):
    """점이 둥근 사각형 안에 있는지."""
    if px < x0 or px > x1 or py < y0 or py > y1:
        return False
    cx = min(max(px, x0 + r), x1 - r)
    cy = min(max(py, y0 + r), y1 - r)
    return (px - cx) ** 2 + (py - cy) ** 2 <= r * r

def sample(u, v):
    """0..1 좌표의 색 (r, g, b, a)."""
    if not rounded(u, v, 0.04, 0.04, 0.96, 0.96, 0.20):
        return (0, 0, 0, 0)
    base = (int(38 + 30 * (1 - v)), int(110 + 40 * (1 - v)), int(214 + 30 * (1 - v)), 255)
    white = (255, 255, 255, 255)
    pale = (196, 222, 250, 255)
    # 뒤쪽 화면(윤곽선만)
    if rounded(u, v, 0.18, 0.20, 0.66, 0.54, 0.05) and not rounded(u, v, 0.225, 0.245, 0.615, 0.495, 0.02):
        return pale
    # 앞쪽 화면(채움) + 받침
    if rounded(u, v, 0.34, 0.38, 0.84, 0.72, 0.05):
        if rounded(u, v, 0.385, 0.425, 0.795, 0.675, 0.02):
            return (int(base[0] * 0.75), int(base[1] * 0.8), int(base[2] * 0.9), 255)
        return white
    if rounded(u, v, 0.555, 0.72, 0.625, 0.80, 0.0) or rounded(u, v, 0.47, 0.785, 0.71, 0.83, 0.02):
        return white
    return base

def render(size, ss=4):
    out = bytearray()
    n = ss * ss
    for y in range(size):
        for x in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(ss):
                for sx in range(ss):
                    r, g, b, a = sample((x + (sx + 0.5) / ss) / size, (y + (sy + 0.5) / ss) / size)
                    acc[0] += r * a; acc[1] += g * a; acc[2] += b * a; acc[3] += a
            a = acc[3] / n
            if acc[3]:
                out += bytes((round(acc[0] / acc[3]), round(acc[1] / acc[3]), round(acc[2] / acc[3]), round(a)))
            else:
                out += b"\0\0\0\0"
    return bytes(out)

def png(size, rgba):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    raw = b"".join(b"\0" + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))

def dib(size, rgba):
    """32비트 아이콘 DIB: 헤더 + 아래에서 위로 BGRA + AND 마스크."""
    head = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    rows, mask = [], []
    stride = (size + 31) // 32 * 4
    for y in range(size - 1, -1, -1):
        row = bytearray(); bits = bytearray(stride)
        for x in range(size):
            r, g, b, a = rgba[(y * size + x) * 4:(y * size + x) * 4 + 4]
            row += bytes((b, g, r, a))
            if a == 0:
                bits[x // 8] |= 0x80 >> (x % 8)
        rows.append(bytes(row)); mask.append(bytes(bits))
    return head + b"".join(rows) + b"".join(mask)

def main(path):
    images = []
    for size in (16, 24, 32, 48, 64, 256):
        rgba = render(size)
        images.append((size, png(size, rgba) if size == 256 else dib(size, rgba)))
    offset = 6 + 16 * len(images)
    out = struct.pack("<HHH", 0, 1, len(images))
    for size, data in images:
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    with open(path, "wb") as f:
        f.write(out + b"".join(d for _, d in images))
    # 미리보기용 PNG
    with open(path.replace(".ico", ".png"), "wb") as f:
        f.write(png(256, render(256)))

main(sys.argv[1] if len(sys.argv) > 1 else "res/app.ico")
