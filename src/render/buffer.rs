#![allow(dead_code)]

//! High-performance CPU 32-bit Pre-Multiplied ARGB Pixel Buffer
//! Includes optional SDF pill clipping so expanding/collapsing UI content
//! never overflows outside the glass outline mid-animation.

#[derive(Clone, Copy, Debug)]
pub struct PillClip {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub is_top_notch: bool,
    pub min_x: usize,
    pub max_x: usize,
    pub min_y: usize,
    pub max_y: usize,
}

impl PillClip {
    #[inline]
    pub fn new(x: f32, y: f32, w: f32, h: f32, radius: f32, is_top_notch: bool) -> Self {
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let pad_x = if is_top_notch { r } else { 0.0 };
        Self {
            x,
            y,
            w,
            h,
            radius: r,
            is_top_notch,
            min_x: (x - pad_x).floor().max(0.0) as usize,
            max_x: (x + w + pad_x).ceil().max(0.0) as usize,
            min_y: y.floor().max(0.0) as usize,
            max_y: (y + h).ceil().max(0.0) as usize,
        }
    }

    #[inline(always)]
    pub fn contains_pixel(&self, px: usize, py: usize) -> bool {
        if px < self.min_x || px >= self.max_x || py < self.min_y || py >= self.max_y {
            return false;
        }
        let fx = px as f32 + 0.5;
        let fy = py as f32 + 0.5;
        // Fast inner core bypasses SDF sqrt for ~95% of interior pixels
        if fx >= self.x + self.radius
            && fx <= self.x + self.w - self.radius
            && fy >= self.y + if self.is_top_notch { 0.0 } else { self.radius }
            && fy <= self.y + self.h - self.radius
        {
            return true;
        }
        let dist = if self.is_top_notch {
            super::primitives::top_notch_sdf(fx, fy, self.x, self.w, self.h, self.radius, self.radius)
        } else {
            super::primitives::rounded_rect_sdf(fx, fy, self.x, self.y, self.w, self.h, self.radius)
        };
        dist <= 0.25
    }
}

#[derive(Clone)]
pub struct PixelBuffer {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u32>, // 0xAARRGGBB in pre-multiplied format
    pub clip: Option<PillClip>,
}

impl PixelBuffer {
    pub fn new(width: usize, height: usize) -> Self {
        let size = width * height;
        Self {
            width,
            height,
            data: vec![0u32; size],
            clip: None,
        }
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        self.clip = None;
        self.data.fill(0);
    }

    #[inline(always)]
    pub fn set_pill_clip(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, is_top_notch: bool) {
        if w <= 1.0 || h <= 1.0 {
            self.clip = None;
            return;
        }
        self.clip = Some(PillClip::new(x, y, w, h, radius, is_top_notch));
    }

    #[inline(always)]
    pub fn clear_clip(&mut self) {
        self.clip = None;
    }

    #[inline(always)]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline(always)]
    pub fn height(&self) -> usize {
        self.height
    }

    #[inline(always)]
    pub fn as_ptr(&self) -> *const u32 {
        self.data.as_ptr()
    }

    /// Blends a pixel in-place with pre-multiplied source-over Porter-Duff formula.
    /// `alpha` is in range 0.0 ..= 1.0.
    #[inline]
    pub fn blend_pixel(&mut self, x: usize, y: usize, r: u8, g: u8, b: u8, alpha: f32) {
        if x >= self.width || y >= self.height || alpha <= 0.001 {
            return;
        }
        if let Some(clip) = self.clip {
            if !clip.contains_pixel(x, y) {
                return;
            }
        }

        let idx = y * self.width + x;
        let a = (alpha.min(1.0) * 255.0) as u32;
        if a == 0 {
            return;
        }

        // Source pre-multiplied components
        let sr = (r as u32 * a + 127) / 255;
        let sg = (g as u32 * a + 127) / 255;
        let sb = (b as u32 * a + 127) / 255;

        let dst = self.data[idx];
        if dst == 0 {
            self.data[idx] = (a << 24) | (sr << 16) | (sg << 8) | sb;
            return;
        }

        // Destination components (already pre-multiplied)
        let da = (dst >> 24) & 0xFF;
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;

        let inv_a = 255 - a;
        let out_r = sr + (dr * inv_a + 127) / 255;
        let out_g = sg + (dg * inv_a + 127) / 255;
        let out_b = sb + (db * inv_a + 127) / 255;
        let out_a = a + (da * inv_a + 127) / 255;

        self.data[idx] = ((out_a.min(255)) << 24)
            | ((out_r.min(255)) << 16)
            | ((out_g.min(255)) << 8)
            | (out_b.min(255));
    }

    /// Blends an icon bitmap onto the buffer
    pub fn blend_icon(
        &mut self,
        dest_x: usize,
        dest_y: usize,
        pixels: &[u32],
        icon_w: usize,
        icon_h: usize,
        opacity: f32,
    ) {
        if opacity <= 0.001 {
            return;
        }
        for iy in 0..icon_h {
            let py = dest_y + iy;
            if py >= self.height {
                break;
            }
            for ix in 0..icon_w {
                let px = dest_x + ix;
                if px >= self.width {
                    break;
                }
                let src_px = pixels[iy * icon_w + ix];
                let a = ((src_px >> 24) & 0xFF) as f32 / 255.0 * opacity;
                if a > 0.01 {
                    let r = ((src_px >> 16) & 0xFF) as u8;
                    let g = ((src_px >> 8) & 0xFF) as u8;
                    let b = (src_px & 0xFF) as u8;
                    self.blend_pixel(px, py, r, g, b, a);
                }
            }
        }
    }
}
