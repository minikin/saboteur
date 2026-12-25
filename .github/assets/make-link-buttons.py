"""Draw the link buttons at the top of the README.

They look like the buttons of cargo-crap, each in a light and a dark version.
GitHub shows README images through <img>, where web fonts never load, so each
label is converted to outlines and renders the same everywhere.

    pip install fonttools uharfbuzz
    curl -sSLo /tmp/DMSans.ttf \
      'https://raw.githubusercontent.com/google/fonts/main/ofl/dmsans/DMSans%5Bopsz,wght%5D.ttf'
    python3 .github/assets/make-link-buttons.py /tmp/DMSans.ttf .github/assets

Add a button by adding a line to BUTTONS, then reference both SVGs from the
README with a <picture> element, like the others.
"""

import sys
import tempfile
from pathlib import Path

import uharfbuzz as hb
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

BUTTONS = {
    "link-agent-guide": ("terminal", "Guide for coding agents"),
    "link-comparison": ("chart", "Compared with cargo-mutants"),
    "link-ci": ("check", "CI without an LLM"),
}

SIZE = 14.5
H = 40
RADIUS = 8
PAD_L, ICON, GAP, PAD_R = 14, 16, 9, 16
M = 5  # room for the shadow around the button

# Feather icons (MIT), 24x24 stroke paths.
ICONS = {
    "terminal": '<polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/>',
    "chart": (
        '<line x1="18" y1="20" x2="18" y2="10"/>'
        '<line x1="12" y1="20" x2="12" y2="4"/>'
        '<line x1="6" y1="20" x2="6" y2="14"/>'
    ),
    "check": '<path d="M22 11.08V12a10 10 0 1 1-5.93-9.14"/><polyline points="22 4 12 14.01 9 11.01"/>',
}

THEMES = {
    "": dict(bg="#ffffff", border="#e4e4e7", text="#3f3f46", icon="#a1a1aa",
             shadow="#5046e5", shadow_opacity=0.10),
    "-dark": dict(bg="#161b22", border="#30363d", text="#e6edf3", icon="#8b949e",
                  shadow="#000000", shadow_opacity=0.35),
}


def number(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


class Label:
    def __init__(self, variable_font):
        instance = Path(tempfile.gettempdir()) / "DMSans-500.ttf"
        font = TTFont(variable_font)
        instantiateVariableFont(font, {"wght": 500, "opsz": 14}, inplace=True)
        font.save(instance)
        self.font = TTFont(instance)
        self.glyphs = self.font.getGlyphSet()
        self.order = self.font.getGlyphOrder()
        self.upem = self.font["head"].unitsPerEm
        self.cap = self.font["OS/2"].sCapHeight
        self.hb_font = hb.Font(hb.Face(hb.Blob.from_file_path(str(instance))))

    def outline(self, text, x0, baseline):
        """The shaped text as one SVG path, and its advance width in px."""
        buf = hb.Buffer()
        buf.add_str(text)
        buf.guess_segment_properties()
        hb.shape(self.hb_font, buf, {"kern": True, "liga": True})
        scale = SIZE / self.upem
        pen_x, parts = 0, []
        for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
            pen = SVGPathPen(self.glyphs, ntos=number)
            tx = x0 + (pen_x + pos.x_offset) * scale
            ty = baseline - pos.y_offset * scale
            glyph = self.glyphs[self.order[info.codepoint]]
            glyph.draw(TransformPen(pen, (scale, 0, 0, -scale, tx, ty)))
            if d := pen.getCommands():
                parts.append(d)
            pen_x += pos.x_advance
        return " ".join(parts), pen_x * scale


def button(label, icon, text, t):
    baseline = M + H / 2 + label.cap * SIZE / label.upem / 2
    d, width = label.outline(text, M + PAD_L + ICON + GAP, round(baseline, 2))
    w = round(PAD_L + ICON + GAP + width + PAD_R)
    total_w, total_h = w + 2 * M, H + 2 * M
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{total_w}" height="{total_h}" viewBox="0 0 {total_w} {total_h}" role="img" aria-label="{text}">
<title>{text}</title>
<defs><filter id="s" x="-10%" y="-30%" width="120%" height="160%"><feDropShadow dx="0" dy="1.5" stdDeviation="2" flood-color="{t['shadow']}" flood-opacity="{t['shadow_opacity']}"/></filter></defs>
<rect x="{M + 0.5}" y="{M + 0.5}" width="{w - 1}" height="{H - 1}" rx="{RADIUS}" fill="{t['bg']}" stroke="{t['border']}" filter="url(#s)"/>
<g transform="translate({M + PAD_L} {number(M + (H - ICON) / 2)}) scale({number(ICON / 24)})" fill="none" stroke="{t['icon']}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{ICONS[icon]}</g>
<path fill="{t['text']}" d="{d}"/>
</svg>
"""


def main(variable_font, out_dir):
    label = Label(variable_font)
    out = Path(out_dir)
    for name, (icon, text) in BUTTONS.items():
        for suffix, theme in THEMES.items():
            path = out / f"{name}{suffix}.svg"
            path.write_text(button(label, icon, text, theme))
            print(path)


if __name__ == "__main__":
    main(*sys.argv[1:3])
