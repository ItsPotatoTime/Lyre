module main

import math
import opal
import preview

// glyphs: the window's icons, drawn with Opal's canvas the way the Rust
// build draws its own with Rune shapes. Everything is authored on a 24x24
// grid and scaled to the bounds it is given, and every glyph is a faithful
// transcription of the original's traced geometry (rune-ui's ico(),
// place_glyph(), folder(), app_glyph() and page_glyph()): same coordinates,
// same stroke weights (1.3 units for the chrome set), same fills and
// colours. Where the original reaches a real platform shell icon first,
// this drawn glyph is its fallback, and the transcription is the target.
//
// Rune strokes are capsules: round caps and round joints. Opal's painter
// draws butt-ended quads with open joints, so the helpers below rebuild
// the capsule model: line() caps both ends with a disc, pline() puts a
// disc on every point, and ring() is a ring of overlapping discs, which
// is a true circle at pixel level where a 16-gon polyline of butt quads
// reads as a squarish blob. Opal fills polygons as a triangle fan from
// the first point, so concave outlines are point-ordered to start at a
// vertex the whole polygon is visible from, which makes the fan exact.

pub enum Kind {
	folder
	image
	video
	audio
	pdf
	document
	sheet
	slides
	code
	text
	archive
	app
	other
}

// classify mirrors the Rust build's extension table exactly, including its
// surprises (markdown is code, csv is a sheet, json is code).
pub fn classify(name string, is_dir bool) Kind {
	if is_dir {
		return .folder
	}
	ext := preview.extension_of(name)
	return match ext {
		'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg', 'ico' { Kind.image }
		'mp4', 'mkv', 'mov', 'avi', 'webm' { Kind.video }
		'mp3', 'wav', 'flac', 'ogg', 'm4a' { Kind.audio }
		'pdf' { Kind.pdf }
		'doc', 'docx', 'odt', 'rtf' { Kind.document }
		'xls', 'xlsx', 'csv', 'ods' { Kind.sheet }
		'ppt', 'pptx', 'odp' { Kind.slides }
		'rs', 'ts', 'tsx', 'js', 'jsx', 'py', 'go', 'c', 'h', 'cpp', 'json', 'toml', 'yml',
		'yaml', 'css', 'html', 'md', 'sh', 'v' {
			Kind.code
		}
		'txt', 'log', 'ini', 'cfg' { Kind.text }
		'zip', '7z', 'rar', 'gz', 'tar', 'bz2', 'xz' { Kind.archive }
		'exe', 'msi', 'appx', 'app', 'deb', 'rpm' { Kind.app }
		else { Kind.other }
	}
}

// kind_label mirrors the Rust build's Type strings.
pub fn kind_label(k Kind) string {
	return match k {
		.folder { 'File folder' }
		.image { 'PNG File' }
		.video { 'Video' }
		.audio { 'Audio' }
		.pdf { 'PDF document' }
		.document { 'Document' }
		.sheet { 'Spreadsheet' }
		.slides { 'Presentation' }
		.code { 'Source file' }
		.text { 'Text document' }
		.archive { 'Compressed Archive' }
		.app { 'Application' }
		.other { 'File' }
	}
}

fn pt(b opal.Bounds, x f32, y f32) opal.Point {
	s := b.size.width / 24
	return opal.Point{b.origin.x + x * s, b.origin.y + y * s}
}

fn pts(b opal.Bounds, raw [][]f32) []opal.Point {
	mut out := []opal.Point{cap: raw.len}
	for p in raw {
		out << pt(b, p[0], p[1])
	}
	return out
}

fn poly(mut p opal.Painter, b opal.Bounds, raw [][]f32, c opal.Color) {
	p.fill_polygon(pts(b, raw), c)
}

fn circ(mut p opal.Painter, b opal.Bounds, x f32, y f32, r f32, c opal.Color) {
	s := b.size.width / 24
	p.fill_circle(pt(b, x, y), r * s, c)
}

// line draws one Rune-style capsule segment: the quad plus a disc of the
// stroke's radius on each end.
fn line(mut p opal.Painter, b opal.Bounds, x1 f32, y1 f32, x2 f32, y2 f32, w f32, c opal.Color) {
	s := b.size.width / 24
	p.line(pt(b, x1, y1), pt(b, x2, y2), w * s, c)
	circ(mut p, b, x1, y1, w / 2, c)
	circ(mut p, b, x2, y2, w / 2, c)
}

// line_butt is the plain quad, for the one place the original itself
// specifies butt caps (the sheet glyph's grid).
// bead_line draws a segment as a row of overlapping discs, the same
// construction ring() uses for circles. The New glyph's plus uses it
// because path strokes proved unreliable in the command menu button
// canvas: on the real renderer the plus (drawn as paths, and even as
// disc rows) never reaches the screen there, while the ring does and
// the identical glyph renders whole in a menu item lead. The mock
// renderer captures the plus in the scene, so the port emits it; the
// drop is the renderer's, and the disc row is the construction that
// survives everywhere else.
fn bead_line(mut p opal.Painter, b opal.Bounds, x1 f32, y1 f32, x2 f32, y2 f32, w f32, c opal.Color) {
	dx, dy := x2 - x1, y2 - y1
	l := f32(math.sqrt(dx * dx + dy * dy))
	steps := int(l / (w * 0.45)) + 1
	for i in 0 .. steps + 1 {
		t := f32(i) / f32(steps)
		circ(mut p, b, x1 + dx * t, y1 + dy * t, w / 2, c)
	}
}

fn line_butt(mut p opal.Painter, b opal.Bounds, x1 f32, y1 f32, x2 f32, y2 f32, w f32, c opal.Color) {
	s := b.size.width / 24
	p.line(pt(b, x1, y1), pt(b, x2, y2), w * s, c)
}

fn pline(mut p opal.Painter, b opal.Bounds, raw [][]f32, w f32, c opal.Color) {
	s := b.size.width / 24
	p.polyline(pts(b, raw), w * s, c)
	for q in raw {
		circ(mut p, b, q[0], q[1], w / 2, c)
	}
}

// ring draws a stroked circle as a ring of overlapping discs centred on
// the true circle, so the silhouette is round at any size.
fn ring(mut p opal.Painter, b opal.Bounds, x f32, y f32, r f32, w f32, c opal.Color) {
	steps := int(math.max(24.0, math.ceil(2.0 * math.pi * f64(r) / (f64(w) * 0.45))))
	for i in 0 .. steps {
		a := 2 * math.pi * f32(i) / steps
		circ(mut p, b, x + r * f32(math.cos(a)), y + r * f32(math.sin(a)), w / 2, c)
	}
}

fn rect(mut p opal.Painter, b opal.Bounds, x f32, y f32, w f32, h f32, radius f32, c opal.Color) {
	s := b.size.width / 24
	p.fill_rounded_rect(opal.Bounds{pt(b, x, y), opal.Size{w * s, h * s}}, radius * s, c)
}

// srect strokes a rectangle as a closed capsule polyline, so its corners
// carry the same round joints as every other stroke. (Opal's stroke_rect
// is a square-cornered SDF border, which reads heavier and squarer.)
fn srect(mut p opal.Painter, b opal.Bounds, x f32, y f32, w f32, h f32, _radius f32, lw f32, c opal.Color) {
	pline(mut p, b, [[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]], lw, c)
}

// glyph_view is a canvas of the given size that draws the named glyph.
fn glyph_view(name string, size f32, ink opal.Color) opal.View {
	return opal.canvas(fn [name, ink] (mut p opal.Painter, b opal.Bounds) {
		draw_glyph(mut p, b, name, ink)
	}).frame(width: size, height: size)
}

fn kind_view(name string, k Kind, size f32) opal.View {
	base := opal.canvas(fn [name, k] (mut p opal.Painter, b opal.Bounds) {
		draw_kind(mut p, b, name, k)
	}).frame(width: size, height: size)
	if k == .archive && name.to_lower().ends_with('.zip') {
		// The original's seven_zip page carries a bold "7z" in text over
		// the page's upper body; the painter has no text, so the label is
		// a view laid over the canvas at the original's offset.
		label := opal.text('7z').font_size(int(size * 0.42)).bold()
			.foreground(opal.rgb(0x1b1b1b))
		placed := opal.vstack([
			opal.empty().frame(height: size * 0.30),
			opal.hstack([opal.empty().frame(width: size * 0.22), label], spacing: 0),
		], spacing: 0).frame(width: size, height: size)
		return opal.zstack([base, placed]).frame(width: size, height: size)
	}
	return base
}

fn draw_glyph(mut p opal.Painter, b opal.Bounds, name string, ink opal.Color) {
	match name {
		'back' {
			// The original draws a full arrow, shaft and head, not a bare
			// chevron.
			line(mut p, b, 20, 12, 5, 12, 1.3, ink)
			pline(mut p, b, [[11.0, 6.0], [5.0, 12.0], [11.0, 18.0]], 1.3, ink)
		}
		'forward' {
			line(mut p, b, 4, 12, 19, 12, 1.3, ink)
			pline(mut p, b, [[13.0, 6.0], [19.0, 12.0], [13.0, 18.0]], 1.3, ink)
		}
		'up' {
			line(mut p, b, 12, 20, 12, 4, 1.3, ink)
			pline(mut p, b, [[6.0, 10.0], [12.0, 4.0], [18.0, 10.0]], 1.3, ink)
		}
		'refresh' {
			// The original sweeps a radius-7 arc from -60 degrees
			// through 330 degrees and fills a small triangle head at
			// the arc's end, at the top of the circle.
			mut raw := [][]f32{}
			for i in 0 .. 25 {
				a := (-60.0 + 330.0 * f32(i) / 24.0) * math.pi / 180.0
				raw << [12.0 + 7.0 * f32(math.cos(a)), 12.0 + 7.0 * f32(math.sin(a))]
			}
			pline(mut p, b, raw, 1.3, ink)
			poly(mut p, b, [[15.4, 5.6], [10.8, 2.1], [11.6, 8.0]], ink)
		}
		'chev_r' {
			pline(mut p, b, [[9.0, 6.0], [15.0, 12.0], [9.0, 18.0]], 1.3, ink)
		}
		'chev_d' {
			pline(mut p, b, [[6.0, 9.0], [12.0, 15.0], [18.0, 9.0]], 1.3, ink)
		}
		'chev_u' {
			// No counterpart in the original (its column headers draw no
			// sort mark at all); kept at the family weight for the port's
			// own header indicator.
			pline(mut p, b, [[6.0, 15.0], [12.0, 9.0], [18.0, 15.0]], 1.3, ink)
		}
		'thispc' {
			// The address bar's leading mark in the original is a stroked
			// outline monitor in the secondary ink, not the filled place
			// glyph the rail uses.
			pline(mut p, b, [[3.0, 5.0], [21.0, 5.0], [21.0, 16.0], [3.0, 16.0], [3.0, 5.0]], 1.3, ink)
			line(mut p, b, 12, 16, 12, 20, 1.3, ink)
			line(mut p, b, 8, 20, 16, 20, 1.3, ink)
		}
		'folder' {
			pline(mut p, b, [[3.0, 6.0], [9.5, 6.0], [12.0, 8.5], [21.0, 8.5], [21.0, 19.0],
				[3.0, 19.0], [3.0, 6.0]], 1.3, ink)
		}
		'search' {
			ring(mut p, b, 10.5, 10.5, 6.0, 1.3, ink)
			line(mut p, b, 15, 15, 20, 20, 1.3, ink)
		}
		'new' {
			// The original's New mark is a plus inside a circle, not a
			// bare plus.
			ring(mut p, b, 12, 12, 8, 1.3, ink)
			bead_line(mut p, b, 12, 8, 12, 16, 1.3, ink)
			bead_line(mut p, b, 8, 12, 16, 12, 1.3, ink)
		}
		'cut' {
			// The original's scissors: both finger rings sit side by
			// side along the bottom and the blades cross above them.
			ring(mut p, b, 7, 17, 2.4, 1.3, ink)
			ring(mut p, b, 17, 17, 2.4, 1.3, ink)
			line(mut p, b, 9, 6, 16, 18, 1.3, ink)
			line(mut p, b, 15, 6, 8, 18, 1.3, ink)
		}
		'copy' {
			// The original draws the front sheet in full and only the
			// top and right edges of the sheet behind it, offset up
			// and to the right, all with square corners.
			srect(mut p, b, 4, 8, 10, 12, 0, 1.3, ink)
			pline(mut p, b, [[8.0, 4.0], [20.0, 4.0], [20.0, 16.0]], 1.3, ink)
		}
		'paste' {
			// The original's clipboard: a square board, a short stroked
			// line for the clip above its top edge, and one ruled line
			// inside. No filled tab.
			srect(mut p, b, 5, 6, 14, 14, 0, 1.3, ink)
			line(mut p, b, 9, 3, 15, 3, 1.3, ink)
			line(mut p, b, 9, 11, 15, 11, 1.3, ink)
		}
		'rename' {
			// The original's Rename mark is not a pencil: it is the
			// name field itself, a rectangle with a single text line
			// inside.
			srect(mut p, b, 4, 5, 16, 14, 0, 1.3, ink)
			line(mut p, b, 8, 12, 16, 12, 1.3, ink)
		}
		'trash' {
			// The original's bin: a flat lid line with no handle, a
			// body that tapers to the base, and two straight inner
			// lines.
			line(mut p, b, 4, 6, 20, 6, 1.3, ink)
			pline(mut p, b, [[6.0, 6.0], [7.0, 20.0], [17.0, 20.0], [18.0, 6.0]], 1.3, ink)
			line(mut p, b, 10, 10, 10, 17, 1.3, ink)
			line(mut p, b, 14, 10, 14, 17, 1.3, ink)
		}
		'share' {
			// The original's Share mark: a tray closed on all four
			// sides and an arrow rising straight up out of it, crossing
			// the tray's top edge. The same geometry serves the pane's
			// Share pill (the original's ShareSmall is identical).
			pline(mut p, b, [[4.0, 10.0], [4.0, 20.0], [20.0, 20.0], [20.0, 10.0], [4.0, 10.0]], 1.3, ink)
			line(mut p, b, 12, 4, 12, 14, 1.3, ink)
			pline(mut p, b, [[9.0, 7.0], [12.0, 4.0], [15.0, 7.0]], 1.3, ink)
		}
		'sort' {
			// The original's Sort mark is a pair of arrows, one up and
			// one down, not ruled lines with a caret.
			pline(mut p, b, [[7.0, 19.0], [7.0, 5.0], [4.0, 8.0], [7.0, 5.0], [10.0, 8.0]],
				1.3, ink)
			pline(mut p, b, [[17.0, 5.0], [17.0, 19.0], [14.0, 16.0], [17.0, 19.0], [20.0, 16.0]], 1.3, ink)
		}
		'view' {
			// Two small squares with ruled lines, the original's View
			// mark.
			srect(mut p, b, 4, 5, 4, 4, 0, 1.3, ink)
			line(mut p, b, 11, 7, 20, 7, 1.3, ink)
			srect(mut p, b, 4, 14, 4, 4, 0, 1.3, ink)
			line(mut p, b, 11, 16, 20, 16, 1.3, ink)
		}
		'filter' {
			// The original's Filter mark is a filled funnel. The point
			// order starts at the funnel's waist so Opal's triangle fan
			// covers the concave outline exactly.
			poly(mut p, b, [[14.0, 13.0], [14.0, 20.0], [10.0, 18.0], [10.0, 13.0], [3.0, 5.0],
				[21.0, 5.0]], ink)
		}
		'more' {
			circ(mut p, b, 5, 12, 1.6, ink)
			circ(mut p, b, 12, 12, 1.6, ink)
			circ(mut p, b, 19, 12, 1.6, ink)
		}
		'details' {
			// The original draws the window outline and a stroked
			// divider at x=14; the sidebar is not a filled panel.
			srect(mut p, b, 3, 5, 18, 14, 0, 1.3, ink)
			line(mut p, b, 14, 5, 14, 19, 1.3, ink)
		}
		'grid' {
			// Four 6x6 square-cornered outlines, the original's Grid
			// mark (and its status-bar view toggle).
			srect(mut p, b, 4, 4, 6, 6, 0, 1.3, ink)
			srect(mut p, b, 14, 4, 6, 6, 0, 1.3, ink)
			srect(mut p, b, 4, 14, 6, 6, 0, 1.3, ink)
			srect(mut p, b, 14, 14, 6, 6, 0, 1.3, ink)
		}
		'list' {
			circ(mut p, b, 5, 6, 1.2, ink)
			circ(mut p, b, 5, 12, 1.2, ink)
			circ(mut p, b, 5, 18, 1.2, ink)
			line(mut p, b, 9, 6, 20, 6, 1.3, ink)
			line(mut p, b, 9, 12, 20, 12, 1.3, ink)
			line(mut p, b, 9, 18, 20, 18, 1.3, ink)
		}
		'tiles' {
			// The original's Tiles mark: two filled blocks with two
			// ruled lines beside each.
			rect(mut p, b, 4, 5, 5, 5, 0, ink)
			rect(mut p, b, 4, 14, 5, 5, 0, ink)
			line(mut p, b, 11, 6, 20, 6, 1.3, ink)
			line(mut p, b, 11, 9, 17, 9, 1.3, ink)
			line(mut p, b, 11, 15, 20, 15, 1.3, ink)
			line(mut p, b, 11, 18, 17, 18, 1.3, ink)
		}
		'check' {
			pline(mut p, b, [[5.0, 12.0], [10.0, 17.0], [19.0, 7.0]], 1.3, ink)
		}
		'home' {
			// Point order starts at the peak so the fan fills the
			// concave house exactly.
			poly(mut p, b, [[12.0, 3.0], [22.0, 12.0], [19.0, 12.0], [19.0, 21.0], [5.0, 21.0],
				[5.0, 12.0], [2.0, 12.0]], opal.rgb(0xf5a623))
			rect(mut p, b, 10, 14, 4, 7, 0, opal.rgb(0xc77f0a))
		}
		'monitor' {
			poly(mut p, b, [[2.0, 3.0], [22.0, 3.0], [22.0, 16.0], [2.0, 16.0]], opal.rgb(0x3e9bdd))
			poly(mut p, b, [[3.0, 4.0], [21.0, 4.0], [21.0, 12.0], [3.0, 12.0]], opal.rgb(0x6cb8e8))
			rect(mut p, b, 10, 16, 4, 3, 0, opal.rgb(0x8a939e))
			rect(mut p, b, 7, 19, 10, 2, 0, opal.rgb(0x8a939e))
		}
		'downloads' {
			line(mut p, b, 12, 3, 12, 13, 2.2, opal.rgb(0x1fae7c))
			pline(mut p, b, [[7.0, 9.0], [12.0, 14.0], [17.0, 9.0]], 2.2, opal.rgb(0x1fae7c))
			pline(mut p, b, [[4.0, 16.0], [4.0, 20.0], [20.0, 20.0], [20.0, 16.0]], 2.0,
				opal.rgb(0x1fae7c))
		}
		'documents' {
			poly(mut p, b, [[5.0, 2.0], [14.0, 2.0], [19.0, 7.0], [19.0, 22.0], [5.0, 22.0]],
				opal.rgb(0x8fa6bc))
			poly(mut p, b, [[14.0, 2.0], [14.0, 7.0], [19.0, 7.0]], opal.rgb(0xb9c9d9))
			line(mut p, b, 8, 11, 16, 11, 1.4, opal.rgb(0xffffff))
			line(mut p, b, 8, 14.5, 16, 14.5, 1.4, opal.rgb(0xffffff))
			line(mut p, b, 8, 18, 13, 18, 1.4, opal.rgb(0xffffff))
		}
		'pictures' {
			poly(mut p, b, [[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], opal.rgb(0x2fa8e0))
			circ(mut p, b, 8, 9, 1.8, opal.rgb(0xffffff))
			// Starts at the valley so the fan fills the concave
			// mountain range exactly.
			poly(mut p, b, [[14.0, 15.0], [17.0, 12.0], [21.0, 18.0], [4.0, 18.0], [10.0, 11.0]], opal.rgb(0xffffff))
		}
		'music' {
			// The original's Music place is a filled disc, not a
			// framed panel.
			circ(mut p, b, 12, 12, 10, opal.rgb(0xe8734a))
			circ(mut p, b, 9, 16, 2.4, opal.rgb(0xffffff))
			line(mut p, b, 11.4, 16, 11.4, 7, 1.6, opal.rgb(0xffffff))
			line(mut p, b, 11.4, 7, 17, 8.8, 1.6, opal.rgb(0xffffff))
		}
		'videos' {
			poly(mut p, b, [[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], opal.rgb(0x8b5cf6))
			rect(mut p, b, 4, 6, 3, 2, 0, opal.rgb(0xc4a8f8))
			rect(mut p, b, 4, 16, 3, 2, 0, opal.rgb(0xc4a8f8))
			poly(mut p, b, [[10.0, 8.0], [18.0, 12.0], [10.0, 16.0]], opal.rgb(0xffffff))
		}
		'globe' {
			// The original's place_glyph default arm (Network, and the
			// mark a generic folder's tab carries): a globe on a stand.
			circ(mut p, b, 12, 10, 8, opal.rgb(0x3b9bdd))
			ring(mut p, b, 12, 10, 8, 1.2, opal.rgb(0x7cc4ee))
			line(mut p, b, 4, 10, 20, 10, 1.2, opal.rgb(0x7cc4ee))
			pline(mut p, b, [[12.0, 2.0], [8.5, 10.0], [12.0, 18.0], [15.5, 10.0], [12.0, 2.0]], 1.2, opal.rgb(0x7cc4ee))
			rect(mut p, b, 10, 18, 4, 3, 0, opal.rgb(0x8a939e))
			rect(mut p, b, 7, 21, 10, 1.5, 0, opal.rgb(0x8a939e))
		}
		'close' {
			// The original's Close cross spans 6..18 of the grid at
			// both the tab (11) and window (13) sizes.
			line(mut p, b, 6, 6, 18, 18, 1.3, ink)
			line(mut p, b, 18, 6, 6, 18, 1.3, ink)
		}
		'min' {
			line(mut p, b, 6, 12, 18, 12, 1.3, ink)
		}
		'max' {
			pline(mut p, b, [[6.0, 6.0], [18.0, 6.0], [18.0, 18.0], [6.0, 18.0], [6.0, 6.0]],
				1.3, ink)
		}
		else {}
	}
}

// draw_kind paints the file glyphs exactly as the original's file_glyph
// does: its yellow folder, the seven_zip page for ZIP archives, the
// app_glyph stand-ins for applications, and page_glyph's #f4f4f4 page
// with a #c9c9c9 fold and the per-kind mark, all at the original's own
// coordinates and weights.
fn draw_kind(mut p opal.Painter, b opal.Bounds, name string, k Kind) {
	match k {
		.folder {
			draw_folder(mut p, b)
		}
		.archive {
			if name.to_lower().ends_with('.zip') {
				poly(mut p, b, [[4.0, 1.0], [15.0, 1.0], [20.0, 6.0], [20.0, 23.0], [4.0, 23.0]], opal.rgb(0xf4f4f4))
				poly(mut p, b, [[15.0, 1.0], [15.0, 6.0], [20.0, 6.0]], opal.rgb(0xc9c9c9))
			} else {
				draw_folder(mut p, b)
				for i in 0 .. 6 {
					y := 9.5 + f32(i) * 1.6
					x := if i % 2 == 0 { f32(10.6) } else { f32(12.2) }
					rect(mut p, b, x, y, 1.3, 1.1, 0, opal.rgb(0xa5761f))
				}
				rect(mut p, b, 10.9, 18.6, 2.2, 2.0, 0, opal.rgb(0x8a6118))
			}
		}
		.app {
			draw_app(mut p, b, name)
		}
		else {
			paper := opal.rgb(0xf4f4f4)
			grey := opal.rgb(0x9a9a9a)
			poly(mut p, b, [[5.0, 1.0], [14.0, 1.0], [19.0, 6.0], [19.0, 23.0], [5.0, 23.0]],
				paper)
			poly(mut p, b, [[14.0, 1.0], [14.0, 6.0], [19.0, 6.0]], opal.rgb(0xc9c9c9))
			match k {
				.pdf {
					line(mut p, b, 7, 9, 15, 9, 1.2, grey)
					line(mut p, b, 7, 11.5, 17, 11.5, 1.2, grey)
					poly(mut p, b, [[5.0, 14.0], [19.0, 14.0], [19.0, 20.0], [5.0, 20.0]],
						opal.rgb(0xd94848))
				}
				.code {
					pline(mut p, b, [[10.0, 10.0], [7.5, 13.0], [10.0, 16.0]], 1.4,
						opal.rgb(0x2f6fd0))
					pline(mut p, b, [[14.0, 10.0], [16.5, 13.0], [14.0, 16.0]], 1.4,
						opal.rgb(0x2f6fd0))
				}
				.sheet {
					rect(mut p, b, 7, 9, 10, 9, 0, opal.rgb(0x1f8f4e))
					line_butt(mut p, b, 10.5, 9, 10.5, 18, 1.0, paper)
					line_butt(mut p, b, 14, 9, 14, 18, 1.0, paper)
					line_butt(mut p, b, 7, 12.5, 17, 12.5, 1.0, paper)
					line_butt(mut p, b, 7, 15.5, 17, 15.5, 1.0, paper)
				}
				.slides {
					circ(mut p, b, 12, 13, 4.5, opal.rgb(0xe0642a))
					poly(mut p, b, [[12.0, 13.0], [12.0, 8.5], [16.5, 13.0]], paper)
				}
				.image {
					circ(mut p, b, 9.5, 9.5, 1.6, opal.rgb(0xf0b232))
					// Starts at the valley so the fan fills the
					// concave range exactly.
					poly(mut p, b, [[14.0, 16.0], [16.0, 13.5], [18.0, 18.0], [6.0, 18.0],
						[10.5, 12.0]], opal.rgb(0x2fa8e0))
				}
				.video {
					poly(mut p, b, [[7.0, 9.0], [17.0, 9.0], [17.0, 18.0], [7.0, 18.0]],
						opal.rgb(0x3a3f4a))
					poly(mut p, b, [[10.5, 11.0], [14.5, 13.5], [10.5, 16.0]],
						opal.rgb(0x8b5cf6))
				}
				.audio {
					circ(mut p, b, 9, 16, 2.4, opal.rgb(0xe0518c))
					line(mut p, b, 11.4, 16, 11.4, 8, 1.4, opal.rgb(0xe0518c))
					line(mut p, b, 11.4, 8, 16, 9.5, 1.4, opal.rgb(0xe0518c))
				}
				.document {
					line(mut p, b, 7, 9, 17, 9, 1.2, opal.rgb(0x2f6fd0))
					line(mut p, b, 7, 12, 17, 12, 1.2, grey)
					line(mut p, b, 7, 15, 17, 15, 1.2, grey)
					line(mut p, b, 7, 18, 13, 18, 1.2, grey)
				}
				else {
					line(mut p, b, 7, 9, 17, 9, 1.2, grey)
					line(mut p, b, 7, 12, 17, 12, 1.2, grey)
					line(mut p, b, 7, 15, 14, 15, 1.2, grey)
				}
			}
		}
	}
}

fn draw_folder(mut p opal.Painter, b opal.Bounds) {
	poly(mut p, b, [[1.0, 7.0], [1.0, 4.0], [8.5, 4.0], [10.5, 6.5], [23.0, 6.5], [23.0, 20.0],
		[1.0, 20.0]], opal.rgb(0xd89427))
	s := b.size.width / 24
	front := opal.Bounds{opal.Point{b.origin.x, b.origin.y + 8.16 * s}, opal.Size{b.size.width, 13.92 * s}}
	// The original's front panel is a gradient (#ffd66b at the top to
	// #f0b232 at the bottom); Opal has no gradient fill, so the front is
	// the flat mid colour. This is the one named Opal gap in the set.
	p.fill_rounded_rect(front, 2.16 * s, opal.rgb(0xf5b942))
}

// app_color mirrors the original's palette pick: the name's bytes folded
// with mul-31-add, modulo the six colours (and modulo 3 for the generic
// fallback's mark, from the same fold).
fn app_hash(name string) u64 {
	mut h := u64(0)
	for ch in name.bytes() {
		h = (h * 31 + u64(ch)) & 0xFFFF_FFFF
	}
	return h
}

// draw_app transcribes the original's app_glyph: name-keyed stand-ins for
// the applications in its reference captures, with the hashed geometric
// fallback for anything else.
fn draw_app(mut p opal.Painter, b opal.Bounds, name string) {
	white := opal.rgb(0xffffff)
	n := name.to_lower()
	if n.contains('firefox') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0xf08c1e))
		circ(mut p, b, 12.5, 12.5, 5.2, opal.rgb(0x3b6fd4))
		circ(mut p, b, 10, 9, 2.6, opal.rgb(0xffd24d))
	} else if n.contains('discord') {
		poly(mut p, b, [[3.0, 4.0], [21.0, 4.0], [21.0, 20.0], [3.0, 20.0]],
			opal.rgb(0x5865f2))
		circ(mut p, b, 9, 12, 1.8, white)
		circ(mut p, b, 15, 12, 1.8, white)
		poly(mut p, b, [[6.0, 15.0], [18.0, 15.0], [17.0, 18.0], [7.0, 18.0]], white)
	} else if n.contains('git-') {
		poly(mut p, b, [[12.0, 2.0], [22.0, 12.0], [12.0, 22.0], [2.0, 12.0]],
			opal.rgb(0xf05033))
		line(mut p, b, 9, 8, 9, 15, 1.4, white)
		line(mut p, b, 9, 11, 15, 11, 1.4, white)
		line(mut p, b, 15, 11, 15, 14, 1.4, white)
		circ(mut p, b, 9, 7, 1.7, white)
		circ(mut p, b, 15, 15.5, 1.7, white)
	} else if n.contains('node') {
		poly(mut p, b, [[12.0, 2.0], [21.0, 7.0], [21.0, 17.0], [12.0, 22.0], [3.0, 17.0], [3.0,
			7.0]], opal.rgb(0x3c873a))
		pline(mut p, b, [[12.0, 6.0], [17.5, 9.0], [17.5, 15.0], [12.0, 18.0], [6.5, 15.0], [6.5,
			9.0], [12.0, 6.0]], 1.4, white)
	} else if n.contains('warp') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0xf2f2f2))
		poly(mut p, b, [[7.0, 16.0], [13.0, 7.0], [17.0, 7.0], [11.0, 16.0]],
			opal.rgb(0x1b1b1b))
	} else if n.contains('brisk') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0x1fae9b))
		poly(mut p, b, [[13.5, 5.0], [8.0, 13.0], [11.5, 13.0], [10.5, 19.0], [16.0, 11.0],
			[12.5, 11.0]], white)
	} else if n.contains('workbuddy') {
		poly(mut p, b, [[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
			opal.rgb(0x22b07d))
		pline(mut p, b, [[6.5, 8.0], [9.0, 16.0], [12.0, 10.0], [15.0, 16.0], [17.5, 8.0]],
			1.8, white)
	} else if n.contains('vencord') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0xb48cf2))
		pline(mut p, b, [[7.5, 8.0], [12.0, 16.0], [16.5, 8.0]], 2.0, white)
	} else if n.contains('windowsdesktop') {
		blue := opal.rgb(0x0078d4)
		rect(mut p, b, 3, 3, 8, 8, 0, blue)
		rect(mut p, b, 13, 3, 8, 8, 0, blue)
		rect(mut p, b, 3, 13, 8, 8, 0, blue)
		rect(mut p, b, 13, 13, 8, 8, 0, blue)
	} else if n.contains('bootstrap') || n.contains('bloxstrap') {
		poly(mut p, b, [[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
			opal.rgb(0x7952b3))
		rect(mut p, b, 8, 7, 5, 4, 0, white)
		rect(mut p, b, 8, 13, 7, 4, 0, white)
	} else if n.contains('heroic') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0x8b5cf6))
		poly(mut p, b, [[12.0, 5.0], [16.0, 15.0], [12.0, 13.0], [8.0, 15.0]], white)
		poly(mut p, b, [[10.5, 16.0], [13.5, 16.0], [12.0, 19.5]], opal.rgb(0xffd24d))
	} else if n.contains('anker') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0x2fa8e0))
		ring(mut p, b, 12, 8, 2.2, 1.5, white)
		line(mut p, b, 12, 10, 12, 17, 1.5, white)
		pline(mut p, b, [[7.5, 13.0], [7.5, 17.0], [16.5, 17.0], [16.5, 13.0]], 1.5, white)
	} else if n.contains('fdm') {
		circ(mut p, b, 12, 12, 9.5, opal.rgb(0x3b82c4))
		line(mut p, b, 12, 6, 12, 14, 1.8, white)
		pline(mut p, b, [[8.5, 11.0], [12.0, 14.5], [15.5, 11.0]], 1.8, white)
		line(mut p, b, 7.5, 17.5, 16.5, 17.5, 1.8, white)
	} else {
		palette := [opal.rgb(0x3b82c4), opal.rgb(0xe0518c), opal.rgb(0x1f9e6e), opal.rgb(0x8b5cf6),
			opal.rgb(0xe0642a), opal.rgb(0x2f6fd0)]
		h := app_hash(name)
		poly(mut p, b, [[3.0, 3.0], [21.0, 3.0], [21.0, 21.0], [3.0, 21.0]],
			palette[h % 6])
		match h % 3 {
			0 { circ(mut p, b, 12, 12, 4, white) }
			1 { poly(mut p, b, [[12.0, 6.0], [18.0, 17.0], [6.0, 17.0]], white) }
			else {
				rect(mut p, b, 7, 7, 10, 3, 0, white)
				rect(mut p, b, 7, 13, 7, 3, 0, white)
			}
		}
	}
}
