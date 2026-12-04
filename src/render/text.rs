//! Ultra-fast Fontdue Text Rasterizer with Linux native font fallback & glyph cache
//! Supports Latin, Cyrillic, Greek (Noto Sans / Inter / DejaVu) + Symbols (Noto Sans Symbols 2)
//! + Korean + CJK fallback via fontconfig / /usr/share/fonts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fontdue::{Font, FontSettings, Metrics};

use super::buffer::PixelBuffer;
use super::primitives::Color;

pub struct TextRenderer {
    pub regular: Option<Font>,
    pub bold: Option<Font>,
    pub symbols: Option<Font>,
    pub korean: Option<Font>,
    pub cjk: Option<Font>,
    glyph_cache: RefCell<HashMap<(u8, char, u16), (Metrics, Vec<u8>)>>,
}

impl TextRenderer {
    pub fn new() -> Self {
        let regular = Self::load_first(&[
            Self::fc_match_path("sans:weight=regular"),
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto/NotoSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation/LiberationSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf")),
        ]);

        let bold = Self::load_first(&[
            Self::fc_match_path("sans:weight=bold"),
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto/NotoSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation/LiberationSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf")),
        ]);

        let symbols = Self::load_first(&[
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")),
            Self::fc_match_path("Noto Sans Symbols 2"),
        ]);

        let korean = Self::load_first_with_glyph(
            &[
                Self::fc_match_path(":lang=ko"),
                Some(PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/noto/NotoSansCJKkr-Regular.otf")),
            ],
            '한',
        );

        let cjk = Self::load_first_with_glyph(
            &[
                Self::fc_match_path(":lang=ja"),
                Some(PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc")),
                Some(PathBuf::from("/usr/share/fonts/noto/NotoSansCJKjp-Regular.otf")),
            ],
            'あ',
        );

        Self {
            regular,
            bold,
            symbols,
            korean,
            cjk,
            glyph_cache: RefCell::new(HashMap::with_capacity(512)),
        }
    }

    fn fc_match_path(pattern: &str) -> Option<PathBuf> {
        let out = Command::new("fc-match")
            .args(["-f", "%{file}", pattern])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }

    fn load_first_with_glyph(candidates: &[Option<PathBuf>], sample: char) -> Option<Font> {
        for cand in candidates.iter().flatten() {
            if let Some(font) = Self::load_font(cand) {
                if font.lookup_glyph_index(sample) != 0 {
                    return Some(font);
                }
            }
        }
        None
    }

    fn load_first(candidates: &[Option<PathBuf>]) -> Option<Font> {
        for cand in candidates.iter().flatten() {
            if let Some(font) = Self::load_font(cand) {
                return Some(font);
            }
        }
        None
    }

    fn load_font(path: &Path) -> Option<Font> {
        let data = fs::read(path).ok()?;
        Font::from_bytes(data, FontSettings::default()).ok()
    }

    #[inline]
    fn is_invisible_format_char(ch: char) -> bool {
        matches!(ch, '\u{FE0E}' | '\u{FE0F}' | '\u{200B}' | '\u{200D}')
    }

    /// Selects the best font slot & reference that contains the glyph for `ch`
    fn find_font_for_char(&self, ch: char, is_bold: bool) -> Option<(u8, &Font)> {
        if is_bold {
            if let Some(f) = self.bold.as_ref() {
                if f.lookup_glyph_index(ch) != 0 {
                    return Some((1, f));
                }
            }
        }

        if let Some(f) = self.regular.as_ref() {
            if f.lookup_glyph_index(ch) != 0 {
                return Some((0, f));
            }
        }

        if let Some(sym) = self.symbols.as_ref() {
            if sym.lookup_glyph_index(ch) != 0 {
                return Some((2, sym));
            }
        }

        if let Some(kr) = self.korean.as_ref() {
            if kr.lookup_glyph_index(ch) != 0 {
                return Some((3, kr));
            }
        }

        if let Some(cjk) = self.cjk.as_ref() {
            if cjk.lookup_glyph_index(ch) != 0 {
                return Some((4, cjk));
            }
        }

        if is_bold {
            self.bold
                .as_ref()
                .map(|f| (1u8, f))
                .or_else(|| self.regular.as_ref().map(|f| (0u8, f)))
        } else {
            self.regular.as_ref().map(|f| (0u8, f))
        }
    }

    pub fn measure_text(&self, text: &str, size: f32, is_bold: bool) -> (f32, f32) {
        let mut total_width = 0.0;
        let mut max_height = size;

        for ch in text.chars() {
            if Self::is_invisible_format_char(ch) {
                continue;
            }
            if let Some((_, font)) = self.find_font_for_char(ch, is_bold) {
                if font.lookup_glyph_index(ch) != 0 {
                    let metrics = font.metrics(ch, size);
                    total_width += metrics.advance_width;
                    max_height = max_height.max(metrics.height as f32);
                } else if (ch as u32) >= 0x3000 {
                    total_width += size * 0.95;
                } else {
                    total_width += size * 0.55;
                }
            } else {
                total_width += size * 0.55;
            }
        }

        (total_width, max_height)
    }

    fn with_rasterized_glyph<F>(&self, font_id: u8, font: &Font, ch: char, size: f32, f: F)
    where
        F: FnOnce(&Metrics, &[u8]),
    {
        let size_key = (size * 10.0).round().clamp(10.0, 2000.0) as u16;
        let key = (font_id, ch, size_key);
        {
            let cache = self.glyph_cache.borrow();
            if let Some((m, bmp)) = cache.get(&key) {
                f(m, bmp);
                return;
            }
        }

        let (m, bmp) = font.rasterize(ch, size);
        f(&m, &bmp);
        let mut cache = self.glyph_cache.borrow_mut();
        if cache.len() > 2048 {
            cache.clear();
        }
        cache.insert(key, (m, bmp));
    }

    /// Renders text at (x, y) baseline with anti-aliasing and CJK/symbol fallback
    pub fn draw_text(
        &self,
        buf: &mut PixelBuffer,
        text: &str,
        start_x: f32,
        baseline_y: f32,
        size: f32,
        color: Color,
        is_bold: bool,
    ) -> f32 {
        let mut current_x = start_x;

        for ch in text.chars() {
            if Self::is_invisible_format_char(ch) {
                continue;
            }
            let Some((font_id, font)) = self.find_font_for_char(ch, is_bold) else {
                current_x += size * 0.55;
                continue;
            };

            let mut advance = 0.0;
            self.with_rasterized_glyph(font_id, font, ch, size, |metrics, bitmap| {
                let char_x = current_x + metrics.xmin as f32;
                let char_y = baseline_y - metrics.ymin as f32 - metrics.height as f32;

                for r in 0..metrics.height {
                    let py = (char_y + r as f32).round() as i32;
                    if py < 0 || py >= buf.height as i32 {
                        continue;
                    }

                    for c in 0..metrics.width {
                        let px = (char_x + c as f32).round() as i32;
                        if px < 0 || px >= buf.width as i32 {
                            continue;
                        }

                        let coverage = bitmap[r * metrics.width + c] as f32 / 255.0;
                        if coverage > 0.0 {
                            buf.blend_pixel(
                                px as usize,
                                py as usize,
                                color.r,
                                color.g,
                                color.b,
                                coverage * color.a,
                            );
                        }
                    }
                }

                advance = metrics.advance_width;
            });

            current_x += advance;
        }

        current_x
    }

    /// Renders truncated text with ellipsis ("...") if exceeding max_width
    pub fn draw_text_truncated(
        &self,
        buf: &mut PixelBuffer,
        text: &str,
        start_x: f32,
        baseline_y: f32,
        size: f32,
        max_width: f32,
        color: Color,
        is_bold: bool,
    ) -> f32 {
        let (full_w, _) = self.measure_text(text, size, is_bold);
        if full_w <= max_width {
            return self.draw_text(buf, text, start_x, baseline_y, size, color, is_bold);
        }

        let (ellipsis_w, _) = self.measure_text("...", size, is_bold);
        let target_w = (max_width - ellipsis_w).max(0.0);

        let mut truncated = String::new();
        let mut cur_w = 0.0;

        for ch in text.chars() {
            let (cw, _) = self.measure_text(&ch.to_string(), size, is_bold);
            if cur_w + cw > target_w {
                break;
            }
            truncated.push(ch);
            cur_w += cw;
        }
        truncated.push_str("...");

        self.draw_text(buf, &truncated, start_x, baseline_y, size, color, is_bold)
    }

    /// Renders text with sub-pixel horizontal clipping bounds [min_clip_x, max_clip_x]
    pub fn draw_text_clipped(
        &self,
        buf: &mut PixelBuffer,
        text: &str,
        start_x: f32,
        baseline_y: f32,
        size: f32,
        color: Color,
        is_bold: bool,
        min_clip_x: f32,
        max_clip_x: f32,
    ) -> f32 {
        let mut current_x = start_x;

        for ch in text.chars() {
            if Self::is_invisible_format_char(ch) {
                continue;
            }
            let Some((font_id, font)) = self.find_font_for_char(ch, is_bold) else {
                current_x += size * 0.55;
                continue;
            };

            let mut advance = 0.0;
            self.with_rasterized_glyph(font_id, font, ch, size, |metrics, bitmap| {
                let char_x = current_x + metrics.xmin as f32;
                let char_y = baseline_y - metrics.ymin as f32 - metrics.height as f32;
                advance = metrics.advance_width;

                if char_x > max_clip_x || char_x + (metrics.width as f32) < min_clip_x {
                    return;
                }

                for r in 0..metrics.height {
                    let py = (char_y + r as f32).round() as i32;
                    if py < 0 || py >= buf.height as i32 {
                        continue;
                    }

                    for c in 0..metrics.width {
                        let px_f = char_x + c as f32;
                        if px_f < min_clip_x || px_f > max_clip_x {
                            continue;
                        }
                        let px = px_f.round() as i32;
                        if px < 0 || px >= buf.width as i32 {
                            continue;
                        }

                        let coverage = bitmap[r * metrics.width + c] as f32 / 255.0;
                        if coverage > 0.0 {
                            buf.blend_pixel(
                                px as usize,
                                py as usize,
                                color.r,
                                color.g,
                                color.b,
                                coverage * color.a,
                            );
                        }
                    }
                }
            });

            current_x += advance;
        }

        current_x
    }
}
