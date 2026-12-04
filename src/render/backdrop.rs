//! Real-time Backdrop Lens Diffusion (Optical Background Blur)
//! Captures desktop behind the Wayland layer surface via zwlr_screencopy_manager_v1
//! and applies an in-house fast optical blur (2-stage cascaded box blur = quadratic B-spline)
//! with zero noise, zero frosted gray haze, and strict sub-pixel SDF curve masking.

pub struct BackdropBlur {
    pub raw_buffer: Vec<u32>,
    pub blurred_buffer: Vec<u32>,
    pub temp_buffer: Vec<u32>,
    pub width: usize,
    pub height: usize,
    pub scale: usize,
    pub has_capture: bool,
}

impl BackdropBlur {
    pub fn new(full_width: usize, full_height: usize) -> Self {
        let scale = 2;
        let width = (full_width / scale).max(1);
        // Support full expansion height (up to 240px) with genuine desktop blur
        let height = (full_height.min(240) / scale).max(1);
        let size = width * height;
        Self {
            raw_buffer: vec![0; size],
            blurred_buffer: vec![0; size],
            temp_buffer: vec![0; size],
            width,
            height,
            scale,
            has_capture: false,
        }
    }

    /// Ingests raw Wayland/X11 desktop capture bytes with proportional HiDPI mapping
    /// and zero-self-capture hole masking so our own overlay pixels NEVER bleed into the backdrop blur.
    #[allow(dead_code)]
    pub fn ingest_screencopy(
        &mut self,
        bytes: &[u8],
        src_w: usize,
        src_h: usize,
        stride_bytes: usize,
        y_invert: bool,
        is_bgr_in_memory: bool,
    ) {
        self.ingest_screencopy_masked(bytes, src_w, src_h, stride_bytes, y_invert, is_bgr_in_memory, None, 820, 240);
    }

    /// Masked screencopy ingestion:
    /// `exclude_logical` is `(x, y, w, h)` of our own drawn island pill on canvas in logical pixels.
    /// Pixels inside that excluded mask are NOT sampled from the compositor frame (preventing any
    /// hall-of-mirrors ghosting or neon smudges), and are smoothly filled from clean perimeter desktop samples.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_screencopy_masked(
        &mut self,
        bytes: &[u8],
        src_w: usize,
        src_h: usize,
        stride_bytes: usize,
        y_invert: bool,
        is_bgr_in_memory: bool,
        exclude_logical: Option<(f32, f32, f32, f32)>,
        canvas_w: usize,
        capture_h: usize,
    ) {
        if src_w == 0 || src_h == 0 || stride_bytes < src_w * 4 || canvas_w == 0 || capture_h == 0 {
            return;
        }
        let dst_w = self.width;
        let dst_h = self.height;

        // Convert logical excluded rect (+7px feather for border/shadow/AA) into downsampled buffer coords
        let mask_box = exclude_logical.and_then(|(ex, ey, ew, eh)| {
            if ew <= 1.0 || eh <= 1.0 {
                return None;
            }
            let pad = 7.0f32;
            let lx0 = ((ex - pad).max(0.0) / canvas_w as f32) * dst_w as f32;
            let lx1 = ((ex + ew + pad).min(canvas_w as f32) / canvas_w as f32) * dst_w as f32;
            let ly0 = ((ey - pad).max(0.0) / capture_h as f32) * dst_h as f32;
            let ly1 = ((ey + eh + pad).min(capture_h as f32) / capture_h as f32) * dst_h as f32;
            let x0 = (lx0.floor() as usize).min(dst_w);
            let x1 = (lx1.ceil() as usize).min(dst_w);
            let y0 = (ly0.floor() as usize).min(dst_h);
            let y1 = (ly1.ceil() as usize).min(dst_h);
            if x1 > x0 && y1 > y0 && (x0 > 0 || x1 < dst_w || y1 < dst_h) {
                Some((x0, x1, y0, y1))
            } else {
                None
            }
        });

        for dy in 0..dst_h {
            let sy_logical = ((dy * src_h) / dst_h).min(src_h - 1);
            let sy = if y_invert {
                (src_h - 1).saturating_sub(sy_logical)
            } else {
                sy_logical
            };
            let row_start = sy * stride_bytes;
            if row_start + src_w * 4 > bytes.len() {
                continue;
            }
            let row = &bytes[row_start..row_start + src_w * 4];
            let dst_row = dy * dst_w;

            for dx in 0..dst_w {
                if let Some((ex0, ex1, ey0, ey1)) = mask_box {
                    if dx >= ex0 && dx < ex1 && dy >= ey0 && dy < ey1 {
                        continue;
                    }
                }
                let sx = ((dx * src_w) / dst_w).min(src_w - 1) * 4;
                let (r, g, b) = if is_bgr_in_memory {
                    (row[sx + 2] as u32, row[sx + 1] as u32, row[sx] as u32)
                } else {
                    (row[sx] as u32, row[sx + 1] as u32, row[sx + 2] as u32)
                };
                self.raw_buffer[dst_row + dx] = (0xFF << 24) | (r << 16) | (g << 8) | b;
            }
        }

        // Smoothly fill any excluded self-occlusion rectangle from surrounding unoccluded pixels
        if let Some((ex0, ex1, ey0, ey1)) = mask_box {
            let have_left = ex0 > 0;
            let have_right = ex1 < dst_w;
            let have_bottom = ey1 < dst_h;
            let have_top = ey0 > 0;

            for dy in ey0..ey1 {
                for dx in ex0..ex1 {
                    let mut sum_r = 0.0f32;
                    let mut sum_g = 0.0f32;
                    let mut sum_b = 0.0f32;
                    let mut w_sum = 0.0f32;

                    let mut add_sample = |sx: usize, sy: usize, dist: f32| {
                        let px = self.raw_buffer[sy * dst_w + sx];
                        let w = 1.0 / dist.max(1.0);
                        sum_r += ((px >> 16) & 0xFF) as f32 * w;
                        sum_g += ((px >> 8) & 0xFF) as f32 * w;
                        sum_b += (px & 0xFF) as f32 * w;
                        w_sum += w;
                    };

                    if have_left {
                        add_sample(ex0 - 1, dy, (dx - (ex0 - 1)) as f32);
                    }
                    if have_right {
                        add_sample(ex1, dy, (ex1 - dx) as f32);
                    }
                    if have_bottom {
                        add_sample(dx, ey1, (ey1 - dy) as f32);
                    }
                    if have_top {
                        add_sample(dx, ey0 - 1, (dy - (ey0 - 1)) as f32);
                    }

                    if w_sum > 0.0 {
                        let r = (sum_r / w_sum).round().clamp(0.0, 255.0) as u32;
                        let g = (sum_g / w_sum).round().clamp(0.0, 255.0) as u32;
                        let b = (sum_b / w_sum).round().clamp(0.0, 255.0) as u32;
                        self.raw_buffer[dy * dst_w + dx] = (0xFF << 24) | (r << 16) | (g << 8) | b;
                    }
                }
            }
        }

        self.apply_optical_blur(5);
        self.has_capture = true;
    }

    /// Fast optical lens diffusion: 2-stage cascaded box blur approximating Gaussian filter (O(N) per pixel)
    pub fn apply_optical_blur(&mut self, radius: usize) {
        let w = self.width;
        let h = self.height;
        if w == 0 || h == 0 {
            return;
        }
        let r = radius.max(1);

        // Stage 1: raw_buffer -> temp_buffer (H) -> blurred_buffer (V)
        Self::box_blur_h(&self.raw_buffer, &mut self.temp_buffer, w, h, r);
        Self::box_blur_v(&self.temp_buffer, &mut self.blurred_buffer, w, h, r);

        // Stage 2: blurred_buffer -> temp_buffer (H) -> blurred_buffer (V)
        // Two cascaded box blurs yield a smooth quadratic B-spline blur (silky glass diffusion)
        Self::box_blur_h(&self.blurred_buffer, &mut self.temp_buffer, w, h, r);
        Self::box_blur_v(&self.temp_buffer, &mut self.blurred_buffer, w, h, r);
        self.has_capture = true;
    }

    #[inline(always)]
    fn box_blur_h(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
        let div = (2 * r + 1) as u32;
        for y in 0..h {
            let row_offset = y * w;
            let first_pixel = src[row_offset];
            let f_r = (first_pixel >> 16) & 0xFF;
            let f_g = (first_pixel >> 8) & 0xFF;
            let f_b = first_pixel & 0xFF;

            let mut sum_r = f_r * (r as u32 + 1);
            let mut sum_g = f_g * (r as u32 + 1);
            let mut sum_b = f_b * (r as u32 + 1);

            for x in 1..=r.min(w - 1) {
                let px = src[row_offset + x];
                sum_r += (px >> 16) & 0xFF;
                sum_g += (px >> 8) & 0xFF;
                sum_b += px & 0xFF;
            }

            for x in 0..w {
                let avg_r = sum_r / div;
                let avg_g = sum_g / div;
                let avg_b = sum_b / div;
                dst[row_offset + x] = (0xFF << 24) | (avg_r << 16) | (avg_g << 8) | avg_b;

                let left_idx = if x >= r { x - r } else { 0 };
                let right_idx = (x + r + 1).min(w - 1);

                let left_px = src[row_offset + left_idx];
                let right_px = src[row_offset + right_idx];

                sum_r = sum_r + ((right_px >> 16) & 0xFF) - ((left_px >> 16) & 0xFF);
                sum_g = sum_g + ((right_px >> 8) & 0xFF) - ((left_px >> 8) & 0xFF);
                sum_b = sum_b + (right_px & 0xFF) - (left_px & 0xFF);
            }
        }
    }

    #[inline(always)]
    fn box_blur_v(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
        let div = (2 * r + 1) as u32;
        for x in 0..w {
            let first_pixel = src[x];
            let f_r = (first_pixel >> 16) & 0xFF;
            let f_g = (first_pixel >> 8) & 0xFF;
            let f_b = first_pixel & 0xFF;

            let mut sum_r = f_r * (r as u32 + 1);
            let mut sum_g = f_g * (r as u32 + 1);
            let mut sum_b = f_b * (r as u32 + 1);

            for y in 1..=r.min(h - 1) {
                let px = src[y * w + x];
                sum_r += (px >> 16) & 0xFF;
                sum_g += (px >> 8) & 0xFF;
                sum_b += px & 0xFF;
            }

            for y in 0..h {
                let avg_r = sum_r / div;
                let avg_g = sum_g / div;
                let avg_b = sum_b / div;
                dst[y * w + x] = (0xFF << 24) | (avg_r << 16) | (avg_g << 8) | avg_b;

                let top_idx = if y >= r { y - r } else { 0 };
                let bottom_idx = (y + r + 1).min(h - 1);

                let top_px = src[top_idx * w + x];
                let bottom_px = src[bottom_idx * w + x];

                sum_r = sum_r + ((bottom_px >> 16) & 0xFF) - ((top_px >> 16) & 0xFF);
                sum_g = sum_g + ((bottom_px >> 8) & 0xFF) - ((top_px >> 8) & 0xFF);
                sum_b = sum_b + (bottom_px & 0xFF) - (top_px & 0xFF);
            }
        }
    }

    #[inline(always)]
    pub fn get_blurred_pixel(&self, x: usize, y: usize) -> (u8, u8, u8) {
        if self.width == 0 || self.height == 0 {
            return (0, 0, 0);
        }
        let down_x = (if self.scale > 1 { x / self.scale } else { x }).min(self.width - 1);
        let down_y = (if self.scale > 1 { y / self.scale } else { y }).min(self.height - 1);
        let px = self.blurred_buffer[down_y * self.width + down_x];
        (
            ((px >> 16) & 0xFF) as u8,
            ((px >> 8) & 0xFF) as u8,
            (px & 0xFF) as u8,
        )
    }

    /// Computes the average perceived luminance (ITU-R BT.601) of the desktop backdrop in the given bounding box.
    /// Returns 0.0 to 255.0. Luminance > 135.0 indicates bright background requiring dark charcoal text.
    pub fn get_region_luminance(&self, x: f32, y: f32, w: f32, h: f32) -> f32 {
        if self.width == 0 || self.height == 0 || w <= 0.0 || h <= 0.0 || !self.has_capture {
            return 0.0;
        }

        let start_x = (x + 8.0).max(0.0) as usize;
        let end_x = (x + w - 8.0).max(start_x as f32) as usize;
        let start_y = (y + 4.0).max(0.0) as usize;
        let end_y = (y + h - 4.0).max(start_y as f32) as usize;

        let span_x = end_x.saturating_sub(start_x);
        let span_y = end_y.saturating_sub(start_y);
        let step_x = (span_x / 16).max(2);
        let step_y = (span_y / 4).max(1);

        let mut total_lum = 0.0f32;
        let mut count = 0usize;

        for sy in (start_y..=end_y).step_by(step_y) {
            for sx in (start_x..=end_x).step_by(step_x) {
                let (r, g, b) = self.get_blurred_pixel(sx, sy);
                let lum = 0.299 * (r as f32) + 0.587 * (g as f32) + 0.114 * (b as f32);
                total_lum += lum;
                count += 1;
            }
        }

        if count > 0 {
            total_lum / (count as f32)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_region_luminance() {
        let mut bd = BackdropBlur::new(200, 100);
        bd.has_capture = true;
        bd.raw_buffer.fill(0xFFFFFFFF);
        bd.apply_optical_blur(2);
        let lum_white = bd.get_region_luminance(10.0, 10.0, 80.0, 30.0);
        assert!(lum_white > 250.0, "White luminance must be near 255, got {}", lum_white);

        bd.raw_buffer.fill(0xFF000000);
        bd.apply_optical_blur(2);
        let lum_black = bd.get_region_luminance(10.0, 10.0, 80.0, 30.0);
        assert!(lum_black < 5.0, "Black luminance must be near 0, got {}", lum_black);
    }

    #[test]
    fn test_masked_screencopy_prevents_self_capture_bleed() {
        let mut bd = BackdropBlur::new(820, 240);
        let src_w = 820usize;
        let src_h = 240usize;
        let stride = src_w * 4;
        let mut frame = vec![0u8; stride * src_h];
        // Clean blue sky (B=204, G=153, R=102 in BGR little-endian)
        for y in 0..src_h {
            for x in 0..src_w {
                let idx = (y * src_w + x) * 4;
                let inside_island = x >= 282 && x <= 538 && y >= 8 && y <= 40;
                if inside_island {
                    // Self-drawn neon green dot inside excluded pill rect
                    frame[idx] = 0;
                    frame[idx + 1] = 255;
                    frame[idx + 2] = 0;
                    frame[idx + 3] = 255;
                } else {
                    frame[idx] = 204;
                    frame[idx + 1] = 153;
                    frame[idx + 2] = 102;
                    frame[idx + 3] = 255;
                }
            }
        }
        bd.ingest_screencopy_masked(
            &frame,
            src_w,
            src_h,
            stride,
            false,
            true,
            Some((282.0, 8.0, 256.0, 32.0)),
            820,
            240,
        );
        let (r, g, b) = bd.get_blurred_pixel(410, 24);
        assert!(b > 180 && r < 120 && g < 170, "Green self-capture leaked into backdrop: rgb=({r},{g},{b})");
    }
}
