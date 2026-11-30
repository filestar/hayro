//! Appearances for annotations that carry none (no `AP` entry).
//!
//! Shared by hayro-interpret (which draws them) and hayro-write (which flattens them into a copied page), so a page
//! looks the same rendered and copied.
//!
//! PDF 2.0 requires an appearance stream for every visible annotation, but many writers leave it out for
//! the markup annotations (lines, shapes, ink, text highlights) and let the viewer draw them. Acrobat, pdf.js
//! and Aspose do. This module writes a small content stream for each such annotation, following pdf.js's
//! rules (`src/core/annotation.js`): the same default colours, widths and shapes, so a file draws the same
//! here as in the viewers people check it with. A `FreeText` annotation draws its `Contents` in Helvetica, as
//! Acrobat and pdf.js do; that appearance needs two fonts its caller provides (`Synthesised::fonts`). The `Text`
//! note icon is not drawn: it needs icons of the viewer's own.

use crate::object::dict::keys::{
    BORDER, BS, C, CA, CONTENTS, D, DA, IC, INKLIST, L, Q, QUADPOINTS, RECT, S, SUBTYPE, VERTICES, W,
};
use crate::object::{Array, Dict, Name, Rect};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

/// A synthesised appearance: content stream operators in default user space, plus how to composite them.
#[derive(Debug, Clone)]
pub struct Synthesised {
    /// The operators, in default user space (no resources needed).
    pub ops: String,
    /// The annotation's constant opacity (`CA`), applied to the appearance as a whole (a transparency group).
    pub opacity: f32,
    /// Text highlights multiply with what is under them.
    pub multiply: bool,
    /// The operators use the FreeText fonts ([`FREETEXT_FONT_WIN_ANSI`], [`FREETEXT_FONT_LATIN_EXT_A`]).
    pub fonts: bool,
}

enum Colour {
    /// The key is not there: the subtype's default applies.
    Absent,
    /// An empty array: transparent, nothing is painted.
    Transparent,
    Components(Vec<f32>),
}

fn colour(annot: &Dict<'_>, key: &[u8]) -> Colour {
    match annot.get::<Array<'_>>(key) {
        None => Colour::Absent,
        Some(array) => {
            let components: Vec<f32> = array.iter::<f32>().collect();
            match components.len() {
                1 | 3 | 4 => Colour::Components(components),
                _ => Colour::Transparent,
            }
        }
    }
}

/// The colour operator for components, `stroke` picking `RG` over `rg`.
fn colour_op(components: &[f32], stroke: bool) -> String {
    let mut out = String::new();
    for c in components {
        let _ = write!(out, "{} ", num(c.clamp(0.0, 1.0)));
    }
    out.push_str(match (components.len(), stroke) {
        (1, true) => "G",
        (1, false) => "g",
        (3, true) => "RG",
        (3, false) => "rg",
        (_, true) => "K",
        (_, false) => "k",
    });
    out
}

fn num(v: f32) -> String {
    let mut s = format!("{v:.4}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" { "0".to_string() } else { s }
}

/// The border width: `BS` `W`, else the third number of `Border`, else 1 (the specification's default).
fn border_width(annot: &Dict<'_>) -> f32 {
    if let Some(w) = annot.get::<Dict<'_>>(BS).and_then(|bs| bs.get::<f32>(W)) {
        return w.max(0.0);
    }
    if let Some(border) = annot.get::<Array<'_>>(BORDER) {
        let values: Vec<f32> = border.iter::<f32>().collect();
        if values.len() >= 3 {
            return values[2].max(0.0);
        }
    }
    1.0
}

/// The dash pattern operator of a border: `BS` with `/S /D` and its `D` (default `[3]`), else the fourth entry of
/// `Border`, else solid.
fn dash(annot: &Dict<'_>) -> String {
    let pattern = |values: Vec<f32>| -> String {
        if values.is_empty() || values.iter().all(|v| *v <= 0.0) || values.iter().any(|v| *v < 0.0) {
            return "[] 0 d".to_string();
        }
        let parts: Vec<String> = values.iter().map(|v| num(*v)).collect();
        format!("[{}] 0 d", parts.join(" "))
    };
    if let Some(bs) = annot.get::<Dict<'_>>(BS) {
        if bs.get::<Name<'_>>(S).is_some_and(|s| s.as_ref() == b"D") {
            return pattern(
                bs.get::<Array<'_>>(D)
                    .map(|a| numbers(&a))
                    .unwrap_or_else(|| alloc::vec![3.0]),
            );
        }
        return "[] 0 d".to_string();
    }
    if let Some(border) = annot.get::<Array<'_>>(BORDER)
        && let Some(d) = border.iter::<Array<'_>>().next()
    {
        return pattern(numbers(&d));
    }
    "[] 0 d".to_string()
}

fn numbers(array: &Array<'_>) -> Vec<f32> {
    array.iter::<f32>().filter(|v| v.is_finite()).collect()
}

fn polyline(out: &mut String, points: &[f32]) -> bool {
    if points.len() < 4 {
        return false;
    }
    for (i, p) in points.as_chunks::<2>().0.iter().enumerate() {
        let _ = write!(
            out,
            "{} {} {} ",
            num(p[0]),
            num(p[1]),
            if i == 0 { "m" } else { "l" }
        );
    }
    true
}

/// Synthesise the appearance of an annotation without `AP`, or `None` when it draws nothing.
pub fn synthesise(annot: &Dict<'_>) -> Option<Synthesised> {
    let subtype = annot.get::<Name<'_>>(SUBTYPE)?;
    let opacity = annot.get::<f32>(CA).unwrap_or(1.0).clamp(0.0, 1.0);
    if opacity == 0.0 {
        return None;
    }
    let stroke = |default: &[f32]| -> Option<String> {
        match colour(annot, C) {
            Colour::Absent => Some(colour_op(default, true)),
            Colour::Transparent => None,
            Colour::Components(c) => Some(colour_op(&c, true)),
        }
    };
    let black = [0.0_f32, 0.0, 0.0];
    let mut ops = String::new();
    let mut multiply = false;
    match subtype.as_ref() {
        b"Line" => {
            let l = numbers(&annot.get::<Array<'_>>(L)?);
            if l.len() < 4 {
                return None;
            }
            let colour = stroke(&black)?;
            let width = match border_width(annot) {
                0.0 => 1.0,
                w => w,
            };
            let _ = write!(ops, "{colour} {} w ", num(width));
            polyline(&mut ops, &l[..4]);
            ops.push('S');
        }
        b"PolyLine" | b"Polygon" => {
            let vertices = numbers(&annot.get::<Array<'_>>(VERTICES)?);
            let closed = subtype.as_ref() == b"Polygon";
            let colour = stroke(&black)?;
            let width = match border_width(annot) {
                0.0 => 1.0,
                w => w,
            };
            let fill = match (closed, colour_or_none(annot, IC)) {
                (true, Some(fill)) => Some(fill),
                _ => None,
            };
            let _ = write!(ops, "{colour} {} w ", num(width));
            if let Some(fill) = &fill {
                let _ = write!(ops, "{fill} ");
            }
            if !polyline(&mut ops, &vertices) {
                return None;
            }
            ops.push_str(match (closed, fill.is_some()) {
                (true, true) => "b",
                (true, false) => "s",
                _ => "S",
            });
        }
        b"Ink" => {
            let ink = annot.get::<Array<'_>>(INKLIST)?;
            let colour = stroke(&black)?;
            let width = match border_width(annot) {
                0.0 => 1.0,
                w => w,
            };
            let _ = write!(ops, "{colour} {} w 1 J 1 j ", num(width));
            let mut any = false;
            for stroke_points in ink.iter::<Array<'_>>() {
                let points = numbers(&stroke_points);
                if polyline(&mut ops, &points) {
                    any = true;
                } else if points.len() == 2 {
                    // A single point: a dot, as a zero-length round-capped line.
                    let _ = write!(ops, "{0} {1} m {0} {1} l ", num(points[0]), num(points[1]));
                    any = true;
                }
            }
            if !any {
                return None;
            }
            ops.push('S');
        }
        b"Square" | b"Circle" => {
            let rect = annot.get::<Rect>(RECT)?;
            let width = border_width(annot);
            let fill = colour_or_none(annot, IC);
            // pdf.js: a zero-width border with no fill would be a hairline nobody asked for.
            if width == 0.0 && fill.is_none() {
                return None;
            }
            let colour = if width > 0.0 { stroke(&black) } else { None };
            if colour.is_none() && fill.is_none() {
                return None;
            }
            let half = (width / 2.0) as f64;
            let (x0, y0) = (rect.x0.min(rect.x1) + half, rect.y0.min(rect.y1) + half);
            let (rw, rh) = (
                rect.x0.max(rect.x1) - rect.x0.min(rect.x1),
                rect.y0.max(rect.y1) - rect.y0.min(rect.y1),
            );
            let (w, h) = ((rw - 2.0 * half).max(0.0), (rh - 2.0 * half).max(0.0));
            if let Some(colour) = &colour {
                let _ = write!(ops, "{colour} {} w ", num(width));
            }
            if let Some(fill) = &fill {
                let _ = write!(ops, "{fill} ");
            }
            if subtype.as_ref() == b"Square" {
                let _ = write!(
                    ops,
                    "{} {} {} {} re ",
                    num(x0 as f32),
                    num(y0 as f32),
                    num(w as f32),
                    num(h as f32)
                );
            } else {
                // Four Bézier quarters, as pdf.js writes them.
                const K: f64 = 0.552_284_749_8;
                let (rx, ry) = (w / 2.0, h / 2.0);
                let (cx, cy) = (x0 + rx, y0 + ry);
                let (ox, oy) = (rx * K, ry * K);
                let p = |v: f64| num(v as f32);
                let _ = write!(
                    ops,
                    "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c h ",
                    p(cx),
                    p(cy + ry),
                    p(cx + ox),
                    p(cy + ry),
                    p(cx + rx),
                    p(cy + oy),
                    p(cx + rx),
                    p(cy),
                    p(cx + rx),
                    p(cy - oy),
                    p(cx + ox),
                    p(cy - ry),
                    p(cx),
                    p(cy - ry),
                    p(cx - ox),
                    p(cy - ry),
                    p(cx - rx),
                    p(cy - oy),
                    p(cx - rx),
                    p(cy),
                    p(cx - rx),
                    p(cy + oy),
                    p(cx - ox),
                    p(cy + ry),
                    p(cx),
                    p(cy + ry),
                );
            }
            ops.push_str(match (colour.is_some(), fill.is_some()) {
                (true, true) => "B",
                (true, false) => "S",
                _ => "f",
            });
        }
        b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly" => {
            let quads = numbers(&annot.get::<Array<'_>>(QUADPOINTS)?);
            if quads.len() < 8 {
                return None;
            }
            let highlight = subtype.as_ref() == b"Highlight";
            let colour = match (colour(annot, C), highlight) {
                (Colour::Transparent, _) => return None,
                (Colour::Components(c), h) => colour_op(&c, !h),
                (Colour::Absent, true) => colour_op(&[1.0, 1.0, 0.0], false),
                (Colour::Absent, false) => colour_op(&black, true),
            };
            let _ = write!(ops, "{colour} ");
            match subtype.as_ref() {
                b"Underline" => ops.push_str("[] 0 d 0.571 w "),
                b"StrikeOut" | b"Squiggly" => ops.push_str("[] 0 d 1 w "),
                _ => {}
            }
            for q in quads.as_chunks::<8>().0 {
                // Points in the order Acrobat writes them: upper left, upper right, lower left, lower right.
                let (p0, p1, p2, p3) = ((q[0], q[1]), (q[2], q[3]), (q[4], q[5]), (q[6], q[7]));
                match subtype.as_ref() {
                    b"Highlight" => {
                        let _ = write!(
                            ops,
                            "{} {} m {} {} l {} {} l {} {} l f ",
                            num(p0.0),
                            num(p0.1),
                            num(p1.0),
                            num(p1.1),
                            num(p3.0),
                            num(p3.1),
                            num(p2.0),
                            num(p2.1)
                        );
                    }
                    b"Underline" => {
                        let _ = write!(
                            ops,
                            "{} {} m {} {} l S ",
                            num(p2.0),
                            num(p2.1 + 1.3),
                            num(p3.0),
                            num(p3.1 + 1.3)
                        );
                    }
                    b"StrikeOut" => {
                        let _ = write!(
                            ops,
                            "{} {} m {} {} l S ",
                            num((p0.0 + p2.0) / 2.0),
                            num((p0.1 + p2.1) / 2.0),
                            num((p1.0 + p3.0) / 2.0),
                            num((p1.1 + p3.1) / 2.0)
                        );
                    }
                    _ => {
                        let h = (p0.1 - p2.1) / 6.0;
                        let (mut x, y, end) = (p2.0, p2.1, p3.0);
                        if !(h.is_finite() && x.is_finite() && end.is_finite())
                            || end - x > 100_000.0
                        {
                            continue;
                        }
                        let mut shift = h;
                        let _ = write!(ops, "{} {} m ", num(x), num(y + shift));
                        while x < end {
                            x += 2.0;
                            shift = if shift == 0.0 { h } else { 0.0 };
                            let _ = write!(ops, "{} {} l ", num(x), num(y + shift));
                        }
                        ops.push_str("S ");
                    }
                }
            }
            multiply = highlight;
        }
        b"Link" => {
            // Acrobat draws a link's border (pdf.js leaves it to its HTML layer): `BS`/`Border` width, 1 by default
            // and none at 0, in `C`, black when `C` is missing or empty, dashed for `/S /D`. Every other style
            // (underline, bevelled, inset) is drawn as a solid rectangle, as Acrobat does.
            let rect = annot.get::<Rect>(RECT)?;
            let width = border_width(annot);
            if width == 0.0 {
                return None;
            }
            let colour = match colour(annot, C) {
                Colour::Components(c) => colour_op(&c, true),
                _ => colour_op(&black, true),
            };
            let half = (width / 2.0) as f64;
            let (x0, y0) = (rect.x0.min(rect.x1) + half, rect.y0.min(rect.y1) + half);
            let w = (rect.x0.max(rect.x1) - rect.x0.min(rect.x1) - 2.0 * half).max(0.0);
            let h = (rect.y0.max(rect.y1) - rect.y0.min(rect.y1) - 2.0 * half).max(0.0);
            let _ = write!(ops, "{colour} {} w {} ", num(width), dash(annot));
            let _ = write!(
                ops,
                "{} {} {} {} re S",
                num(x0 as f32),
                num(y0 as f32),
                num(w as f32),
                num(h as f32)
            );
        }
        b"FreeText" => return freetext(annot, opacity),
        _ => return None,
    }
    Some(Synthesised {
        ops,
        opacity,
        multiply,
        fonts: false,
    })
}

/// The font resource names a FreeText appearance uses: Helvetica in WinAnsi, and Helvetica with the Latin
/// Extended-A letters (U+0100..U+017F) at codes 128..255 ([`latin_ext_a_glyph_names`]). A drawing caller gives
/// them with [`freetext_resources_bytes`]; a copying caller writes them as two Type 1 fonts with those names.
pub const FREETEXT_FONT_WIN_ANSI: &[u8] = b"HayroHelv";
/// See [`FREETEXT_FONT_WIN_ANSI`].
pub const FREETEXT_FONT_LATIN_EXT_A: &[u8] = b"HayroHelvExtA";

/// The glyph names of the second FreeText font's codes 128..255 (U+0100..U+017F in order).
pub fn latin_ext_a_glyph_names() -> impl Iterator<Item = &'static str> {
    LATIN_EXT_A.iter().map(|(name, _)| *name)
}

/// The bytes of a resources dictionary (`<< /Font << ... >> >>`) with the two FreeText fonts, for a renderer
/// drawing a synthesised appearance whose `fonts` is set.
pub fn freetext_resources_bytes() -> Vec<u8> {
    let mut s =
        String::from("<< /Font << /HayroHelv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica ");
    s.push_str("/Encoding /WinAnsiEncoding >> /HayroHelvExtA << /Type /Font /Subtype /Type1 ");
    s.push_str("/BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding ");
    s.push_str("/Differences [128");
    for name in latin_ext_a_glyph_names() {
        s.push_str(" /");
        s.push_str(name);
    }
    s.push_str("] >> >> >> >>");
    s.into_bytes()
}

/// The text of a text string (PDF 2.0 7.9.2.2): UTF-16BE or UTF-8 after their byte order marks, else
/// PDFDocEncoding, read as Latin-1 (they agree on the printable characters).
fn text_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]));
        char::decode_utf16(units)
            .map(|c| c.unwrap_or('\u{FFFD}'))
            .collect()
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        bytes.iter().map(|&b| char::from(b)).collect()
    }
}

/// Where a character is drawn: (second font, code, width in 1/1000 em), or `None` when neither font has it.
fn helvetica_code(c: char) -> Option<(bool, u8, u16)> {
    let u = c as u32;
    if (0x100..0x180).contains(&u) {
        let i = (u - 0x100) as usize;
        return Some((true, 128 + i as u8, LATIN_EXT_A[i].1));
    }
    let u = u16::try_from(u).ok()?;
    HELVETICA_WIN_ANSI
        .binary_search_by_key(&u, |e| e.0)
        .ok()
        .map(|i| (false, HELVETICA_WIN_ANSI[i].1, HELVETICA_WIN_ANSI[i].2))
}

fn text_width(s: &str, size: f32) -> f32 {
    s.chars()
        .filter_map(helvetica_code)
        .map(|(_, _, w)| f32::from(w))
        .sum::<f32>()
        * size
        / 1000.0
}

/// The font size and the text colour operator of a default appearance string (`DA`, 12.7.4.3), as in
/// `/Helv 10 Tf 0 g`. A size of 0 (auto) and a missing one are 12.
fn default_appearance(da: &[u8]) -> (f32, String) {
    let text = String::from_utf8_lossy(da);
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    let mut size = 12.0;
    let mut colour = String::from("0 g");
    for (i, t) in tokens.iter().enumerate() {
        let operands = |n: usize| -> Option<Vec<f32>> {
            if i < n {
                return None;
            }
            tokens[i - n..i]
                .iter()
                .map(|v| v.parse::<f32>().ok())
                .collect()
        };
        match *t {
            "Tf" => {
                if let Some(v) = operands(1).and_then(|v| v.first().copied())
                    && v > 0.0
                    && v.is_finite()
                {
                    size = v;
                }
            }
            "g" | "rg" | "k" => {
                let n = match *t {
                    "g" => 1,
                    "rg" => 3,
                    _ => 4,
                };
                if let Some(c) = operands(n) {
                    colour = colour_op(&c, false);
                }
            }
            _ => {}
        }
    }
    (size, colour)
}

/// Breaks `text` into lines no wider than `width`: at line breaks, then between words, and inside a word that is
/// wider than the line on its own (as Acrobat does).
fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split("\r\n").flat_map(|p| p.split(['\r', '\n'])) {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if text_width(&candidate, size) <= width {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(core::mem::take(&mut line));
            }
            for c in word.chars() {
                let mut next = line.clone();
                next.push(c);
                if !line.is_empty() && text_width(&next, size) > width {
                    lines.push(core::mem::take(&mut line));
                    line.push(c);
                } else {
                    line = next;
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// The `Tf ... Tj` operators drawing `line`, switching between the two fonts where it needs to.
fn show_line(out: &mut String, line: &str, size: f32) {
    let mut current: Option<bool> = None;
    for c in line.chars() {
        let Some((ext, code, _)) = helvetica_code(c) else {
            continue;
        };
        if current != Some(ext) {
            if current.is_some() {
                out.push_str(") Tj ");
            }
            let font = if ext {
                FREETEXT_FONT_LATIN_EXT_A
            } else {
                FREETEXT_FONT_WIN_ANSI
            };
            let _ = write!(
                out,
                "/{} {} Tf (",
                core::str::from_utf8(font).unwrap_or_default(),
                num(size)
            );
            current = Some(ext);
        }
        match code {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(char::from(code));
            }
            0x20..=0x7E => out.push(char::from(code)),
            _ => {
                let _ = write!(out, "\\{code:03o}");
            }
        }
    }
    if current.is_some() {
        out.push_str(") Tj ");
    }
}

/// A FreeText annotation without `AP`: its `Contents` in Helvetica at the `DA` size and colour, top-aligned in
/// `Rect` inside the border, wrapped to its width and aligned by `Q`, clipped to `Rect`. Like pdf.js, no background
/// or border is drawn.
fn freetext(annot: &Dict<'_>, opacity: f32) -> Option<Synthesised> {
    let rect = annot.get::<Rect>(RECT)?;
    let (x0, x1) = (rect.x0.min(rect.x1) as f32, rect.x0.max(rect.x1) as f32);
    let (y0, y1) = (rect.y0.min(rect.y1) as f32, rect.y0.max(rect.y1) as f32);
    let contents = annot.get::<crate::object::String<'_>>(CONTENTS)?;
    let text = text_string(contents.as_bytes());
    if text.trim().is_empty() {
        return None;
    }
    let da = annot.get::<crate::object::String<'_>>(DA);
    let (size, colour) = default_appearance(da.as_ref().map_or(&[][..], |d| d.as_bytes()));
    let pad = border_width(annot).min(1.0) + 1.0;
    let width = (x1 - x0 - 2.0 * pad).max(size);
    let align = annot.get::<i32>(Q).unwrap_or(0);
    let line_height = size * 1.15;
    let mut ops = String::new();
    let _ = write!(
        ops,
        "q {} {} {} {} re W n BT {colour} ",
        num(x0),
        num(y0),
        num(x1 - x0),
        num(y1 - y0)
    );
    let mut baseline = y1 - pad - size * 0.718;
    for line in wrap(&text, size, width) {
        if baseline + size < y0 {
            break;
        }
        let w = text_width(&line, size);
        let x = match align {
            1 => x0 + pad + (width - w) / 2.0,
            2 => x1 - pad - w,
            _ => x0 + pad,
        };
        let _ = write!(ops, "1 0 0 1 {} {} Tm ", num(x), num(baseline));
        show_line(&mut ops, &line, size);
        baseline -= line_height;
    }
    ops.push_str("ET Q");
    Some(Synthesised {
        ops,
        opacity,
        multiply: false,
        fonts: true,
    })
}

/// Helvetica in WinAnsi: (Unicode, code, width), from hayro-font's `metrics::HELVETICA` and `win_ansi` tables.
const HELVETICA_WIN_ANSI: &[(u16, u8, u16)] = &[
    (0x0020, 32, 278),
    (0x0021, 33, 278),
    (0x0022, 34, 355),
    (0x0023, 35, 556),
    (0x0024, 36, 556),
    (0x0025, 37, 889),
    (0x0026, 38, 667),
    (0x0027, 39, 191),
    (0x0028, 40, 333),
    (0x0029, 41, 333),
    (0x002A, 42, 389),
    (0x002B, 43, 584),
    (0x002C, 44, 278),
    (0x002D, 45, 333),
    (0x002E, 46, 278),
    (0x002F, 47, 278),
    (0x0030, 48, 556),
    (0x0031, 49, 556),
    (0x0032, 50, 556),
    (0x0033, 51, 556),
    (0x0034, 52, 556),
    (0x0035, 53, 556),
    (0x0036, 54, 556),
    (0x0037, 55, 556),
    (0x0038, 56, 556),
    (0x0039, 57, 556),
    (0x003A, 58, 278),
    (0x003B, 59, 278),
    (0x003C, 60, 584),
    (0x003D, 61, 584),
    (0x003E, 62, 584),
    (0x003F, 63, 556),
    (0x0040, 64, 1015),
    (0x0041, 65, 667),
    (0x0042, 66, 667),
    (0x0043, 67, 722),
    (0x0044, 68, 722),
    (0x0045, 69, 667),
    (0x0046, 70, 611),
    (0x0047, 71, 778),
    (0x0048, 72, 722),
    (0x0049, 73, 278),
    (0x004A, 74, 500),
    (0x004B, 75, 667),
    (0x004C, 76, 556),
    (0x004D, 77, 833),
    (0x004E, 78, 722),
    (0x004F, 79, 778),
    (0x0050, 80, 667),
    (0x0051, 81, 778),
    (0x0052, 82, 722),
    (0x0053, 83, 667),
    (0x0054, 84, 611),
    (0x0055, 85, 722),
    (0x0056, 86, 667),
    (0x0057, 87, 944),
    (0x0058, 88, 667),
    (0x0059, 89, 667),
    (0x005A, 90, 611),
    (0x005B, 91, 278),
    (0x005C, 92, 278),
    (0x005D, 93, 278),
    (0x005E, 94, 469),
    (0x005F, 95, 556),
    (0x0060, 96, 333),
    (0x0061, 97, 556),
    (0x0062, 98, 556),
    (0x0063, 99, 500),
    (0x0064, 100, 556),
    (0x0065, 101, 556),
    (0x0066, 102, 278),
    (0x0067, 103, 556),
    (0x0068, 104, 556),
    (0x0069, 105, 222),
    (0x006A, 106, 222),
    (0x006B, 107, 500),
    (0x006C, 108, 222),
    (0x006D, 109, 833),
    (0x006E, 110, 556),
    (0x006F, 111, 556),
    (0x0070, 112, 556),
    (0x0071, 113, 556),
    (0x0072, 114, 333),
    (0x0073, 115, 500),
    (0x0074, 116, 278),
    (0x0075, 117, 556),
    (0x0076, 118, 500),
    (0x0077, 119, 722),
    (0x0078, 120, 500),
    (0x0079, 121, 500),
    (0x007A, 122, 500),
    (0x007B, 123, 334),
    (0x007C, 124, 260),
    (0x007D, 125, 334),
    (0x007E, 126, 584),
    (0x00A0, 160, 278),
    (0x00A1, 161, 333),
    (0x00A2, 162, 556),
    (0x00A3, 163, 556),
    (0x00A4, 164, 556),
    (0x00A5, 165, 556),
    (0x00A6, 166, 260),
    (0x00A7, 167, 556),
    (0x00A8, 168, 333),
    (0x00A9, 169, 737),
    (0x00AA, 170, 370),
    (0x00AB, 171, 556),
    (0x00AC, 172, 584),
    (0x00AD, 173, 333),
    (0x00AE, 174, 737),
    (0x00AF, 175, 333),
    (0x00B0, 176, 400),
    (0x00B1, 177, 584),
    (0x00B2, 178, 333),
    (0x00B3, 179, 333),
    (0x00B4, 180, 333),
    (0x00B5, 181, 556),
    (0x00B6, 182, 537),
    (0x00B7, 183, 278),
    (0x00B8, 184, 333),
    (0x00B9, 185, 333),
    (0x00BA, 186, 365),
    (0x00BB, 187, 556),
    (0x00BC, 188, 834),
    (0x00BD, 189, 834),
    (0x00BE, 190, 834),
    (0x00BF, 191, 611),
    (0x00C0, 192, 667),
    (0x00C1, 193, 667),
    (0x00C2, 194, 667),
    (0x00C3, 195, 667),
    (0x00C4, 196, 667),
    (0x00C5, 197, 667),
    (0x00C6, 198, 1000),
    (0x00C7, 199, 722),
    (0x00C8, 200, 667),
    (0x00C9, 201, 667),
    (0x00CA, 202, 667),
    (0x00CB, 203, 667),
    (0x00CC, 204, 278),
    (0x00CD, 205, 278),
    (0x00CE, 206, 278),
    (0x00CF, 207, 278),
    (0x00D0, 208, 722),
    (0x00D1, 209, 722),
    (0x00D2, 210, 778),
    (0x00D3, 211, 778),
    (0x00D4, 212, 778),
    (0x00D5, 213, 778),
    (0x00D6, 214, 778),
    (0x00D7, 215, 584),
    (0x00D8, 216, 778),
    (0x00D9, 217, 722),
    (0x00DA, 218, 722),
    (0x00DB, 219, 722),
    (0x00DC, 220, 722),
    (0x00DD, 221, 667),
    (0x00DE, 222, 667),
    (0x00DF, 223, 611),
    (0x00E0, 224, 556),
    (0x00E1, 225, 556),
    (0x00E2, 226, 556),
    (0x00E3, 227, 556),
    (0x00E4, 228, 556),
    (0x00E5, 229, 556),
    (0x00E6, 230, 889),
    (0x00E7, 231, 500),
    (0x00E8, 232, 556),
    (0x00E9, 233, 556),
    (0x00EA, 234, 556),
    (0x00EB, 235, 556),
    (0x00EC, 236, 278),
    (0x00ED, 237, 278),
    (0x00EE, 238, 278),
    (0x00EF, 239, 278),
    (0x00F0, 240, 556),
    (0x00F1, 241, 556),
    (0x00F2, 242, 556),
    (0x00F3, 243, 556),
    (0x00F4, 244, 556),
    (0x00F5, 245, 556),
    (0x00F6, 246, 556),
    (0x00F7, 247, 584),
    (0x00F8, 248, 611),
    (0x00F9, 249, 556),
    (0x00FA, 250, 556),
    (0x00FB, 251, 556),
    (0x00FC, 252, 556),
    (0x00FD, 253, 500),
    (0x00FE, 254, 556),
    (0x00FF, 255, 500),
    (0x0152, 140, 1000),
    (0x0153, 156, 944),
    (0x0160, 138, 667),
    (0x0161, 154, 500),
    (0x0178, 159, 667),
    (0x017D, 142, 611),
    (0x017E, 158, 500),
    (0x0192, 131, 556),
    (0x02C6, 136, 333),
    (0x02DC, 152, 333),
    (0x2013, 150, 556),
    (0x2014, 151, 1000),
    (0x2018, 145, 222),
    (0x2019, 146, 222),
    (0x201A, 130, 222),
    (0x201C, 147, 333),
    (0x201D, 148, 333),
    (0x201E, 132, 333),
    (0x2020, 134, 556),
    (0x2021, 135, 556),
    (0x2022, 149, 350),
    (0x2026, 133, 1000),
    (0x2030, 137, 1000),
    (0x2039, 139, 333),
    (0x203A, 155, 333),
    (0x20AC, 128, 556),
    (0x2122, 153, 1000),
];

/// Glyph names for U+0100..U+017F, encoded at codes 128..255 of the second FreeText font, and their widths.
const LATIN_EXT_A: [(&str, u16); 128] = [
    ("Amacron", 667),
    ("amacron", 556),
    ("Abreve", 667),
    ("abreve", 556),
    ("Aogonek", 667),
    ("aogonek", 556),
    ("Cacute", 722),
    ("cacute", 500),
    ("Ccircumflex", 722),
    ("ccircumflex", 500),
    ("Cdot", 722),
    ("cdot", 500),
    ("Ccaron", 722),
    ("ccaron", 500),
    ("Dcaron", 722),
    ("dcaron", 643),
    ("Dcroat", 722),
    ("dcroat", 556),
    ("Emacron", 667),
    ("emacron", 556),
    ("Ebreve", 667),
    ("ebreve", 556),
    ("Edotaccent", 667),
    ("edotaccent", 556),
    ("Eogonek", 667),
    ("eogonek", 556),
    ("Ecaron", 667),
    ("ecaron", 556),
    ("Gcircumflex", 778),
    ("gcircumflex", 556),
    ("Gbreve", 778),
    ("gbreve", 556),
    ("Gdot", 778),
    ("gdot", 556),
    ("Gcommaaccent", 778),
    ("gcommaaccent", 556),
    ("Hcircumflex", 722),
    ("hcircumflex", 556),
    ("Hbar", 722),
    ("hbar", 556),
    ("Itilde", 278),
    ("itilde", 222),
    ("Imacron", 278),
    ("imacron", 278),
    ("Ibreve", 278),
    ("ibreve", 222),
    ("Iogonek", 278),
    ("iogonek", 222),
    ("Idotaccent", 278),
    ("dotlessi", 278),
    ("IJ", 278),
    ("ij", 222),
    ("Jcircumflex", 500),
    ("jcircumflex", 222),
    ("Kcommaaccent", 667),
    ("kcommaaccent", 500),
    ("kgreenlandic", 500),
    ("Lacute", 556),
    ("lacute", 222),
    ("Lcommaaccent", 556),
    ("lcommaaccent", 222),
    ("Lcaron", 556),
    ("lcaron", 299),
    ("Ldot", 556),
    ("ldot", 222),
    ("Lslash", 556),
    ("lslash", 222),
    ("Nacute", 722),
    ("nacute", 556),
    ("Ncommaaccent", 722),
    ("ncommaaccent", 556),
    ("Ncaron", 722),
    ("ncaron", 556),
    ("napostrophe", 556),
    ("Eng", 667),
    ("eng", 556),
    ("Omacron", 778),
    ("omacron", 556),
    ("Obreve", 778),
    ("obreve", 556),
    ("Ohungarumlaut", 778),
    ("ohungarumlaut", 556),
    ("OE", 1000),
    ("oe", 944),
    ("Racute", 722),
    ("racute", 333),
    ("Rcommaaccent", 722),
    ("rcommaaccent", 333),
    ("Rcaron", 722),
    ("rcaron", 333),
    ("Sacute", 667),
    ("sacute", 500),
    ("Scircumflex", 667),
    ("scircumflex", 500),
    ("Scedilla", 667),
    ("scedilla", 500),
    ("Scaron", 667),
    ("scaron", 500),
    ("Tcommaaccent", 611),
    ("tcommaaccent", 278),
    ("Tcaron", 611),
    ("tcaron", 317),
    ("Tbar", 611),
    ("tbar", 278),
    ("Utilde", 722),
    ("utilde", 556),
    ("Umacron", 722),
    ("umacron", 556),
    ("Ubreve", 722),
    ("ubreve", 556),
    ("Uring", 722),
    ("uring", 556),
    ("Uhungarumlaut", 722),
    ("uhungarumlaut", 556),
    ("Uogonek", 722),
    ("uogonek", 556),
    ("Wcircumflex", 944),
    ("wcircumflex", 722),
    ("Ycircumflex", 667),
    ("ycircumflex", 500),
    ("Ydieresis", 667),
    ("Zacute", 611),
    ("zacute", 500),
    ("Zdotaccent", 611),
    ("zdotaccent", 500),
    ("Zcaron", 611),
    ("zcaron", 500),
    ("longs", 222),
];

/// A fill colour operator, or `None` when the key is absent or transparent.
fn colour_or_none(annot: &Dict<'_>, key: &[u8]) -> Option<String> {
    match colour(annot, key) {
        Colour::Components(c) => Some(colour_op(&c, false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::num;

    #[test]
    fn numbers_are_short() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(0.5), "0.5");
        assert_eq!(num(-0.00001), "0");
        assert_eq!(num(52.91), "52.91");
    }
}
