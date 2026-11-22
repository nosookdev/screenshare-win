//! 원격 화면을 창 크기에 맞춰 축소·확대하는 재표본화.
//!
//! 부분 갱신마다 전체 화면 기준의 동일한 좌표 대응을 쓰므로, 갱신 경계에
//! 이음매가 생기지 않는다.

use crate::rfb::Rect;

/// 원격 화면(`src_w`×`src_h`)을 창 영역(`avail_w`×`avail_h`)에 비율을 유지해 맞춘 결과.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Fit {
    pub width: usize,
    pub height: usize,
    pub off_x: i32,
    pub off_y: i32,
}

pub fn fit(src_w: usize, src_h: usize, avail_w: usize, avail_h: usize) -> Fit {
    if src_w == 0 || src_h == 0 || avail_w == 0 || avail_h == 0 {
        return Fit::default();
    }
    // 가로 기준으로 맞췄을 때 높이가 넘치면 세로 기준으로 맞춘다.
    let (mut w, mut h) = (
        avail_w,
        (src_h as u64 * avail_w as u64 / src_w as u64) as usize,
    );
    if h > avail_h {
        h = avail_h;
        w = (src_w as u64 * avail_h as u64 / src_h as u64) as usize;
    }
    let w = w.clamp(1, avail_w);
    let h = h.clamp(1, avail_h);
    Fit {
        width: w,
        height: h,
        off_x: ((avail_w - w) / 2) as i32,
        off_y: ((avail_h - h) / 2) as i32,
    }
}

/// 원본 좌표의 사각형이 영향을 주는 대상 좌표 사각형(여유 1픽셀 포함).
pub fn map_rect(r: &Rect, src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Rect {
    if r.is_empty() || src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Rect::default();
    }
    let x0 = (r.x * dst_w / src_w).saturating_sub(1);
    let y0 = (r.y * dst_h / src_h).saturating_sub(1);
    let x1 = (((r.x + r.w) * dst_w + src_w - 1) / src_w + 1).min(dst_w);
    let y1 = (((r.y + r.h) * dst_h + src_h - 1) / src_h + 1).min(dst_h);
    Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

/// `src`(sw×sh)를 dw×dh 크기로 재표본화해 `dst`의 `region` 부분만 채운다.
///
/// 축소는 영역 평균, 확대는 쌍선형 보간을 쓴다. 픽셀은 `0x00RRGGBB`.
pub fn resample(
    src: &[u32],
    sw: usize,
    sh: usize,
    dst: &mut [u32],
    dw: usize,
    dh: usize,
    region: &Rect,
) {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || region.is_empty() {
        return;
    }
    debug_assert!(src.len() >= sw * sh && dst.len() >= dw * dh);
    let x_end = (region.x + region.w).min(dw);
    let y_end = (region.y + region.h).min(dh);
    if dw == sw && dh == sh {
        for y in region.y..y_end {
            dst[y * dw + region.x..y * dw + x_end]
                .copy_from_slice(&src[y * sw + region.x..y * sw + x_end]);
        }
    } else if dw >= sw && dh >= sh {
        bilinear(src, sw, sh, dst, dw, dh, region.x, x_end, region.y, y_end);
    } else {
        box_average(src, sw, sh, dst, dw, dh, region.x, x_end, region.y, y_end);
    }
}

#[allow(clippy::too_many_arguments)]
fn box_average(
    src: &[u32],
    sw: usize,
    sh: usize,
    dst: &mut [u32],
    dw: usize,
    dh: usize,
    x_begin: usize,
    x_end: usize,
    y_begin: usize,
    y_end: usize,
) {
    let span = |i: usize, s: usize, d: usize| -> (usize, usize) {
        let a = (i * s / d).min(s - 1);
        let b = ((i + 1) * s / d).clamp(a + 1, s);
        (a, b)
    };
    let cols: Vec<(usize, usize)> = (x_begin..x_end).map(|x| span(x, sw, dw)).collect();
    for y in y_begin..y_end {
        let (sy0, sy1) = span(y, sh, dh);
        let out = &mut dst[y * dw + x_begin..y * dw + x_end];
        for (o, &(sx0, sx1)) in out.iter_mut().zip(&cols) {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                for &p in &src[sy * sw + sx0..sy * sw + sx1] {
                    r += (p >> 16) & 0xFF;
                    g += (p >> 8) & 0xFF;
                    b += p & 0xFF;
                }
            }
            let n = ((sy1 - sy0) * (sx1 - sx0)) as u32;
            let half = n / 2;
            *o = ((r + half) / n) << 16 | ((g + half) / n) << 8 | (b + half) / n;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn bilinear(
    src: &[u32],
    sw: usize,
    sh: usize,
    dst: &mut [u32],
    dw: usize,
    dh: usize,
    x_begin: usize,
    x_end: usize,
    y_begin: usize,
    y_end: usize,
) {
    // 8비트 고정소수점. 대상 픽셀 중심을 원본 좌표로 옮긴다.
    let coord = |i: usize, s: usize, d: usize| -> (usize, usize, u32) {
        let pos = ((2 * i + 1) * s * 256 / (2 * d)).saturating_sub(128);
        let a = (pos >> 8).min(s - 1);
        let b = (a + 1).min(s - 1);
        (a, b, (pos & 0xFF) as u32)
    };
    let cols: Vec<(usize, usize, u32)> = (x_begin..x_end).map(|x| coord(x, sw, dw)).collect();
    let mix = |a: u32, b: u32, t: u32| -> u32 {
        let rb = (((a & 0x00FF_00FF) * (256 - t) + (b & 0x00FF_00FF) * t) >> 8) & 0x00FF_00FF;
        let g = (((a & 0x0000_FF00) * (256 - t) + (b & 0x0000_FF00) * t) >> 8) & 0x0000_FF00;
        rb | g
    };
    for y in y_begin..y_end {
        let (y0, y1, ty) = coord(y, sh, dh);
        let row0 = &src[y0 * sw..y0 * sw + sw];
        let row1 = &src[y1 * sw..y1 * sw + sw];
        let out = &mut dst[y * dw + x_begin..y * dw + x_end];
        for (o, &(x0, x1, tx)) in out.iter_mut().zip(&cols) {
            let top = mix(row0[x0], row0[x1], tx);
            let bottom = mix(row1[x0], row1[x1], tx);
            *o = mix(top, bottom, ty);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_centers() {
        let f = fit(1920, 1080, 960, 800);
        assert_eq!((f.width, f.height), (960, 540));
        assert_eq!((f.off_x, f.off_y), (0, 130));
        let f = fit(1000, 2000, 800, 800);
        assert_eq!((f.width, f.height), (400, 800));
        assert_eq!((f.off_x, f.off_y), (200, 0));
        assert_eq!(fit(0, 10, 10, 10), Fit::default());
    }

    #[test]
    fn uniform_color_survives_any_scale() {
        let src = vec![0x0012_3456u32; 37 * 23];
        for (dw, dh) in [(10, 7), (37, 23), (80, 50), (5, 40)] {
            let mut dst = vec![0u32; dw * dh];
            resample(&src, 37, 23, &mut dst, dw, dh, &Rect::new(0, 0, dw, dh));
            assert!(dst.iter().all(|&p| p == 0x0012_3456), "{dw}x{dh}");
        }
    }

    #[test]
    fn half_scale_averages_blocks() {
        // 2x2 블록: 검정 3개 + 흰색 1개 → 평균 64.
        let src = vec![0, 0, 0x00FF_FFFF, 0, 0, 0, 0, 0];
        let mut dst = vec![0u32; 2];
        resample(&src, 4, 2, &mut dst, 2, 1, &Rect::new(0, 0, 2, 1));
        assert_eq!(dst[0], 0);
        assert_eq!(dst[1], 0x0040_4040);
    }

    #[test]
    fn partial_region_matches_full_render() {
        let (sw, sh) = (64usize, 48usize);
        let src: Vec<u32> = (0..sw * sh)
            .map(|i| ((i * 2654435761) as u32) & 0x00FF_FFFF)
            .collect();
        for (dw, dh) in [(40usize, 30usize), (100, 75)] {
            let mut full = vec![0u32; dw * dh];
            resample(&src, sw, sh, &mut full, dw, dh, &Rect::new(0, 0, dw, dh));
            let mut part = vec![0xDEAD_BEEFu32; dw * dh];
            let region = Rect::new(7, 5, 20, 11);
            resample(&src, sw, sh, &mut part, dw, dh, &region);
            for y in 0..dh {
                for x in 0..dw {
                    let inside = x >= 7 && x < 27 && y >= 5 && y < 16;
                    let expect = if inside {
                        full[y * dw + x]
                    } else {
                        0xDEAD_BEEF
                    };
                    assert_eq!(part[y * dw + x], expect, "{dw}x{dh} @{x},{y}");
                }
            }
        }
    }

    #[test]
    fn map_rect_covers_source_area() {
        let r = map_rect(&Rect::new(100, 100, 50, 50), 1000, 1000, 500, 500);
        assert!(r.x <= 50 && r.y <= 50);
        assert!(r.x + r.w >= 75 && r.y + r.h >= 75);
        let r = map_rect(&Rect::new(0, 0, 1000, 1000), 1000, 1000, 333, 333);
        assert_eq!(r, Rect::new(0, 0, 333, 333));
    }
}
