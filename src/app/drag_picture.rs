//! The label at the pointer, drawn for the compositor. While files are over other programs, GPUI
//! can't draw it.

use gpui::{DevicePixels, Hsla, Rgba, SvgRenderer, SvgTextFont, size};

use super::look::{INNER_CORNER, SMALL};

/// A longer text would cover too much of what is below it.
const LONGEST: usize = 60;
/// Below the pointer, which would cover the text.
pub const LEFT: f32 = 10.0;
pub const TOP: f32 = 14.0;
const HEIGHT: f32 = 28.0;

/// The fonts that GPUI tries on Linux, in its order, so that the label looks like the window.
const FONTS: &str = "IBM Plex Sans, Helvetica, Segoe UI, Ubuntu, Adwaita Sans, Cantarell, \
    Noto Sans, DejaVu Sans, Arial, sans-serif";

/// The picture's upper left corner belongs at the pointer.
#[derive(Clone, PartialEq)]
pub struct Picture {
    /// Blue, green, red and alpha. The colors are multiplied by alpha.
    pub pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// How many pixels are one of the screen's units.
    pub scale: f32,
}

/// The first call finds the system's fonts, so it takes a moment. Without a font, there is none.
pub fn draw(
    text: &str,
    [back, front]: [Hsla; 2],
    scale: f32,
    svg: &SvgRenderer,
) -> Option<Picture> {
    let font = SvgTextFont {
        family: FONTS,
        size: SMALL,
        weight: "400",
        style: "normal",
    };
    let text = shorten(text);
    let long = svg.measure_text_width(&text, &font).ok()?;
    if long <= 0.0 {
        return None;
    }
    let box_width = (long + 16.0).ceil();
    let (width, height) = (LEFT + box_width, TOP + HEIGHT);
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
<rect x="{LEFT}" y="{TOP}" width="{box_width}" height="{HEIGHT}" rx="{INNER_CORNER}" fill="{}"/>
<text xml:space="preserve" x="{}" y="{}" font-family="{}" font-size="{SMALL}" fill="{}">{}</text>
</svg>"#,
        name(back),
        LEFT + 8.0,
        // Letters stand on this line, so that they are in the middle.
        TOP + HEIGHT / 2.0 + SMALL * 0.36,
        font.family,
        name(front),
        escape(&text),
    );
    let scale = scale.clamp(1.0, 4.0);
    let pixels = |length: f32| DevicePixels((length * scale) as i32);
    let whole = gpui::SvgSize::ExactSize(size(pixels(width), pixels(height)));
    let image = svg.parse_svg(source.as_bytes()).ok()?;
    let image = svg.render_parsed(&image, whole).ok()?;
    let (size, mut pixels) = (image.size(0), image.as_bytes(0)?.to_vec());
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        for color in &mut pixel[..3] {
            *color = ((u32::from(*color) * alpha + 127) / 255) as u8;
        }
    }
    Some(Picture {
        pixels,
        width: size.width.into(),
        height: size.height.into(),
        scale,
    })
}

/// The beginning and the end, which tells the kind of file.
fn shorten(text: &str) -> String {
    let count = text.chars().count();
    if count <= LONGEST {
        return text.to_owned();
    }
    let end = LONGEST / 3;
    let start = text.chars().take(LONGEST - end - 1);
    let end = text.chars().skip(count - end);
    start.chain(['…']).chain(end).collect()
}

/// As SVG writes it.
fn name(color: Hsla) -> String {
    format!("#{:06x}", u32::from(Rgba::from(color)) >> 8)
}

fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            // XML has no way to write these.
            '\u{fffe}' | '\u{ffff}' => '\u{fffd}'.to_string(),
            c => c.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn long_names_keep_their_ending() {
        assert_eq!(shorten("short.txt"), "short.txt");
        let long = shorten(&format!("{}ü.tar.gz", "a".repeat(300)));
        assert_eq!(long.chars().count(), LONGEST);
        assert!(long.starts_with("aaa") && long.ends_with("aü.tar.gz") && long.contains('…'));
    }

    #[test]
    fn the_label_is_drawn() {
        let svg = SvgRenderer::new(Arc::new(()));
        let colors = [gpui::rgb(0x2563eb).into(), gpui::rgb(0xffffff).into()];
        let draw = |text, scale| draw(text, colors, scale, &svg).unwrap();
        let picture = draw("a <b> & c.txt", 1.0);
        let (width, height) = (picture.width as usize, picture.height as usize);
        assert_eq!(picture.pixels.len(), width * height * 4);
        assert_eq!(height, 42);
        let at = |x: usize, y: usize| &picture.pixels[(y * width + x) * 4..][..4];
        assert_eq!(at(0, 0), [0; 4], "nothing right at the pointer");
        assert_eq!(at(14, 28), [0xeb, 0x63, 0x25, 0xff]);
        let all = picture.pixels.as_chunks::<4>().0;
        let bright = all.iter().filter(|pixel| pixel[2] > 0xa0);
        assert!(bright.count() > 20, "there is text");
        // The colors are never brighter than alpha allows.
        let is_fine = |pixel: &[u8; 4]| pixel[..3].iter().all(|color| *color <= pixel[3]);
        assert!(all.iter().all(is_fine));
        let large = draw("a <b> & c.txt", 2.0);
        assert_eq!(large.height, 84);
        assert_eq!(large.width, picture.width * 2);
        draw("a\u{ffff}b \u{fffd} 日本 é", 1.0);
    }
}
