//! A small SVG writer for the book's generated figures. Every element carries classes of the kit's `vz-figures.css`
//! (`line`, `thin`, `dash`, `faint`, `accent-line`, `blue`, `tint-amber`, `strong`, `mono`, ...), never a colour or a
//! font, so a figure inlined into a page follows its light or dark scheme. `vz check` fails a literal colour or font.

use std::fmt::Write as _;

/// An SVG document being written: [Svg::new], the drawing calls, then [Svg::finish].
pub struct Svg {
    out: String,
}

/// `s` with the characters XML gives a meaning escaped, for text and attribute values.
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// ` class="..."`, or nothing for an empty class list.
fn class_attribute(class: &str) -> String {
    if class.is_empty() {
        String::new()
    } else {
        format!(r#" class="{class}""#)
    }
}

impl Svg {
    /// A drawing `width` by `height` units, described by `label` for screen readers.
    pub fn new(width: f64, height: f64, label: &str) -> Self {
        let mut out = String::new();
        writeln!(
            out,
            r#"<svg class="vz-svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" role="img" aria-label="{}" xmlns="http://www.w3.org/2000/svg">"#,
            escape(label)
        )
        .expect("writing to a String");
        Self { out }
    }

    /// The closed document.
    pub fn finish(mut self) -> String {
        self.out.push_str("</svg>\n");
        self.out
    }

    /// Text at `(x, y)`, anchored `start`, `middle` or `end`.
    pub fn text(&mut self, at: (f64, f64), anchor: &str, class: &str, s: &str) {
        writeln!(
            self.out,
            r#"<text x="{:.1}" y="{:.1}" text-anchor="{anchor}"{}>{}</text>"#,
            at.0,
            at.1,
            class_attribute(class),
            escape(s)
        )
        .expect("writing to a String");
    }

    /// A straight line from `a` to `b`, written as a path: a colour class (`blue`) strokes a path but fills a shape.
    pub fn line(&mut self, a: (f64, f64), b: (f64, f64), class: &str) {
        self.path(
            &format!("M{:.1} {:.1} L{:.1} {:.1}", a.0, a.1, b.0, b.1),
            class,
        );
    }

    /// A rectangle with its top left corner at `at`, corners rounded by `rx`.
    pub fn rect(&mut self, at: (f64, f64), size: (f64, f64), rx: f64, class: &str) {
        writeln!(
            self.out,
            r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{rx}" class="{class}"/>"#,
            at.0, at.1, size.0, size.1
        )
        .expect("writing to a String");
    }

    /// A circle of radius `r` around `c`.
    pub fn circle(&mut self, c: (f64, f64), r: f64, class: &str) {
        writeln!(
            self.out,
            r#"<circle cx="{:.1}" cy="{:.1}" r="{r}" class="{class}"/>"#,
            c.0, c.1
        )
        .expect("writing to a String");
    }

    /// A path from SVG path data.
    pub fn path(&mut self, d: &str, class: &str) {
        writeln!(self.out, r#"<path d="{d}" class="{class}"/>"#).expect("writing to a String");
    }

    /// An arrow head at `tip`, pointing along `direction` (a unit step: `(1, 0)` right, `(0, -1)` up), `size` long.
    /// A filled triangle: `line head`, `accent-line head`, or a colour class (`blue`) for one in that colour.
    pub fn head(&mut self, tip: (f64, f64), direction: (f64, f64), size: f64, class: &str) {
        let (dx, dy) = direction;
        let back = (tip.0 - dx * size, tip.1 - dy * size);
        let half = size / 2.0;
        writeln!(
            self.out,
            r#"<polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" class="{class}"/>"#,
            tip.0,
            tip.1,
            back.0 - dy * half,
            back.1 + dx * half,
            back.0 + dy * half,
            back.1 - dx * half
        )
        .expect("writing to a String");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_classes_and_a_label_never_a_colour() {
        let mut svg = Svg::new(100.0, 40.0, "a \"quoted\" <label> & more");
        svg.text((10.0, 20.0), "start", "strong", "a < b");
        svg.text((10.0, 30.0), "end", "", "plain");
        svg.line((0.0, 0.0), (10.0, 0.0), "thin dash");
        svg.rect((1.0, 2.0), (3.0, 4.0), 2.0, "tint-blue");
        svg.circle((5.0, 5.0), 3.0, "hollow");
        svg.head((10.0, 10.0), (1.0, 0.0), 8.0, "line head");
        assert_eq!(
            svg.finish(),
            "<svg class=\"vz-svg\" viewBox=\"0 0 100 40\" width=\"100\" height=\"40\" role=\"img\" \
             aria-label=\"a &quot;quoted&quot; &lt;label&gt; &amp; more\" xmlns=\"http://www.w3.org/2000/svg\">\n\
             <text x=\"10.0\" y=\"20.0\" text-anchor=\"start\" class=\"strong\">a &lt; b</text>\n\
             <text x=\"10.0\" y=\"30.0\" text-anchor=\"end\">plain</text>\n\
             <path d=\"M0.0 0.0 L10.0 0.0\" class=\"thin dash\"/>\n\
             <rect x=\"1.0\" y=\"2.0\" width=\"3.0\" height=\"4.0\" rx=\"2\" class=\"tint-blue\"/>\n\
             <circle cx=\"5.0\" cy=\"5.0\" r=\"3\" class=\"hollow\"/>\n\
             <polygon points=\"10.0,10.0 2.0,14.0 2.0,6.0\" class=\"line head\"/>\n\
             </svg>\n"
        );
    }
}
