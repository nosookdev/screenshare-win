//! 픽셀 형식과 로컬 프레임버퍼.
//!
//! 로컬 프레임버퍼는 항상 `0x00RRGGBB`(u32) 이며, 리틀엔디언 메모리에서는
//! B,G,R,X 순서라 Windows 32비트 DIB와 그대로 호환된다.

use super::RfbError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_color: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// 32비트 풀 컬러. 로컬 프레임버퍼와 동일한 배치.
    pub const FULL: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_color: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    /// 16비트 RGB565.
    pub const MEDIUM: PixelFormat = PixelFormat {
        bits_per_pixel: 16,
        depth: 16,
        big_endian: false,
        true_color: true,
        red_max: 31,
        green_max: 63,
        blue_max: 31,
        red_shift: 11,
        green_shift: 5,
        blue_shift: 0,
    };
    /// 8비트 BGR233.
    pub const LOW: PixelFormat = PixelFormat {
        bits_per_pixel: 8,
        depth: 8,
        big_endian: false,
        true_color: true,
        red_max: 7,
        green_max: 7,
        blue_max: 3,
        red_shift: 0,
        green_shift: 3,
        blue_shift: 6,
    };

    pub fn parse(b: &[u8; 16]) -> PixelFormat {
        PixelFormat {
            bits_per_pixel: b[0],
            depth: b[1],
            big_endian: b[2] != 0,
            true_color: b[3] != 0,
            red_max: u16::from_be_bytes([b[4], b[5]]),
            green_max: u16::from_be_bytes([b[6], b[7]]),
            blue_max: u16::from_be_bytes([b[8], b[9]]),
            red_shift: b[10],
            green_shift: b[11],
            blue_shift: b[12],
        }
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.bits_per_pixel;
        b[1] = self.depth;
        b[2] = self.big_endian as u8;
        b[3] = self.true_color as u8;
        b[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        b[10] = self.red_shift;
        b[11] = self.green_shift;
        b[12] = self.blue_shift;
        b
    }

    pub fn bytes_per_pixel(&self) -> usize {
        (self.bits_per_pixel / 8) as usize
    }
}

/// 서버 픽셀 → 로컬 `0x00RRGGBB` 변환기.
#[derive(Clone)]
pub struct Converter {
    pf: PixelFormat,
    bypp: usize,
    identity: bool,
    cpixel: usize,
    /// CPIXEL 3바이트가 픽셀 값의 상위 3바이트에 해당하는 경우.
    cpixel_high: bool,
    red: Vec<u32>,
    green: Vec<u32>,
    blue: Vec<u32>,
}

impl Converter {
    pub fn new(pf: PixelFormat) -> Result<Converter, RfbError> {
        if !pf.true_color {
            return Err(RfbError::Protocol(
                "팔레트(색상표) 픽셀 형식은 지원하지 않습니다".into(),
            ));
        }
        let bypp = match pf.bits_per_pixel {
            8 => 1,
            16 => 2,
            32 => 4,
            other => {
                return Err(RfbError::Protocol(format!(
                    "지원하지 않는 픽셀 크기입니다: {other}비트"
                )))
            }
        };
        let bits = pf.bits_per_pixel as u32;
        for (max, shift) in [
            (pf.red_max, pf.red_shift),
            (pf.green_max, pf.green_shift),
            (pf.blue_max, pf.blue_shift),
        ] {
            if max == 0 || max > 255 || (max & (max + 1)) != 0 {
                return Err(RfbError::Protocol(
                    "지원하지 않는 색상 최대값입니다".into(),
                ));
            }
            let width = 16 - max.leading_zeros();
            if shift as u32 + width > bits {
                return Err(RfbError::Protocol(
                    "픽셀 형식의 색상 위치가 잘못되었습니다".into(),
                ));
            }
        }
        let table = |max: u16, out_shift: u32| -> Vec<u32> {
            (0..=max as u32)
                .map(|v| ((v * 255 + max as u32 / 2) / max as u32) << out_shift)
                .collect()
        };
        let mask: u64 = ((pf.red_max as u64) << pf.red_shift)
            | ((pf.green_max as u64) << pf.green_shift)
            | ((pf.blue_max as u64) << pf.blue_shift);
        let (cpixel, cpixel_high) = if bypp == 4 && pf.depth <= 24 {
            if mask < (1 << 24) {
                (3, false)
            } else if mask & 0xFF == 0 {
                (3, true)
            } else {
                (4, false)
            }
        } else {
            (bypp, false)
        };
        Ok(Converter {
            pf,
            bypp,
            identity: pf == PixelFormat::FULL,
            cpixel,
            cpixel_high,
            red: table(pf.red_max, 16),
            green: table(pf.green_max, 8),
            blue: table(pf.blue_max, 0),
        })
    }

    pub fn format(&self) -> &PixelFormat {
        &self.pf
    }

    /// 픽셀 하나의 바이트 수.
    pub fn bypp(&self) -> usize {
        self.bypp
    }

    /// ZRLE에서 쓰는 압축 픽셀(CPIXEL)의 바이트 수.
    pub fn cpixel_size(&self) -> usize {
        self.cpixel
    }

    #[inline]
    fn value_to_local(&self, v: u32) -> u32 {
        if self.identity {
            v & 0x00FF_FFFF
        } else {
            let pf = &self.pf;
            self.red[((v >> pf.red_shift) & pf.red_max as u32) as usize]
                | self.green[((v >> pf.green_shift) & pf.green_max as u32) as usize]
                | self.blue[((v >> pf.blue_shift) & pf.blue_max as u32) as usize]
        }
    }

    #[inline]
    fn raw_value(&self, b: &[u8]) -> u32 {
        match self.bypp {
            1 => b[0] as u32,
            2 => {
                if self.pf.big_endian {
                    u16::from_be_bytes([b[0], b[1]]) as u32
                } else {
                    u16::from_le_bytes([b[0], b[1]]) as u32
                }
            }
            _ => {
                if self.pf.big_endian {
                    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
                } else {
                    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
                }
            }
        }
    }

    /// `bypp()` 바이트에서 픽셀 하나를 읽는다.
    #[inline]
    pub fn pixel(&self, b: &[u8]) -> u32 {
        self.value_to_local(self.raw_value(b))
    }

    /// `cpixel_size()` 바이트에서 압축 픽셀 하나를 읽는다.
    #[inline]
    pub fn cpixel(&self, b: &[u8]) -> u32 {
        if self.cpixel != 3 {
            return self.pixel(b);
        }
        let v = match (self.pf.big_endian, self.cpixel_high) {
            (false, false) => b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16,
            (true, false) => (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32,
            (false, true) => (b[0] as u32) << 8 | (b[1] as u32) << 16 | (b[2] as u32) << 24,
            (true, true) => (b[0] as u32) << 24 | (b[1] as u32) << 16 | (b[2] as u32) << 8,
        };
        self.value_to_local(v)
    }

    /// 연속된 원시 픽셀을 변환한다. `src.len() == dst.len() * bypp()`.
    pub fn convert(&self, src: &[u8], dst: &mut [u32]) {
        debug_assert_eq!(src.len(), dst.len() * self.bypp);
        if self.identity {
            for (d, s) in dst.iter_mut().zip(src.chunks_exact(4)) {
                *d = u32::from_le_bytes([s[0], s[1], s[2], 0]);
            }
        } else {
            for (d, s) in dst.iter_mut().zip(src.chunks_exact(self.bypp)) {
                *d = self.pixel(s);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// 두 사각형을 모두 포함하는 최소 사각형.
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = (self.x + self.w).max(o.x + o.w);
        let y1 = (self.y + self.h).max(o.y + o.h);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

/// 원격 화면의 로컬 사본.
pub struct Framebuffer {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u32>,
}

impl Framebuffer {
    pub fn new(width: usize, height: usize) -> Framebuffer {
        Framebuffer {
            width,
            height,
            data: vec![0; width * height],
        }
    }

    /// 크기를 바꾼다. 겹치는 영역의 내용은 유지한다.
    pub fn resize(&mut self, width: usize, height: usize) {
        if width == self.width && height == self.height {
            return;
        }
        let mut data = vec![0u32; width * height];
        let cw = width.min(self.width);
        let ch = height.min(self.height);
        for y in 0..ch {
            data[y * width..y * width + cw]
                .copy_from_slice(&self.data[y * self.width..y * self.width + cw]);
        }
        self.width = width;
        self.height = height;
        self.data = data;
    }

    pub fn contains(&self, r: &Rect) -> bool {
        r.x.checked_add(r.w).map_or(false, |x1| x1 <= self.width)
            && r.y.checked_add(r.h).map_or(false, |y1| y1 <= self.height)
    }

    /// `pixels`(행 우선, `r.w * r.h`개)를 `r` 위치에 복사한다. 범위는 호출자가 보장한다.
    pub fn blit(&mut self, r: &Rect, pixels: &[u32]) {
        debug_assert!(self.contains(r));
        debug_assert!(pixels.len() >= r.w * r.h);
        for row in 0..r.h {
            let d = (r.y + row) * self.width + r.x;
            self.data[d..d + r.w].copy_from_slice(&pixels[row * r.w..row * r.w + r.w]);
        }
    }

    /// 화면 안에서 영역을 복사한다(겹쳐도 안전).
    pub fn copy_rect(&mut self, src_x: usize, src_y: usize, dst: &Rect) {
        let w = self.width;
        if dst.is_empty() {
            return;
        }
        if dst.y <= src_y {
            for row in 0..dst.h {
                let s = (src_y + row) * w + src_x;
                let d = (dst.y + row) * w + dst.x;
                self.data.copy_within(s..s + dst.w, d);
            }
        } else {
            for row in (0..dst.h).rev() {
                let s = (src_y + row) * w + src_x;
                let d = (dst.y + row) * w + dst.x;
                self.data.copy_within(s..s + dst.w, d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_format_is_identity() {
        let c = Converter::new(PixelFormat::FULL).unwrap();
        assert_eq!(c.pixel(&[0x33, 0x22, 0x11, 0xFF]), 0x0011_2233);
        assert_eq!(c.cpixel_size(), 3);
        assert_eq!(c.cpixel(&[0x33, 0x22, 0x11]), 0x0011_2233);
    }

    #[test]
    fn rgb565_expands_to_full_range() {
        let c = Converter::new(PixelFormat::MEDIUM).unwrap();
        assert_eq!(c.pixel(&0xFFFFu16.to_le_bytes()), 0x00FF_FFFF);
        assert_eq!(c.pixel(&0xF800u16.to_le_bytes()), 0x00FF_0000);
        assert_eq!(c.pixel(&0x07E0u16.to_le_bytes()), 0x0000_FF00);
        assert_eq!(c.pixel(&0x001Fu16.to_le_bytes()), 0x0000_00FF);
        assert_eq!(c.cpixel_size(), 2);
    }

    #[test]
    fn bgr233_expands_to_full_range() {
        let c = Converter::new(PixelFormat::LOW).unwrap();
        assert_eq!(c.pixel(&[0xFF]), 0x00FF_FFFF);
        assert_eq!(c.pixel(&[0x07]), 0x00FF_0000);
        assert_eq!(c.pixel(&[0xC0]), 0x0000_00FF);
    }

    #[test]
    fn big_endian_high_cpixel() {
        let pf = PixelFormat {
            big_endian: true,
            red_shift: 24,
            green_shift: 16,
            blue_shift: 8,
            ..PixelFormat::FULL
        };
        let c = Converter::new(pf).unwrap();
        assert_eq!(c.pixel(&[0x11, 0x22, 0x33, 0x00]), 0x0011_2233);
        assert_eq!(c.cpixel(&[0x11, 0x22, 0x33]), 0x0011_2233);
    }

    #[test]
    fn copy_rect_handles_overlap() {
        let mut fb = Framebuffer::new(4, 4);
        for (i, p) in fb.data.iter_mut().enumerate() {
            *p = i as u32;
        }
        let before = fb.data.clone();
        fb.copy_rect(0, 0, &Rect::new(1, 1, 3, 3));
        for y in 0..3 {
            for x in 0..3 {
                assert_eq!(fb.data[(y + 1) * 4 + x + 1], before[y * 4 + x]);
            }
        }
    }

    #[test]
    fn rejects_bad_formats() {
        let mut pf = PixelFormat::FULL;
        pf.bits_per_pixel = 24;
        assert!(Converter::new(pf).is_err());
        let mut pf = PixelFormat::FULL;
        pf.red_shift = 30;
        assert!(Converter::new(pf).is_err());
        let mut pf = PixelFormat::FULL;
        pf.true_color = false;
        assert!(Converter::new(pf).is_err());
    }
}
