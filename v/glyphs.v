module main

import math
import opal
import preview

// glyphs: the window's icons, drawn with Opal's canvas the way the Rust
// build draws its own with Rune shapes. Everything is authored on a 24x24
// grid and scaled to the bounds it is given, in the original's colours:
// file glyphs are filled page silhouettes in the family colour with a mark
// knocked out, UI icons are 1.5-unit strokes in the ink they are given.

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

fn line(mut p opal.Painter, b opal.Bounds, x1 f32, y1 f32, x2 f32, y2 f32, w f32, c opal.Color) {
	s := b.size.width / 24
	p.line(pt(b, x1, y1), pt(b, x2, y2), w * s, c)
}

fn pline(mut p opal.Painter, b opal.Bounds, raw [][]f32, w f32, c opal.Color) {
	s := b.size.width / 24
	p.polyline(pts(b, raw), w * s, c)
}

fn circ(mut p opal.Painter, b opal.Bounds, x f32, y f32, r f32, c opal.Color) {
	s := b.size.width / 24
	p.fill_circle(pt(b, x, y), r * s, c)
}

fn ring(mut p opal.Painter, b opal.Bounds, x f32, y f32, r f32, w f32, c opal.Color) {
	mut raw := [][]f32{}
	steps := 16
	for i in 0 .. steps {
		a := 2 * math.pi * f32(i) / steps
		raw << [x + r * f32(math.cos(a)), y + r * f32(math.sin(a))]
	}
	raw << raw[0]
	pline(mut p, b, raw, w, c)
}

fn rect(mut p opal.Painter, b opal.Bounds, x f32, y f32, w f32, h f32, radius f32, c opal.Color) {
	s := b.size.width / 24
	p.fill_rounded_rect(opal.Bounds{pt(b, x, y), opal.Size{w * s, h * s}}, radius * s, c)
}

fn srect(mut p opal.Painter, b opal.Bounds, x f32, y f32, w f32, h f32, radius f32, lw f32, c opal.Color) {
	s := b.size.width / 24
	p.stroke_rect(opal.Bounds{pt(b, x, y), opal.Size{w * s, h * s}}, radius * s, lw * s, c)
}

// glyph_view is a canvas of the given size that draws the named glyph.
fn glyph_view(name string, size f32, ink opal.Color) opal.View {
	return opal.canvas(fn [name, ink] (mut p opal.Painter, b opal.Bounds) {
		draw_glyph(mut p, b, name, ink)
	}).frame(width: size, height: size)
}

fn kind_view(k Kind, size f32) opal.View {
	return opal.canvas(fn [k] (mut p opal.Painter, b opal.Bounds) {
		draw_kind(mut p, b, k)
	}).frame(width: size, height: size)
}

fn draw_glyph(mut p opal.Painter, b opal.Bounds, name string, ink opal.Color) {
	match name {
		'back' {
			// The original draws a full arrow, shaft and head, not a bare
			// chevron.
			line(mut p, b, 20, 12, 5, 12, 1.6, ink)
			pline(mut p, b, [[11.0, 6.0], [5.0, 12.0], [11.0, 18.0]], 1.6, ink)
		}
		'forward' {
			line(mut p, b, 4, 12, 19, 12, 1.6, ink)
			pline(mut p, b, [[13.0, 6.0], [19.0, 12.0], [13.0, 18.0]], 1.6, ink)
		}
		'up' {
			line(mut p, b, 12, 20, 12, 4, 1.6, ink)
			pline(mut p, b, [[6.0, 10.0], [12.0, 4.0], [18.0, 10.0]], 1.6, ink)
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
			pline(mut p, b, raw, 1.6, ink)
			poly(mut p, b, [[15.4, 5.6], [10.8, 2.1], [11.6, 8.0]], ink)
		}
		'chev_r' {
			pline(mut p, b, [[9.0, 6.0], [15.0, 12.0], [9.0, 18.0]], 1.6, ink)
		}
		'chev_d' {
			pline(mut p, b, [[6.0, 9.0], [12.0, 15.0], [18.0, 9.0]], 1.6, ink)
		}
		'chev_u' {
			pline(mut p, b, [[6.0, 15.0], [12.0, 9.0], [18.0, 15.0]], 1.6, ink)
		}
		'thispc' {
			// The address bar's leading mark in the original is a stroked
			// outline monitor in the secondary ink, not the filled place
			// glyph the rail uses.
			pline(mut p, b, [[3.0, 5.0], [21.0, 5.0], [21.0, 16.0], [3.0, 16.0], [3.0, 5.0]], 1.5, ink)
			line(mut p, b, 12, 16, 12, 20, 1.5, ink)
			line(mut p, b, 8, 20, 16, 20, 1.5, ink)
		}
		'folder' {
			pline(mut p, b, [[3.0, 6.0], [9.5, 6.0], [12.0, 8.5], [21.0, 8.5], [21.0, 19.0],
				[3.0, 19.0], [3.0, 6.0]], 1.5, ink)
		}
		'search' {
			ring(mut p, b, 10.5, 10.5, 6.0, 1.6, ink)
			line(mut p, b, 15, 15, 20, 20, 1.6, ink)
		}
		'new' {
			// The original's New mark is a plus inside a circle, not a
			// bare plus.
			ring(mut p, b, 12, 12, 8, 1.5, ink)
			line(mut p, b, 12, 8, 12, 16, 1.5, ink)
			line(mut p, b, 8, 12, 16, 12, 1.5, ink)
		}
		'cut' {
			// The original's scissors: both finger rings sit side by
			// side along the bottom and the blades cross above them.
			ring(mut p, b, 7, 17, 2.4, 1.4, ink)
			ring(mut p, b, 17, 17, 2.4, 1.4, ink)
			line(mut p, b, 9, 6, 16, 18, 1.4, ink)
			line(mut p, b, 15, 6, 8, 18, 1.4, ink)
		}
		'copy' {
			// The original draws the front sheet in full and only the
			// top and right edges of the sheet behind it, offset up
			// and to the right, all with square corners.
			srect(mut p, b, 4, 8, 10, 12, 0, 1.5, ink)
			pline(mut p, b, [[8.0, 4.0], [20.0, 4.0], [20.0, 16.0]], 1.5, ink)
		}
		'paste' {
			// The original's clipboard: a square board, a short stroked
			// line for the clip above its top edge, and one ruled line
			// inside. No filled tab.
			srect(mut p, b, 5, 6, 14, 14, 0, 1.5, ink)
			line(mut p, b, 9, 3, 15, 3, 1.5, ink)
			line(mut p, b, 9, 11, 15, 11, 1.5, ink)
		}
		'rename' {
			// The original's Rename mark is not a pencil: it is the
			// name field itself, a rectangle with a single text line
			// inside.
			srect(mut p, b, 4, 5, 16, 14, 0, 1.5, ink)
			line(mut p, b, 8, 12, 16, 12, 1.5, ink)
		}
		'trash' {
			// The original's bin: a flat lid line with no handle, a
			// body that tapers to the base, and two straight inner
			// lines.
			line(mut p, b, 4, 6, 20, 6, 1.5, ink)
			pline(mut p, b, [[6.0, 6.0], [7.0, 20.0], [17.0, 20.0], [18.0, 6.0]], 1.5, ink)
			line(mut p, b, 10, 10, 10, 17, 1.5, ink)
			line(mut p, b, 14, 10, 14, 17, 1.5, ink)
		}
		'share' {
			// The original's Share mark: an open tray and an arrow
			// rising straight up out of it, not the diagonal export
			// arrow. The same geometry serves the pane's Share pill
			// (the original's ShareSmall is identical).
			pline(mut p, b, [[4.0, 10.0], [4.0, 20.0], [20.0, 20.0], [20.0, 10.0]], 1.5, ink)
			line(mut p, b, 12, 4, 12, 14, 1.5, ink)
			pline(mut p, b, [[9.0, 7.0], [12.0, 4.0], [15.0, 7.0]], 1.5, ink)
		}
		'sort' {
			// The original's Sort mark is a pair of arrows, one up and
			// one down, not ruled lines with a caret.
			pline(mut p, b, [[7.0, 19.0], [7.0, 5.0], [4.0, 8.0], [7.0, 5.0], [10.0, 8.0]],
				1.5, ink)
			pline(mut p, b, [[17.0, 5.0], [17.0, 19.0], [14.0, 16.0], [17.0, 19.0], [20.0, 16.0]], 1.5, ink)
		}
		'view' {
			// Two small squares with ruled lines, the original's View
			// mark.
			srect(mut p, b, 4, 5, 4, 4, 0, 1.5, ink)
			line(mut p, b, 11, 7, 20, 7, 1.5, ink)
			srect(mut p, b, 4, 14, 4, 4, 0, 1.5, ink)
			line(mut p, b, 11, 16, 20, 16, 1.5, ink)
		}
		'filter' {
			// The original's Filter mark is a filled funnel.
			poly(mut p, b, [[3.0, 5.0], [21.0, 5.0], [14.0, 13.0], [14.0, 20.0], [10.0, 18.0],
				[10.0, 13.0]], ink)
		}
		'more' {
			circ(mut p, b, 5, 12, 1.6, ink)
			circ(mut p, b, 12, 12, 1.6, ink)
			circ(mut p, b, 19, 12, 1.6, ink)
		}
		'details' {
			// The original draws the window outline and a stroked
			// divider at x=14; the sidebar is not a filled panel.
			srect(mut p, b, 3, 5, 18, 14, 0, 1.5, ink)
			line(mut p, b, 14, 5, 14, 19, 1.5, ink)
		}
		'grid' {
			srect(mut p, b, 4, 4, 7, 7, 1.2, 1.5, ink)
			srect(mut p, b, 13, 4, 7, 7, 1.2, 1.5, ink)
			srect(mut p, b, 4, 13, 7, 7, 1.2, 1.5, ink)
			srect(mut p, b, 13, 13, 7, 7, 1.2, 1.5, ink)
		}
		'list' {
			circ(mut p, b, 5.5, 6, 1.3, ink)
			circ(mut p, b, 5.5, 12, 1.3, ink)
			circ(mut p, b, 5.5, 18, 1.3, ink)
			line(mut p, b, 9.5, 6, 20, 6, 1.6, ink)
			line(mut p, b, 9.5, 12, 20, 12, 1.6, ink)
			line(mut p, b, 9.5, 18, 20, 18, 1.6, ink)
		}
		'check' {
			pline(mut p, b, [[5.0, 12.5], [10.0, 17.0], [19.0, 7.0]], 1.8, ink)
		}
		'home' {
			poly(mut p, b, [[2.0, 12.0], [12.0, 3.0], [22.0, 12.0], [19.0, 12.0], [19.0, 21.0],
				[5.0, 21.0], [5.0, 12.0]], opal.rgb(0xf5a623))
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
			poly(mut p, b, [[4.0, 18.0], [10.0, 11.0], [14.0, 15.0], [17.0, 12.0], [21.0, 18.0]],
				opal.rgb(0xffffff))
		}
		'music' {
			poly(mut p, b, [[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], opal.rgb(0xe8734a))
			circ(mut p, b, 9, 16, 2.4, opal.rgb(0xffffff))
			line(mut p, b, 11.4, 16, 11.4, 7, 1.6, opal.rgb(0xffffff))
			line(mut p, b, 11.4, 7, 17, 8.8, 1.6, opal.rgb(0xffffff))
		}
		'videos' {
			poly(mut p, b, [[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], opal.rgb(0x8b5cf6))
			poly(mut p, b, [[10.0, 8.0], [18.0, 12.0], [10.0, 16.0]], opal.rgb(0xffffff))
		}
		'close' {
			// The original's Close cross spans 6..18 of the grid at
			// both the tab (11) and window (13) sizes.
			line(mut p, b, 6, 6, 18, 18, 1.5, ink)
			line(mut p, b, 18, 6, 6, 18, 1.5, ink)
		}
		'min' {
			line(mut p, b, 6, 12, 18, 12, 1.5, ink)
		}
		'max' {
			pline(mut p, b, [[6.0, 6.0], [18.0, 6.0], [18.0, 18.0], [6.0, 18.0], [6.0, 6.0]],
				1.5, ink)
		}
		else {}
	}
}

// draw_kind paints the file glyphs: the original's page silhouette in
// #f4f4f4 with a #c9c9c9 fold and a coloured mark per kind, and its yellow
// folder (darker back panel, raised tab, lighter front). The marks keep
// the original's metaphors and colours (rune-ui's page_glyph) but are
// drawn larger and heavier than the original's 1.0 to 1.4 unit strokes:
// at the listing's 16 px those strokes are sub-pixel and the marks
// collapse into specks. In the original that glyph is only the fallback
// behind real shell icons; here it carries every row, so it has to read
// at 16 px on its own. Filled shapes are preferred over strokes, and the
// image's mountains are two triangles because Opal fills polygons as a
// triangle fan, which cannot do concave outlines.
fn draw_kind(mut p opal.Painter, b opal.Bounds, k Kind) {
	match k {
		.folder {
			draw_folder(mut p, b)
		}
		.archive {
			draw_folder(mut p, b)
			for i in 0 .. 6 {
				y := 9.5 + f32(i) * 1.6
				x := if i % 2 == 0 { f32(10.6) } else { f32(12.2) }
				rect(mut p, b, x, y, 1.3, 1.1, 0, opal.rgb(0xa5761f))
			}
			rect(mut p, b, 10.9, 18.6, 2.2, 2.0, 0, opal.rgb(0x8a6118))
		}
		.app {
			rect(mut p, b, 3, 3, 18, 18, 4, opal.rgb(0x3b82c4))
			circ(mut p, b, 12, 12, 5.0, opal.rgb(0xffffff))
		}
		else {
			paper := opal.rgb(0xf4f4f4)
			grey := opal.rgb(0x9a9a9a)
			poly(mut p, b, [[5.0, 1.0], [14.0, 1.0], [19.0, 6.0], [19.0, 23.0], [5.0, 23.0]],
				paper)
			poly(mut p, b, [[14.0, 1.0], [14.0, 6.0], [19.0, 6.0]], opal.rgb(0xc9c9c9))
			match k {
				.pdf {
					line(mut p, b, 7, 9, 15, 9, 1.6, grey)
					line(mut p, b, 7, 11.3, 17, 11.3, 1.6, grey)
					poly(mut p, b, [[5.0, 13.5], [19.0, 13.5], [19.0, 20.5], [5.0, 20.5]],
						opal.rgb(0xd94848))
				}
				.code {
					pline(mut p, b, [[10.4, 9.3], [7.2, 13.0], [10.4, 16.7]], 2.1,
						opal.rgb(0x2f6fd0))
					pline(mut p, b, [[13.6, 9.3], [16.8, 13.0], [13.6, 16.7]], 2.1,
						opal.rgb(0x2f6fd0))
				}
				.sheet {
					rect(mut p, b, 6.5, 8.5, 11, 10.5, 0, opal.rgb(0x1f8f4e))
					line(mut p, b, 10.2, 8.5, 10.2, 19, 1.4, paper)
					line(mut p, b, 13.9, 8.5, 13.9, 19, 1.4, paper)
					line(mut p, b, 6.5, 12, 17.5, 12, 1.4, paper)
					line(mut p, b, 6.5, 15.5, 17.5, 15.5, 1.4, paper)
				}
				.slides {
					circ(mut p, b, 12, 13.5, 5.2, opal.rgb(0xe0642a))
					poly(mut p, b, [[12.0, 13.5], [12.0, 8.3], [17.2, 13.5]], paper)
				}
				.image {
					circ(mut p, b, 9.3, 9.8, 2.1, opal.rgb(0xf0b232))
					poly(mut p, b, [[6.0, 19.5], [11.0, 11.5], [15.0, 19.5]],
						opal.rgb(0x2fa8e0))
					poly(mut p, b, [[11.8, 19.5], [15.0, 13.2], [18.0, 19.5]],
						opal.rgb(0x2fa8e0))
				}
				.video {
					rect(mut p, b, 6.5, 8.5, 11, 10.5, 1.2, opal.rgb(0x3a3f4a))
					poly(mut p, b, [[10.4, 10.9], [15.2, 13.9], [10.4, 16.9]],
						opal.rgb(0x8b5cf6))
				}
				.audio {
					circ(mut p, b, 9.2, 16.8, 2.9, opal.rgb(0xe0518c))
					line(mut p, b, 12.1, 16.8, 12.1, 7.8, 2.0, opal.rgb(0xe0518c))
					line(mut p, b, 12.1, 7.8, 16.8, 9.4, 2.0, opal.rgb(0xe0518c))
				}
				.document {
					line(mut p, b, 7, 9, 17, 9, 1.8, opal.rgb(0x2f6fd0))
					line(mut p, b, 7, 12.2, 17, 12.2, 1.8, grey)
					line(mut p, b, 7, 15.4, 17, 15.4, 1.8, grey)
					line(mut p, b, 7, 18.6, 13, 18.6, 1.8, grey)
				}
				else {
					line(mut p, b, 7, 9.5, 17, 9.5, 1.8, grey)
					line(mut p, b, 7, 13, 17, 13, 1.8, grey)
					line(mut p, b, 7, 16.5, 14, 16.5, 1.8, grey)
				}
			}
		}
	}
}

fn draw_folder(mut p opal.Painter, b opal.Bounds) {
	poly(mut p, b, [[1.0, 7.0], [1.0, 4.0], [8.5, 4.0], [10.5, 6.5], [23.0, 6.5], [23.0, 20.0],
		[1.0, 20.0]], opal.rgb(0xd89427))
	s := b.size.width / 24
	front := opal.Bounds{opal.Point{b.origin.x, b.origin.y + 8.16 * s}, opal.Size{b.size.width, 13.9 * s}}
	p.fill_rounded_rect(front, 2.2 * s, opal.rgb(0xf5b942))
}
