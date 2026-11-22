//! 사각형 인코딩 해석.
//!
//! 네트워크에서 읽는 동안에는 프레임버퍼 잠금을 잡지 않고, 해석이 끝난
//! 조각을 복사할 때만 잠깐 잡는다.

use std::io::Read;

use flate2::{Decompress, FlushDecompress, Status};

use super::{
    compressed_len, read_u16, read_u32, read_u8, Converter, CursorShape, Reader, Rect, Result,
    RfbError,
};

fn corrupt(what: &str) -> RfbError {
    RfbError::Protocol(format!("{what} 데이터가 손상되었습니다"))
}

/// `input` 전체를 풀어 `out`에 채운다. 스트림 상태는 다음 호출로 이어진다.
fn inflate(z: &mut Decompress, input: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<()> {
    out.clear();
    let mut pos = 0usize;
    loop {
        if out.len() == out.capacity() {
            out.reserve((input.len() * 4).clamp(64 * 1024, 4 * 1024 * 1024));
        }
        let in_before = z.total_in();
        let out_before = z.total_out();
        let status = z
            .decompress_vec(&input[pos..], out, FlushDecompress::Sync)
            .map_err(|_| corrupt("압축"))?;
        let consumed = (z.total_in() - in_before) as usize;
        let produced = (z.total_out() - out_before) as usize;
        pos += consumed;
        if out.len() > max_out {
            return Err(corrupt("압축"));
        }
        if status == Status::StreamEnd {
            break;
        }
        let has_room = out.len() < out.capacity();
        if pos >= input.len() && has_room {
            break;
        }
        if consumed == 0 && produced == 0 && has_room {
            return Err(corrupt("압축"));
        }
    }
    Ok(())
}

/// 바이트 조각을 앞에서부터 읽는 커서.
struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        match end {
            Some(end) => {
                let s = &self.data[self.pos..end];
                self.pos = end;
                Ok(s)
            }
            None => Err(corrupt("ZRLE")),
        }
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// ZRLE 런 길이: 255가 아닌 바이트가 나올 때까지 더한 값 + 1.
    fn run_length(&mut self) -> Result<usize> {
        let mut len = 1usize;
        loop {
            let b = self.u8()?;
            len += b as usize;
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

fn fill(tile: &mut [u32], tile_w: usize, x: usize, y: usize, w: usize, h: usize, color: u32) {
    for row in y..y + h {
        tile[row * tile_w + x..row * tile_w + x + w].fill(color);
    }
}

/// ZRLE 타일 하나를 `tile`(tw*th)에 해석한다.
fn zrle_tile(
    cur: &mut Cur,
    conv: &Converter,
    tile: &mut [u32],
    tw: usize,
    th: usize,
) -> Result<()> {
    let cp = conv.cpixel_size();
    let count = tw * th;
    let sub = cur.u8()?;
    match sub {
        0 => {
            let src = cur.take(count * cp)?;
            for (d, s) in tile[..count].iter_mut().zip(src.chunks_exact(cp)) {
                *d = conv.cpixel(s);
            }
        }
        1 => {
            let c = conv.cpixel(cur.take(cp)?);
            tile[..count].fill(c);
        }
        2..=16 => {
            let n = sub as usize;
            let mut palette = [0u32; 16];
            let src = cur.take(n * cp)?;
            for (p, s) in palette.iter_mut().zip(src.chunks_exact(cp)) {
                *p = conv.cpixel(s);
            }
            let bits = match n {
                2 => 1,
                3..=4 => 2,
                _ => 4,
            };
            let row_bytes = (tw * bits + 7) / 8;
            let mask = (1u8 << bits) - 1;
            for y in 0..th {
                let row = cur.take(row_bytes)?;
                for x in 0..tw {
                    let bit = x * bits;
                    let shift = 8 - bits - (bit % 8);
                    let idx = ((row[bit / 8] >> shift) & mask) as usize;
                    if idx >= n {
                        return Err(corrupt("ZRLE"));
                    }
                    tile[y * tw + x] = palette[idx];
                }
            }
        }
        128 => {
            let mut i = 0;
            while i < count {
                let c = conv.cpixel(cur.take(cp)?);
                let run = cur.run_length()?;
                if i + run > count {
                    return Err(corrupt("ZRLE"));
                }
                tile[i..i + run].fill(c);
                i += run;
            }
        }
        130..=255 => {
            let n = (sub - 128) as usize;
            let mut palette = [0u32; 127];
            let src = cur.take(n * cp)?;
            for (p, s) in palette.iter_mut().zip(src.chunks_exact(cp)) {
                *p = conv.cpixel(s);
            }
            let mut i = 0;
            while i < count {
                let b = cur.u8()?;
                let idx = (b & 127) as usize;
                if idx >= n {
                    return Err(corrupt("ZRLE"));
                }
                let run = if b & 128 != 0 { cur.run_length()? } else { 1 };
                if i + run > count {
                    return Err(corrupt("ZRLE"));
                }
                tile[i..i + run].fill(palette[idx]);
                i += run;
            }
        }
        _ => return Err(corrupt("ZRLE")),
    }
    Ok(())
}

impl Reader {
    fn read_bytes(&mut self, n: usize) -> Result<()> {
        self.bytes.resize(n, 0);
        self.stream.read_exact(&mut self.bytes)?;
        Ok(())
    }

    fn read_pixel(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        let n = self.conv.bypp();
        self.stream.read_exact(&mut b[..n])?;
        Ok(self.conv.pixel(&b[..n]))
    }

    pub(super) fn raw(&mut self, r: Rect) -> Result<()> {
        if r.is_empty() {
            return Ok(());
        }
        let bypp = self.conv.bypp();
        let rows_per_chunk = (256 * 1024 / (r.w * bypp)).max(1);
        let mut y = r.y;
        while y < r.y + r.h {
            let rows = rows_per_chunk.min(r.y + r.h - y);
            let n = rows * r.w;
            self.read_bytes(n * bypp)?;
            self.pixels.resize(n, 0);
            self.conv.convert(&self.bytes, &mut self.pixels);
            let band = Rect::new(r.x, y, r.w, rows);
            self.fb_lock().blit(&band, &self.pixels);
            y += rows;
        }
        Ok(())
    }

    pub(super) fn copy_rect(&mut self, r: Rect) -> Result<()> {
        let sx = read_u16(&mut self.stream)? as usize;
        let sy = read_u16(&mut self.stream)? as usize;
        let mut fb = self.fb_lock();
        if !fb.contains(&Rect::new(sx, sy, r.w, r.h)) {
            return Err(corrupt("CopyRect"));
        }
        fb.copy_rect(sx, sy, &r);
        Ok(())
    }

    pub(super) fn rre(&mut self, r: Rect) -> Result<()> {
        let count = read_u32(&mut self.stream)?;
        let bg = self.read_pixel()?;
        let mut tile = std::mem::take(&mut self.pixels);
        tile.clear();
        tile.resize(r.w * r.h, bg);
        let mut result = Ok(());
        for _ in 0..count {
            let color = self.read_pixel()?;
            let x = read_u16(&mut self.stream)? as usize;
            let y = read_u16(&mut self.stream)? as usize;
            let w = read_u16(&mut self.stream)? as usize;
            let h = read_u16(&mut self.stream)? as usize;
            if x + w > r.w || y + h > r.h {
                result = Err(corrupt("RRE"));
                break;
            }
            fill(&mut tile, r.w, x, y, w, h, color);
        }
        if result.is_ok() && !r.is_empty() {
            self.fb_lock().blit(&r, &tile);
        }
        self.pixels = tile;
        result
    }

    pub(super) fn hextile(&mut self, r: Rect) -> Result<()> {
        let bypp = self.conv.bypp();
        let mut band = std::mem::take(&mut self.pixels);
        let mut bg = 0u32;
        let mut fg = 0u32;
        let mut tile = [0u32; 256];
        let mut result = Ok(());
        'rows: for ty in (0..r.h).step_by(16) {
            let th = (r.h - ty).min(16);
            band.clear();
            band.resize(r.w * th, 0);
            for tx in (0..r.w).step_by(16) {
                let tw = (r.w - tx).min(16);
                let sub = read_u8(&mut self.stream)?;
                if sub & 1 != 0 {
                    self.read_bytes(tw * th * bypp)?;
                    self.conv.convert(&self.bytes, &mut tile[..tw * th]);
                } else {
                    if sub & 2 != 0 {
                        bg = self.read_pixel()?;
                    }
                    tile[..tw * th].fill(bg);
                    if sub & 4 != 0 {
                        fg = self.read_pixel()?;
                    }
                    if sub & 8 != 0 {
                        let n = read_u8(&mut self.stream)?;
                        for _ in 0..n {
                            let color = if sub & 16 != 0 {
                                self.read_pixel()?
                            } else {
                                fg
                            };
                            let xy = read_u8(&mut self.stream)?;
                            let wh = read_u8(&mut self.stream)?;
                            let (sx, sy) = ((xy >> 4) as usize, (xy & 15) as usize);
                            let (sw, sh) = ((wh >> 4) as usize + 1, (wh & 15) as usize + 1);
                            if sx + sw > tw || sy + sh > th {
                                result = Err(corrupt("Hextile"));
                                break 'rows;
                            }
                            fill(&mut tile, tw, sx, sy, sw, sh, color);
                        }
                    }
                }
                for row in 0..th {
                    band[row * r.w + tx..row * r.w + tx + tw]
                        .copy_from_slice(&tile[row * tw..row * tw + tw]);
                }
            }
            if r.w > 0 {
                self.fb_lock()
                    .blit(&Rect::new(r.x, r.y + ty, r.w, th), &band);
            }
        }
        self.pixels = band;
        result
    }

    pub(super) fn zlib(&mut self, r: Rect) -> Result<()> {
        let len = compressed_len(&mut self.stream)?;
        self.read_bytes(len)?;
        let expected = r.w * r.h * self.conv.bypp();
        inflate(&mut self.zlib, &self.bytes, &mut self.inflated, expected)?;
        if self.inflated.len() != expected {
            return Err(corrupt("Zlib"));
        }
        if r.is_empty() {
            return Ok(());
        }
        self.pixels.resize(r.w * r.h, 0);
        self.conv.convert(&self.inflated, &mut self.pixels);
        self.fb_lock().blit(&r, &self.pixels);
        Ok(())
    }

    pub(super) fn zrle(&mut self, r: Rect) -> Result<()> {
        let len = compressed_len(&mut self.stream)?;
        self.read_bytes(len)?;
        // 최악의 경우: 타일마다 1바이트 헤더 + 원시 CPIXEL.
        let tiles = ((r.w + 63) / 64) * ((r.h + 63) / 64);
        let max_out = r.w * r.h * self.conv.cpixel_size() + tiles * 1024 + 1024;
        inflate(&mut self.zrle, &self.bytes, &mut self.inflated, max_out)?;
        let mut cur = Cur {
            data: &self.inflated,
            pos: 0,
        };
        let mut band = std::mem::take(&mut self.pixels);
        let mut tile = vec![0u32; 64 * 64];
        let mut result = Ok(());
        'rows: for ty in (0..r.h).step_by(64) {
            let th = (r.h - ty).min(64);
            band.clear();
            band.resize(r.w * th, 0);
            for tx in (0..r.w).step_by(64) {
                let tw = (r.w - tx).min(64);
                if let Err(e) = zrle_tile(&mut cur, &self.conv, &mut tile, tw, th) {
                    result = Err(e);
                    break 'rows;
                }
                for row in 0..th {
                    band[row * r.w + tx..row * r.w + tx + tw]
                        .copy_from_slice(&tile[row * tw..row * tw + tw]);
                }
            }
            if r.w > 0 {
                self.fb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .blit(&Rect::new(r.x, r.y + ty, r.w, th), &band);
            }
        }
        self.pixels = band;
        result
    }

    /// 커서 의사 인코딩. 사각형의 x,y는 핫스팟이다.
    pub(super) fn cursor(&mut self, r: Rect) -> Result<CursorShape> {
        if r.w > 1024 || r.h > 1024 {
            return Err(corrupt("커서"));
        }
        let bypp = self.conv.bypp();
        let count = r.w * r.h;
        self.read_bytes(count * bypp)?;
        let mut pixels = vec![0u32; count];
        self.conv.convert(&self.bytes, &mut pixels);
        let mask_row = (r.w + 7) / 8;
        self.read_bytes(mask_row * r.h)?;
        for y in 0..r.h {
            for x in 0..r.w {
                let visible = self.bytes[y * mask_row + x / 8] & (0x80 >> (x % 8)) != 0;
                let p = &mut pixels[y * r.w + x];
                *p = if visible { *p | 0xFF00_0000 } else { 0 };
            }
        }
        Ok(CursorShape {
            width: r.w,
            height: r.h,
            hot_x: r.x.min(r.w.saturating_sub(1)),
            hot_y: r.y.min(r.h.saturating_sub(1)),
            pixels,
        })
    }
}
