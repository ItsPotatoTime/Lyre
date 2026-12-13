// Lyre, rewritten in V on Opal: a port of the Rust file manager in
// ../rune-ui. The window mirrors that build's Explorer shell as DESIGN.md
// and the Rust view code specify it: an address row and a command bar over
// a navigation rail, a details listing, and a details pane, in the dark
// palette the Rust build paints with. See README.md in this folder for
// what is covered and what is not.
module main

import os
import time
import opal
import opal.platform
import fileops
import fsmodel
import preview

// The dark palette, sampled from the Rust build's paint table. The chrome
// is three tones, not one: the address row is lighter than the command
// bar and content, which share a charcoal.
const hex_toolbar = 0x1a2127
const hex_command = 0x191919
const hex_content = 0x191919
const hex_status = 0x1c1c1c
const hex_field = 0x272e33
const hex_field_line = 0x3a4148
const hex_line = 0x3a3a3a
const hex_soft_line = 0x2b2b2b
const hex_text = 0xffffff
const hex_secondary = 0xe3e3e3
const hex_tertiary = 0xadadad
const hex_disabled = 0x6e6e6e
const hex_accent = 0x4cc2ff
const hex_accent_fill = 0x0078d4
const hex_rail_sel = 0x2d2d2d
const hex_row_sel = 0x2a2d31
const hex_sel_line = 0x454545
const hex_focus_line = 0x505050
const hex_thumb_bg = 0x222222
const hex_pill_off = 0x272727
const hex_tab_strip = 0x000d17
const hex_tab = 0x202429

fn col(hex u32) opal.Color {
	return opal.rgb(hex)
}

fn hover_col() opal.Color {
	return opal.rgba(0xffffff0e) // white at 5.5 percent, the Rust hover wash
}

fn clear_col() opal.Color {
	return opal.rgba(0x00000000)
}

// lyre_theme retunes Opal's built-in widgets (the text fields, the scroll
// view) to the same palette, so nothing on screen wears Opal's defaults.
fn lyre_theme() opal.Theme {
	return opal.Theme{
		window_background: col(hex_content)
		surface:           col(hex_content)
		secondary_surface: col(hex_toolbar)
		label:             col(hex_text)
		secondary_label:   col(hex_secondary)
		separator:         col(hex_line)
		accent:            col(hex_accent)
		accent_hover:      opal.rgb(0x7cd4ff)
		accent_pressed:    col(hex_accent_fill)
		on_accent:         opal.rgb(0x003048)
		field:             col(hex_field)
		track:             col(hex_line)
		focus_ring:        opal.rgba(0x4cc2ff70)
		destructive:       opal.rgb(0xe81123)
		corner_radius:     4
		font_size:         14
	}
}

struct Lyre {
	start string
}

fn (l Lyre) body(mut cx opal.Cx) opal.View {
	m := cx.model[AppState](AppState{
		nav:       fsmodel.Nav{
			current: l.start
		}
		path_text: l.start
	})
	st := m.get()
	handle := cx.app_handle()
	entries, list_err := visible_entries(st)
	focused := focused_entry(st, entries) or { fsmodel.Entry{} }
	have_focus := entries.len > 0

	mut body_row := []opal.View{}
	if st.nav_open {
		body_row << rail(m, st)
	}
	body_row << listing(m, st, entries, list_err)
	if st.preview_on {
		body_row << preview_pane(m, focused, have_focus)
	}
	mut root := opal.vstack([
		tab_strip(m, st, handle),
		address_row(m, st),
		command_bar(m, st, entries),
		conflict_bar(m, st),
		opal.hstack(body_row, spacing: 0).frame(max_height: opal.inf),
		status_bar(m, st, entries),
	], spacing: 0, alignment: .leading).frame(max_width: opal.inf, max_height: opal.inf)
		.theme(lyre_theme())
	root = root.focusable().on_key(key_handler(m, entries))
	if st.menu != '' {
		// Opal's tap dispatch does not stop at the topmost handler: the
		// TapMod bridge never stops propagation (the key bridge does), so
		// a menu item's tap also fires whatever control lies under the
		// panel. New > Folder over the rail navigated Home; a Sort item
		// over the header also toggled the sort. Menus are modal in the
		// original, so while one is open the window under it is disabled,
		// which keeps its tap handlers from registering at all.
		root = root.disabled(true)
		return opal.zstack([root, menu_layer(m, st, entries)])
	}
	return root
}

// hoverable wires a control's hover wash: the Rust build washes pressable
// chrome with white at 5.5 percent under the pointer.
fn hoverable(m opal.Model[AppState], v opal.View, id string) opal.View {
	return v.on_hover(fn [m, id] (h bool) {
		m.update(fn [id, h] (mut s AppState) {
			if h {
				s.hover = id
			} else if s.hover == id {
				s.hover = ''
			}
		})
	})
}

fn wash(st &AppState, id string) opal.Color {
	return if st.hover == id { hover_col() } else { clear_col() }
}

// ---------------------------------------------------------------- chrome --

// tab_strip mirrors the original's strip: a near-black band, the current
// folder as the single active tab (180 wide, 30 high, sitting on the
// band's bottom edge), a new-tab button, and the drawn window controls a
// borderless window needs. The port keeps one folder open at a time, so
// there is one tab; its close button and the new-tab button say so in the
// status bar rather than faking tab state. Minimize and maximize are
// drawn but inert: Opal's platform contract has no minimize or maximize
// call yet. Close works.
fn tab_strip(m opal.Model[AppState], st &AppState, handle opal.AppHandle) opal.View {
	cur := st.nav.current
	is_home := cur == os.home_dir()
	name := if is_home { 'Home' } else { os.base(cur) }
	mark := if is_home {
		glyph_view('home', 16, col(hex_text))
	} else {
		// The original marks a folder's tab with place_glyph's default
		// arm, the globe on a stand, not with the folder glyph.
		glyph_view('globe', 16, col(hex_text))
	}
	close_btn := hoverable(m, opal.vstack([
		glyph_view('close', 11, col(hex_secondary)),
	], spacing: 0).frame(width: 22, height: 22).corner_radius(4)
		.background(wash(st, 'tab-close')).accessibility_label('Close tab')
		.on_tap(fn [m] () {
			m.update(fn (mut s AppState) {
				s.status = 'This port keeps one tab; close the window to leave'
			})
		}), 'tab-close')
	tab := opal.hstack([
		mark,
		opal.text(name).font_size(12).foreground(col(hex_text)).line_limit(1)
			.frame(max_width: opal.inf, alignment: .leading),
		close_btn,
	], spacing: 8).padding_edges(0, 6, 0, 12).frame(width: 180, height: 30)
		.corner_radius(8).background(col(hex_tab))
	new_tab := hoverable(m, opal.vstack([
		opal.text('+').font_size(16).foreground(col(hex_secondary)),
	], spacing: 0).frame(width: 30, height: 30).corner_radius(4)
		.background(wash(st, 'tab-new')).accessibility_label('Open folder')
		.on_tap(fn [m, handle] () {
			handle.pick_folder('Open folder', fn [m] (path string) {
				if path != '' {
					act_navigate(m, path)
				}
			})
		}), 'tab-new')
	return opal.hstack([
		tab,
		new_tab,
		opal.spacer(),
		win_button(m, st, 'min', 'win-min', fn [m] () {
			m.update(fn (mut s AppState) {
				s.status = 'Minimize is not exposed by Opal yet'
			})
		}),
		win_button(m, st, 'max', 'win-max', fn [m] () {
			m.update(fn (mut s AppState) {
				s.status = 'Maximize is not exposed by Opal yet'
			})
		}),
		win_close_button(m, st, handle),
	], spacing: 2, alignment: .bottom).padding_edges(0, 0, 0, 8).frame(
		height:    38
		max_width: opal.inf
	)
		.background(col(hex_tab_strip))
}

fn win_button(m opal.Model[AppState], st &AppState, glyph string, id string, action fn ()) opal.View {
	label := match glyph {
		'min' { 'Minimize' }
		'max' { 'Maximize' }
		else { glyph }
	}
	return hoverable(m, opal.vstack([
		glyph_view(glyph, 13, col(hex_secondary)),
	], spacing: 0).frame(width: 46, height: 38).background(wash(st, id))
		.accessibility_label(label)
		.on_tap(action), id)
}

fn win_close_button(m opal.Model[AppState], st &AppState, handle opal.AppHandle) opal.View {
	bg := if st.hover == 'win-close' { opal.rgb(0xc42b1c) } else { clear_col() }
	return hoverable(m, opal.vstack([
		glyph_view('close', 13, col(hex_secondary)),
	], spacing: 0).frame(width: 46, height: 38).background(bg)
		.accessibility_label('Close window')
		.on_tap(fn [handle] () {
			handle.close_window()
		}), 'win-close')
}

fn address_row(m opal.Model[AppState], st &AppState) opal.View {
	// The row ends at the search field, as the original's does. An earlier
	// version of the port added an open-folder button after the search
	// field; it duplicated the tab strip's folder picker, so it is gone.
	return opal.hstack([
		nav_button(m, st, 'back', 'Back', 'nav-back', st.nav.can_back(), fn [m] () {
			act_back(m)
		}),
		nav_button(m, st, 'forward', 'Forward', 'nav-fwd', st.nav.can_forward(), fn [m] () {
			act_forward(m)
		}),
		nav_button(m, st, 'up', 'Up', 'nav-up', fsmodel.parent_of(st.nav.current) != st.nav.current,
			fn [m] () {
				act_up(m)
			}),
		nav_button(m, st, 'refresh', 'Refresh', 'nav-refresh', true, fn [m] () {
			m.update(fn (mut s AppState) {
				s.status = 'Refreshed'
			})
		}),
		opal.empty().frame(width: 6),
		breadcrumb(m, st),
		opal.empty().frame(width: 6),
		search_field(m, st),
	], spacing: 4).padding_xy(10, 8).frame(height: 46, max_width: opal.inf)
		.background(col(hex_toolbar))
}

fn nav_button(m opal.Model[AppState], st &AppState, glyph string, label string, id string, enabled bool, action fn ()) opal.View {
	ink := if enabled { col(hex_secondary) } else { col(hex_disabled) }
	mut inner := opal.vstack([glyph_view(glyph, 15, ink)], spacing: 0)
		.frame(width: 30, height: 30).corner_radius(4)
		.background(if enabled { wash(st, id) } else { clear_col() })
		.accessibility_label(label)
	if enabled {
		inner = hoverable(m, inner.on_tap(action), id)
	}
	return inner
}

struct Crumb {
	label string
	path  string
}

// crumb_segments splits a path the way the Rust build does: the root, then
// one segment per component, each carrying the prefix it opens.
fn crumb_segments(path string) []Crumb {
	mut out := [Crumb{'/', '/'}]
	if path == '/' {
		return out
	}
	mut prefix := ''
	for part in path.trim_left('/').split('/') {
		if part == '' {
			continue
		}
		prefix += '/${part}'
		out << Crumb{part, prefix}
	}
	return out
}

fn breadcrumb(m opal.Model[AppState], st &AppState) opal.View {
	if st.mode == 4 {
		return opal.hstack([
			glyph_view('thispc', 15, col(hex_secondary)),
			opal.text_field('Path', opal.bind(m, 'path_text')).frame(max_width: opal.inf),
			quiet_button(m, st, 'Go', 'crumb-go', fn [m] () {
				act_go(m)
			}),
		], spacing: 6).padding_xy(10, 0).frame(height: 30, max_width: opal.inf)
			.background(col(hex_field)).corner_radius(4).border(col(hex_field_line), 1)
	}
	mut items := []opal.View{}
	items << glyph_view('thispc', 15, col(hex_secondary))
	// Past five segments the original folds the middle away: the root, a
	// "…" crumb that opens the path editor, and the last three segments.
	mut segs := crumb_segments(st.nav.current)
	folded := segs.len > 5
	if folded {
		segs = [segs[0], segs[segs.len - 3], segs[segs.len - 2], segs[segs.len - 1]]
	}
	for i, c in segs {
		items << glyph_view('chev_r', 10, col(hex_tertiary))
		id := 'crumb:${c.path}'
		items << hoverable(m, opal.vstack([
			opal.text(c.label).font_size(14).foreground(col(hex_text)),
		], spacing: 0).padding_xy(4, 0).frame(height: 22).corner_radius(3)
			.background(wash(st, id)).on_tap(fn [m, c] () {
			act_navigate(m, c.path)
		}), id)
		if folded && i == 0 {
			items << glyph_view('chev_r', 10, col(hex_tertiary))
			items << hoverable(m, opal.vstack([
				opal.text('…').font_size(14).foreground(col(hex_text)),
			], spacing: 0).padding_xy(4, 0).frame(height: 22).corner_radius(3)
				.background(wash(st, 'crumb:fold')).on_tap(fn [m] () {
				m.update(fn (mut s AppState) {
					s.mode = 4
					s.path_text = s.nav.current
				})
			}), 'crumb:fold')
		}
	}
	// The blank space right of the crumbs opens the path editor, as a click
	// on the empty field does in Explorer and in the Rust build. It is its
	// own tap target so a crumb press never falls through to it.
	items << opal.text('').frame(max_width: opal.inf, height: 22).on_tap(fn [m] () {
		m.update(fn (mut s AppState) {
			s.mode = 4
			s.path_text = s.nav.current
		})
	})
	return opal.hstack(items, spacing: 6).padding_xy(10, 0)
		.frame(height: 30, max_width: opal.inf).background(col(hex_field)).corner_radius(4)
		.border(col(hex_field_line), 1)
}

// search_theme lines Opal's field chrome up with the port's own field
// boxes: the field strokes its border in separator at corner_radius
// minus one, where the breadcrumb box uses hex_field_line at radius 4.
fn search_theme() opal.Theme {
	return opal.Theme{
		...lyre_theme()
		separator:     col(hex_field_line)
		corner_radius: 5
	}
}

fn search_field(m opal.Model[AppState], st &AppState) opal.View {
	name := os.base(st.nav.current)
	label := if name == '' { 'Search' } else { 'Search ${name}' }
	// Opal's text field is a sealed control that paints its own box
	// (background, border, radius, a fixed height), so the search box
	// has to BE the field itself. The earlier version wrapped the field
	// in a second bordered box, and the two rounded rectangles landed
	// at different heights and widths: the doubling the parity review
	// caught, with the glyph boxed off at the field's right border.
	// Here the glyph overlays the field's right end, inside the same
	// box, as in the original.
	return opal.zstack([
		opal.text_field(label, opal.bind(m, 'query')).frame(width: 260, height: 30),
		glyph_view('search', 14, col(hex_secondary)).padding_edges(0, 10, 0, 0),
	], alignment: .trailing).theme(search_theme())
}

fn command_bar(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) opal.View {
	have_targets := targets(st, entries).len > 0
	mut items := []opal.View{}
	items << cmd_menu_button(m, st, 'new', 'New', 'cmd-new', 'new')
	items << vsep()
	items << cmd_icon_button(m, st, 'cut', 'cmd-cut', have_targets, fn [m, entries] () {
		act_clipboard(m, entries, true)
	})
	items << cmd_icon_button(m, st, 'copy', 'cmd-copy', have_targets, fn [m, entries] () {
		act_clipboard(m, entries, false)
	})
	items << cmd_icon_button(m, st, 'paste', 'cmd-paste', st.clip.len > 0, fn [m] () {
		act_paste(m)
	})
	items << cmd_icon_button(m, st, 'rename', 'cmd-rename', have_targets, fn [m, entries] () {
		act_start_rename(m, entries)
	})
	items << cmd_icon_button(m, st, 'share', 'cmd-share', have_targets, fn [m] () {
		m.update(fn (mut s AppState) {
			s.status = 'Sharing arrives with the share sheet'
		})
	})
	items << cmd_icon_button(m, st, 'trash', 'cmd-delete', have_targets, fn [m, entries] () {
		act_trash(m, entries)
	})
	items << vsep()
	items << cmd_menu_button(m, st, 'sort', 'Sort', 'cmd-sort', 'sort')
	items << cmd_menu_button(m, st, 'view', 'View', 'cmd-view', 'view')
	items << cmd_menu_button(m, st, 'filter', 'Filter', 'cmd-filter', 'filter')
	items << vsep()
	items << cmd_icon_button(m, st, 'more', 'cmd-more', true, fn [m] () {
		m.update(fn (mut s AppState) {
			s.menu = if s.menu == 'more' { '' } else { 'more' }
		})
	})
	items << opal.spacer()
	items << toggle_button(m, st, 'Details', 'cmd-details', st.preview_on, fn [m] () {
		m.update(fn (mut s AppState) {
			s.preview_on = !s.preview_on
		})
	})
	return opal.hstack(items, spacing: 2).padding_xy(10, 6)
		.frame(height: 44, max_width: opal.inf).background(col(hex_command))
}

// vsep is the command bar's divider: a hairline 20 tall centred in a
// 13-wide slot, the Rust build's separator.
fn vsep() opal.View {
	return opal.vstack([
		opal.empty().frame(width: 1, height: 20).background(col(hex_line)),
	], spacing: 0).frame(width: 13, height: 32)
}

fn cmd_icon_button(m opal.Model[AppState], st &AppState, glyph string, id string, enabled bool, action fn ()) opal.View {
	ink := if enabled { col(hex_secondary) } else { col(hex_disabled) }
	// Icon-only controls still need a name a screen reader can speak.
	label := match glyph {
		'cut' { 'Cut' }
		'copy' { 'Copy' }
		'paste' { 'Paste' }
		'rename' { 'Rename' }
		'share' { 'Share' }
		'trash' { 'Delete' }
		'more' { 'More' }
		else { glyph }
	}
	mut inner := opal.vstack([glyph_view(glyph, 17, ink)], spacing: 0)
		.frame(width: 32, height: 32).corner_radius(4)
		.background(if enabled { wash(st, id) } else { clear_col() })
		.accessibility_label(label)
	if enabled {
		inner = hoverable(m, inner.on_tap(action), id)
	}
	return inner
}

// cmd_menu_button is a command-bar button that opens one of the flyout
// menus: an optional leading glyph, the label, and a small chevron, lit
// while its menu is open.
fn cmd_menu_button(m opal.Model[AppState], st &AppState, glyph string, label string, id string, menu string) opal.View {
	mut parts := []opal.View{}
	if glyph != '' {
		parts << glyph_view(glyph, 16, col(hex_secondary))
	}
	parts << opal.text(label).font_size(14).foreground(col(hex_text))
	parts << glyph_view('chev_d', 10, col(hex_tertiary))
	bg := if st.menu == menu { col(hex_rail_sel) } else { wash(st, id) }
	mut inner := opal.hstack(parts, spacing: 6).padding_xy(8, 0).frame(height: 32)
		.corner_radius(4).background(bg)
	inner = hoverable(m, inner.on_tap(fn [m, menu] () {
		m.update(fn [menu] (mut s AppState) {
			s.menu = if s.menu == menu { '' } else { menu }
		})
	}), id)
	return inner
}

const hex_menu = 0x2b2b2b
const hex_menu_line = 0x454545
const menu_w = 248.0
const menu_top = 130.0

// menu_layer is the open flyout: a full-window tap catcher that closes
// it, and the panel itself under its command-bar button. Panel geometry
// and row shape follow the Rust build's menu_overlay: 248 wide, rows of
// 30 with an 18-wide leading slot, hairline separators.
fn menu_layer(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) opal.View {
	x := match st.menu {
		'new' { f32(10) }
		'sort' { f32(343) }
		'view' { f32(425) }
		'filter' { f32(501) }
		'more' { f32(594) }
		else { f32(10) }
	}
	catcher := opal.empty().frame(max_width: opal.inf, max_height: opal.inf)
		.on_tap(fn [m] () {
			m.update(fn (mut s AppState) {
				s.menu = ''
			})
		})
	panel := opal.vstack(menu_rows(m, st, entries), spacing: 0, alignment: .leading)
		.padding_xy(4, 4).frame(width: menu_w).corner_radius(8)
		.background(col(hex_menu)).border(col(hex_menu_line), 1)
	placed := opal.vstack([
		opal.empty().frame(height: menu_top),
		opal.hstack([
			opal.empty().frame(width: x),
			panel,
			opal.spacer(),
		], spacing: 0),
		opal.spacer(),
	], spacing: 0, alignment: .leading).frame(max_width: opal.inf, max_height: opal.inf)
	return opal.zstack([catcher, placed])
}

fn menu_rows(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) []opal.View {
	return match st.menu {
		'new' { new_menu_rows(m, st) }
		'sort' { sort_menu_rows(m, st) }
		'view' { view_menu_rows(m, st) }
		'filter' { filter_menu_rows(m, st) }
		'more' { more_menu_rows(m, st, entries) }
		else { []opal.View{} }
	}
}

// menu_item is one flyout row: leading slot (a check, an icon, or
// nothing), the label, and an optional right-aligned hint.
fn menu_item(m opal.Model[AppState], st &AppState, label string, lead string, hint string, disabled bool, action fn ()) opal.View {
	id := 'menu:${st.menu}:${label}'
	ink := if disabled { col(hex_disabled) } else { col(hex_text) }
	mut lead_view := opal.empty().frame(width: 18, height: 15)
	if lead != '' {
		lead_view = opal.vstack([glyph_view(lead, 15, col(hex_secondary))], spacing: 0)
			.frame(width: 18, height: 15)
	}
	mut parts := [lead_view, opal.text(label).font_size(14).foreground(ink).line_limit(1)
		.frame(max_width: opal.inf, alignment: .leading)]
	if hint != '' {
		parts << opal.text(hint).font_size(12).foreground(col(hex_tertiary))
	}
	mut row := opal.hstack(parts, spacing: 8).padding_xy(8, 0).frame(
		height:    30
		max_width: opal.inf
	)
		.corner_radius(4).background(if disabled { clear_col() } else { wash(st, id) })
	if !disabled {
		row = hoverable(m, row.on_tap(action), id)
	}
	return row
}

fn menu_sep() opal.View {
	return opal.empty().frame(height: 1, max_width: opal.inf).background(col(hex_menu_line))
		.padding_xy(0, 4)
}

fn close_menu(m opal.Model[AppState]) {
	m.update(fn (mut s AppState) {
		s.menu = ''
	})
}

fn new_menu_rows(m opal.Model[AppState], st &AppState) []opal.View {
	return [
		menu_item(m, st, 'Folder', 'new', '', false, fn [m] () {
			close_menu(m)
			act_start_new_folder(m)
		}),
		menu_item(m, st, 'Shortcut', 'new', '', true, fn () {}),
	]
}

fn sort_menu_rows(m opal.Model[AppState], st &AppState) []opal.View {
	// Label, then the port's sort key: 0 name, 2 modified, 3 type, 1 size.
	pairs := [['Name', '0'], ['Date modified', '2'], ['Type', '3'], ['Size', '1']]
	mut rows := []opal.View{}
	for pr in pairs {
		key := pr[1].int()
		lead := if st.sort_key == key { 'check' } else { '' }
		rows << menu_item(m, st, pr[0], lead, '', false, fn [m, key] () {
			m.update(fn [key] (mut s AppState) {
				s.sort_key = key
				s.menu = ''
			})
		})
	}
	rows << menu_sep()
	rows << menu_item(m, st, 'Ascending', if st.sort_asc { 'check' } else { '' }, '', false, fn [m] () {
		m.update(fn (mut s AppState) {
			s.sort_asc = true
			s.menu = ''
		})
	})
	rows << menu_item(m, st, 'Descending', if !st.sort_asc { 'check' } else { '' }, '', false, fn [m] () {
		m.update(fn (mut s AppState) {
			s.sort_asc = false
			s.menu = ''
		})
	})
	return rows
}

fn view_menu_rows(m opal.Model[AppState], st &AppState) []opal.View {
	not_yet := fn [m] (label string) {
		m.update(fn [label] (mut s AppState) {
			s.status = '${label} view is not in this port yet'
			s.menu = ''
		})
	}
	return [
		menu_item(m, st, 'Details', 'check', '', false, fn [m] () {
			close_menu(m)
		}),
		menu_item(m, st, 'List', 'list', '', false, fn [not_yet] () {
			not_yet('List')
		}),
		menu_item(m, st, 'Tiles', 'tiles', '', false, fn [not_yet] () {
			not_yet('Tiles')
		}),
		menu_item(m, st, 'Large icons', 'grid', '', false, fn [not_yet] () {
			not_yet('Large icons')
		}),
		menu_sep(),
		menu_item(m, st, 'Compact view', if st.compact { 'check' } else { '' }, '', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.compact = !s.compact
				s.menu = ''
			})
		}),
		menu_sep(),
		menu_item(m, st, 'Show hidden items', if st.show_hidden { 'check' } else { '' }, '', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.show_hidden = !s.show_hidden
				s.menu = ''
			})
		}),
		menu_item(m, st, 'File name extensions', if st.show_ext { 'check' } else { '' }, '', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.show_ext = !s.show_ext
				s.menu = ''
			})
		}),
		menu_item(m, st, 'Preview pane', if st.preview_on { 'check' } else { '' }, '', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.preview_on = !s.preview_on
				s.menu = ''
			})
		}),
		menu_item(m, st, 'Navigation pane', if st.nav_open { 'check' } else { '' }, '', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.nav_open = !s.nav_open
				s.menu = ''
			})
		}),
	]
}

fn filter_menu_rows(m opal.Model[AppState], st &AppState) []opal.View {
	labels := ['All items', 'Folders', 'Documents', 'Images', 'Video', 'Audio', 'Compressed archives',
		'Code and programs']
	mut rows := []opal.View{}
	for i, label in labels {
		lead := if st.filter == i { 'check' } else { '' }
		rows << menu_item(m, st, label, lead, '', false, fn [m, i] () {
			m.update(fn [i] (mut s AppState) {
				s.filter = i
				s.menu = ''
			})
		})
	}
	return rows
}

fn more_menu_rows(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) []opal.View {
	return [
		menu_item(m, st, 'Undo', '', 'Ctrl+Z', true, fn () {}),
		menu_item(m, st, 'Redo', '', 'Ctrl+Y', true, fn () {}),
		menu_sep(),
		menu_item(m, st, 'Refresh', 'refresh', 'F5', false, fn [m] () {
			m.update(fn (mut s AppState) {
				s.status = 'Refreshed'
				s.menu = ''
			})
		}),
		menu_item(m, st, 'Select all', '', 'Ctrl+A', false, fn [m, entries] () {
			m.update(fn [entries] (mut s AppState) {
				for e in entries {
					s.selected[e.path] = true
				}
				s.menu = ''
			})
		}),
	]
}

// toggle_button is a labelled command-bar button that sits lit while its
// state is on, the way the Rust build lights Details when the pane shows.
// It carries the Details glyph beside the label, as the original's does.
fn toggle_button(m opal.Model[AppState], st &AppState, label string, id string, on bool, action fn ()) opal.View {
	bg := if on { col(hex_rail_sel) } else { wash(st, id) }
	mut inner := opal.hstack([
		glyph_view('details', 16, col(hex_secondary)),
		opal.text(label).font_size(14).foreground(col(hex_text)),
	], spacing: 6).padding_xy(8, 0).frame(height: 32).corner_radius(4).background(bg)
	inner = hoverable(m, inner.on_tap(action), id)
	return inner
}

// quiet_button is a small text button for the conflict bar, the path
// editor, and the listing's error state.
fn quiet_button(m opal.Model[AppState], st &AppState, label string, id string, action fn ()) opal.View {
	mut inner := opal.vstack([
		opal.text(label).font_size(14).foreground(col(hex_text)),
	], spacing: 0).padding_xy(10, 0).frame(height: 30).corner_radius(4).background(wash(st, id))
	inner = hoverable(m, inner.on_tap(action), id)
	return inner
}

fn conflict_bar(m opal.Model[AppState], st &AppState) opal.View {
	if st.mode != 3 {
		return opal.empty()
	}
	return opal.hstack([
		opal.text(st.status).font_size(14).foreground(col(hex_accent)),
		opal.spacer(),
		quiet_button(m, st, 'Replace', 'conf-replace', fn [m] () {
			act_resolve_conflict(m, fileops.Conflict.replace)
		}),
		quiet_button(m, st, 'Keep both', 'conf-keep', fn [m] () {
			act_resolve_conflict(m, fileops.Conflict.keep_both)
		}),
		quiet_button(m, st, 'Skip', 'conf-skip', fn [m] () {
			act_skip_conflict(m)
		}),
	], spacing: 6).padding_xy(10, 7).frame(height: 44, max_width: opal.inf)
		.background(col(hex_toolbar))
}

// ------------------------------------------------------------------ rail --

fn place_glyph_name(place string) string {
	return match place {
		'Home' { 'home' }
		'Desktop' { 'monitor' }
		'Downloads' { 'downloads' }
		'Documents' { 'documents' }
		'Pictures' { 'pictures' }
		'Music' { 'music' }
		'Videos' { 'videos' }
		else { 'home' }
	}
}

fn rail(m opal.Model[AppState], st &AppState) opal.View {
	mut items := []opal.View{}
	places := fsmodel.places()
	for p in places {
		if p.name == 'Home' {
			items << rail_item(m, st, p, 'home')
		}
	}
	items << rail_sep()
	for p in places {
		if p.name != 'Home' {
			items << rail_item(m, st, p, place_glyph_name(p.name))
		}
	}
	items << rail_sep()
	// This PC: a header row with the expansion chevron the Rust build
	// draws, and the volumes as indented leaves beneath it.
	vol_active := st.nav.current == '/'
	mut pc_children := []opal.View{}
	// The expansion chevron leads the row in the original, ahead of the
	// place glyph; the port once trailed it at the row's right end.
	pc_children << glyph_view(if st.vol_open { 'chev_d' } else { 'chev_r' }, 9,
		col(hex_tertiary))
	pc_children << glyph_view('monitor', 16, col(hex_secondary))
	pc_children << opal.text('This PC').font_size(14)
		.foreground(if vol_active { col(hex_text) } else { col(hex_secondary) })
		.frame(max_width: opal.inf, alignment: .leading)
	mut pc := opal.hstack(pc_children, spacing: 8).padding_xy(8, 0)
		.frame(height: 28, max_width: opal.inf, alignment: .leading).corner_radius(4)
		.background(if vol_active {
			col(hex_rail_sel)
		} else {
			wash(st, 'rail:thispc')
		})
	if vol_active {
		pc = pc.border(col(hex_sel_line), 1)
	}
	pc = hoverable(m, pc.on_tap(fn [m] () {
		m.update(fn (mut s AppState) {
			s.vol_open = !s.vol_open
		})
	}), 'rail:thispc')
	items << pc
	if st.vol_open {
		for v in fsmodel.volumes() {
			items << rail_leaf(m, st, v)
		}
	}
	return opal.scroll(opal.vstack(items, spacing: 1, alignment: .leading).padding_edges(6, 4,
		6, 4)).frame(width: 155, max_height: opal.inf).background(col(hex_content))
}

fn rail_sep() opal.View {
	return opal.vstack([
		opal.empty().frame(height: 1, max_width: opal.inf).background(col(hex_soft_line)),
	], spacing: 0).padding_xy(0, 5)
}

fn rail_item(m opal.Model[AppState], st &AppState, p fsmodel.Place, glyph string) opal.View {
	active := st.nav.current == p.path
	id := 'rail:${p.path}'
	mut inner := opal.hstack([
		glyph_view(glyph, 16, col(hex_secondary)),
		opal.text(p.name).font_size(14)
			.foreground(if active { col(hex_text) } else { col(hex_secondary) })
			.frame(max_width: opal.inf, alignment: .leading),
	], spacing: 8).padding_xy(8, 0).frame(height: 28, max_width: opal.inf, alignment: .leading)
		.corner_radius(4)
		.background(if active { col(hex_rail_sel) } else { wash(st, id) })
	if active {
		inner = inner.border(col(hex_sel_line), 1)
	}
	inner = hoverable(m, inner.on_tap(fn [m, p] () {
		act_navigate(m, p.path)
	}), id)
	return inner
}

fn rail_leaf(m opal.Model[AppState], st &AppState, v fsmodel.Place) opal.View {
	active := st.nav.current == v.path
	id := 'leaf:${v.path}'
	mut inner := opal.hstack([
		opal.text(v.name).font_size(14)
			.foreground(if active { col(hex_text) } else { col(hex_secondary) }),
	], spacing: 0).padding_edges(0, 0, 0, 31)
		.frame(height: 24, max_width: opal.inf, alignment: .leading)
		.background(if active { col(hex_rail_sel) } else { wash(st, id) })
	inner = hoverable(m, inner.on_tap(fn [m, v] () {
		act_navigate(m, v.path)
	}), id)
	return inner
}

// --------------------------------------------------------------- listing --

fn header_cell(m opal.Model[AppState], st &AppState, label string, key int, width f32, right bool) opal.View {
	// The sort indicator is a drawn chevron in the header's icon language,
	// not a text arrow glyph riding in the label font.
	mut parts := []opal.View{}
	parts << opal.text(label).font_size(12).foreground(col(hex_secondary))
	if st.sort_key == key {
		parts << glyph_view(if st.sort_asc { 'chev_u' } else { 'chev_d' }, 10,
			col(hex_secondary))
	}
	align := if right { opal.Alignment.trailing } else { opal.Alignment.leading }
	mut cell := opal.hstack(parts, spacing: 4).padding_edges(0, 8, 0, 12)
	if width > 0 {
		cell = cell.frame(width: width, height: 32, alignment: align)
	} else {
		cell = cell.frame(max_width: opal.inf, height: 32, alignment: align)
	}
	cell = cell.background(wash(st, 'hdr:${key}'))
	return hoverable(m, cell.on_tap(fn [m, key] () {
		act_sort(m, key)
	}), 'hdr:${key}')
}

fn col_sep() opal.View {
	return opal.vstack([
		opal.empty().frame(width: 1, height: 16).background(col(hex_line)),
	], spacing: 0).frame(width: 8, height: 32)
}

// row_sep is the listing row's column divider: the same 8-wide slot as the
// header's, with the softer hairline the Rust build draws inside rows.
fn row_sep(h f32) opal.View {
	return opal.vstack([
		opal.empty().frame(width: 1, height: 16).background(col(hex_soft_line)),
	], spacing: 0).frame(width: 8, height: h)
}

fn listing_header(m opal.Model[AppState], st &AppState) opal.View {
	return opal.hstack([
		header_cell(m, st, 'Name', 0, 0, false),
		col_sep(),
		header_cell(m, st, 'Date modified', 2, 140, false),
		col_sep(),
		header_cell(m, st, 'Type', 3, 120, false),
		col_sep(),
		header_cell(m, st, 'Size', 1, 80, true),
		col_sep(),
	], spacing: 0).frame(height: 32, max_width: opal.inf)
}

// new_folder_row is the new-folder editor, sitting at the head of the
// listing the way the original's in-place creation does. An earlier
// version of the port edited the name in a bar above the listing that
// shoved every row down when it appeared; rename already edited in its
// row, and the two patterns are now the same one.
fn new_folder_row(m opal.Model[AppState], st &AppState) opal.View {
	row_h := if st.compact { f32(22) } else { f32(28) }
	return opal.hstack([
		opal.hstack([
			kind_view('', .folder, 16),
			opal.text_field('Name', opal.bind(m, 'edit_text')).frame(max_width: opal.inf),
		], spacing: 8).padding_edges(0, 8, 0, 12)
			.frame(max_width: opal.inf, alignment: .leading),
	], spacing: 0).frame(height: row_h, max_width: opal.inf, alignment: .leading)
		.background(col(hex_row_sel))
}

fn listing(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry, list_err string) opal.View {
	mut parts := []opal.View{}
	parts << listing_header(m, st)
	parts << opal.empty().frame(height: 1, max_width: opal.inf).background(col(hex_line))
	if st.mode == 2 {
		parts << new_folder_row(m, st)
		parts << opal.empty().frame(height: 1, max_width: opal.inf)
			.background(col(hex_soft_line))
	}
	if list_err != '' {
		// A folder that cannot be read is an error state, never an empty
		// folder: it says what failed and offers the retry.
		parts << opal.vstack([
			opal.spacer(),
			opal.text('This folder could not be read').font_size(14)
				.foreground(col(hex_text)),
			opal.text(list_err).font_size(12).foreground(col(hex_tertiary)),
			quiet_button(m, st, 'Try again', 'list-retry', fn [m] () {
				act_retry_listing(m)
			}),
			opal.spacer(),
		], spacing: 10).frame(max_width: opal.inf, max_height: opal.inf)
	} else if entries.len == 0 {
		msg := if st.query.trim_space() != '' {
			'No items match your search'
		} else {
			'This folder is empty'
		}
		parts << opal.vstack([
			opal.spacer(),
			opal.text(msg).font_size(14).foreground(col(hex_tertiary)),
			opal.spacer(),
		], spacing: 0).frame(max_width: opal.inf, max_height: opal.inf)
	} else {
		row_h := if st.compact { f32(22) } else { f32(28) }
		parts << opal.lazy_vstack(entries.len, row_h, fn [m, entries, st] (i int) opal.View {
			return entry_row(m, st, entries[i], i)
		})
	}
	return opal.vstack(parts, spacing: 0, alignment: .leading)
		.frame(max_width: opal.inf, max_height: opal.inf).background(col(hex_content))
}

fn entry_row(m opal.Model[AppState], st &AppState, e fsmodel.Entry, i int) opal.View {
	selected := st.selected[e.path]
	focused := i == st.focus
	kind := classify(e.name, e.is_dir)
	id := 'row:${e.path}'
	bg := if selected {
		col(hex_row_sel)
	} else {
		wash(st, id)
	}
	date := if e.modified > 0 {
		time.unix(e.modified).custom_format('YYYY-MM-DD HH:mm')
	} else {
		''
	}
	size := if e.is_dir { '' } else { fsmodel.human_size(e.size) }
	row_h := if st.compact { f32(22) } else { f32(28) }
	disp_name := if !st.show_ext && !e.is_dir {
		fsmodel.strip_ext(e.name)
	} else {
		e.name
	}
	// Renaming edits the name in place in the row, as the original does:
	// the name cell becomes the editor field while mode 1 targets it.
	name_cell := if st.mode == 1 && st.edit_target == e.path {
		opal.text_field('Name', opal.bind(m, 'edit_text')).frame(max_width: opal.inf)
	} else {
		opal.text(disp_name).font_size(14).foreground(col(hex_text)).line_limit(1)
	}
	mut row := opal.hstack([
		opal.hstack([
			kind_view(e.name, kind, 16),
			name_cell,
		], spacing: 8).padding_edges(0, 8, 0, 12)
			.frame(max_width: opal.inf, alignment: .leading).clip(),
		row_sep(row_h),
		opal.hstack([
			opal.text(date).font_size(14).foreground(col(hex_secondary)).line_limit(1),
		], spacing: 0).padding_edges(0, 8, 0, 12).frame(width: 140, alignment: .leading).clip(),
		row_sep(row_h),
		opal.hstack([
			opal.text(kind_label(kind)).font_size(14).foreground(col(hex_secondary)).line_limit(1),
		], spacing: 0).padding_edges(0, 8, 0, 12).frame(width: 120, alignment: .leading).clip(),
		row_sep(row_h),
		opal.hstack([
			opal.text(size).font_size(14).foreground(col(hex_secondary)).line_limit(1),
		], spacing: 0).padding_edges(0, 12, 0, 8).frame(width: 80, alignment: .trailing).clip(),
		row_sep(row_h),
	], spacing: 0).frame(height: row_h, max_width: opal.inf, alignment: .leading).background(bg)
	if focused && selected {
		row = row.border(col(hex_focus_line), 1)
	}
	// Hidden entries render like any other row in the shipped build's
	// details view. The port once greyed the name and faded the row on
	// top of each other, which DESIGN.md's earlier-build spec suggested
	// and the shipped build does not do; the double treatment also put
	// the name under the contrast floor.
	if st.clip_cut && e.path in st.clip {
		row = row.opacity(0.4)
	}
	row = row.accessibility_selected(selected)
	row = hoverable(m, row.on_tap(fn [m, i, e] () {
		act_tap(m, i, e)
	}), id)
	return row
}

// ----------------------------------------------------------------- pane --

fn fact_row(label string, value string) opal.View {
	return opal.hstack([
		opal.text(label).font_size(12).foreground(col(hex_tertiary))
			.frame(width: 96, alignment: .leading),
		opal.text(value).font_size(12).foreground(col(hex_secondary)).line_limit(1)
			.frame(max_width: opal.inf, alignment: .trailing).clip(),
	], spacing: 8).frame(max_width: opal.inf, alignment: .leading)
}

fn preview_pane(m opal.Model[AppState], e fsmodel.Entry, have bool) opal.View {
	kind := classify(e.name, e.is_dir)
	mut items := []opal.View{}
	// The thumbnail band: the image itself for an image, the entry's glyph
	// at 64 for everything else, on the Rust build's thumbnail tone. The
	// image is fitted inside the band at its own aspect, as the original
	// fits it; Opal's image view only knows how to fill the frame it is
	// given, so the fitted frame is computed from the image's dimensions
	// (preview.image_size) and centred in the band. When the dimensions
	// are not readable the band falls back to filling it.
	if have && preview.is_image(e.path) {
		mut thumb := opal.image(e.path, resizable: true).frame(width: 298, height: 210)
		if iw, ih := preview.image_size(e.path) {
			mut scale := f32(298) / f32(iw)
			if f32(210) / f32(ih) < scale {
				scale = f32(210) / f32(ih)
			}
			thumb = opal.image(e.path, resizable: true)
				.frame(width: int(f32(iw) * scale), height: int(f32(ih) * scale))
		}
		items << opal.vstack([
			opal.spacer(),
			opal.hstack([opal.spacer(), thumb, opal.spacer()], spacing: 0),
			opal.spacer(),
		], spacing: 0).frame(height: 210, max_width: opal.inf).background(col(hex_thumb_bg))
	} else if have {
		items << opal.vstack([
			opal.spacer(),
			kind_view(e.name, kind, 64),
			opal.spacer(),
		], spacing: 0).frame(height: 210, max_width: opal.inf).background(col(hex_thumb_bg))
	} else {
		items << opal.empty().frame(height: 210, max_width: opal.inf)
			.background(col(hex_thumb_bg))
	}
	if have {
		items << opal.vstack([
			opal.hstack([
				kind_view(e.name, kind, 22),
				opal.text(e.name).font_size(14).bold().foreground(col(hex_text))
					.frame(max_width: opal.inf, alignment: .leading),
			], spacing: 10),
			hoverable(m, opal.hstack([
				glyph_view('share', 14, col(hex_accent)),
				opal.text('Share').font_size(12).foreground(col(hex_text)),
			], spacing: 8).padding_xy(10, 0)
				.frame(height: 30, max_width: opal.inf, alignment: .leading)
				.corner_radius(4).background(col(hex_pill_off)).on_tap(fn [m] () {
				m.update(fn (mut s AppState) {
					s.status = 'Share is not implemented in this slice'
				})
			}), 'pane-share'),
		], spacing: 12, alignment: .leading).padding_edges(18, 24, 0, 24)
		mut facts := []opal.View{}
		facts << opal.text('Details').font_size(14).bold().foreground(col(hex_text))
		mut size := ''
		mut modified := ''
		mut location := fsmodel.parent_of(e.path)
		if d := preview.describe(e.path) {
			if !d.is_dir {
				size = fsmodel.human_size(d.size)
			}
			modified = time.unix(d.modified).custom_format('YYYY-MM-DD HH:mm')
			if d.link_to != '' {
				location = d.link_to
			}
		}
		facts << fact_row('Type', kind_label(kind))
		facts << fact_row('Size', size)
		facts << fact_row('File location', location)
		facts << fact_row('Date modified', modified)
		items << opal.vstack(facts, spacing: 10, alignment: .leading)
			.padding_edges(18, 24, 0, 24)
		if preview.is_text_candidate(e.path) && !preview.is_image(e.path) {
			body := preview.text_preview(e.path, 8192, 80)
			if body != '' {
				items << opal.empty().frame(height: 1, max_width: opal.inf)
					.background(col(hex_soft_line))
				items << opal.scroll(opal.text(body).monospaced().font_size(11)
					.foreground(col(hex_secondary))).frame(max_height: opal.inf)
					.padding_edges(12, 24, 12, 24)
			}
		}
	}
	inner := opal.vstack(items, spacing: 0, alignment: .leading)
		.frame(width: 299, max_height: opal.inf).background(col(hex_content))
	return opal.hstack([
		opal.empty().frame(width: 1, max_height: opal.inf).background(col(hex_line)),
		inner,
	], spacing: 0).frame(width: 300, max_height: opal.inf)
}

// ------------------------------------------------------------ status bar --

fn status_bar(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) opal.View {
	mut items := []opal.View{}
	items << opal.text(if entries.len == 1 {
		'1 item'
	} else {
		'${entries.len} items'
	}).font_size(12).foreground(col(hex_secondary))
	items << opal.empty().frame(width: 1, height: 12).background(col(hex_line))
	mut middle := st.status
	if middle == '' && st.selected.len == 1 {
		for e in entries {
			if st.selected[e.path] {
				sz := if e.is_dir { '' } else { fsmodel.human_size(e.size) }
				dt := if e.modified > 0 {
					time.unix(e.modified).custom_format('YYYY-MM-DD HH:mm')
				} else {
					''
				}
				middle = '${e.name}   ${sz}   ${dt}'.trim_space()
				break
			}
		}
	} else if middle == '' && st.selected.len > 1 {
		middle = '${st.selected.len} selected'
	}
	middle_col := if st.status != '' { col(hex_accent) } else { col(hex_secondary) }
	items << opal.text(middle).font_size(12).foreground(middle_col)
	items << opal.spacer()
	items << opal.hstack([
		view_toggle(m, st, 'details', true),
		view_toggle(m, st, 'grid', false),
	], spacing: 1).padding_xy(2, 1).corner_radius(4).border(col(hex_line), 1)
	return opal.hstack(items, spacing: 8).padding_xy(12, 0)
		.frame(height: 24, max_width: opal.inf).background(col(hex_status))
}

fn view_toggle(m opal.Model[AppState], st &AppState, glyph string, active bool) opal.View {
	id := 'view:${glyph}'
	mut inner := opal.vstack([glyph_view(glyph, 13, if active {
		col(hex_text)
	} else {
		col(hex_tertiary)
	})], spacing: 0).frame(width: 24, height: 18).corner_radius(3)
		.background(if active { col(hex_rail_sel) } else { wash(st, id) })
		.accessibility_label(if glyph == 'grid' { 'Grid view' } else { 'Details view' })
	inner = hoverable(m, inner.on_tap(fn [m, glyph] () {
		if glyph == 'grid' {
			m.update(fn (mut s AppState) {
				s.status = 'Grid view is not in this port yet'
			})
		}
	}), id)
	return inner
}

// ------------------------------------------------------------------ keys --

fn act_go(m opal.Model[AppState]) {
	st := m.get()
	mut path := st.path_text.trim_space()
	if path == '' {
		return
	}
	if path.starts_with('~') {
		path = os.home_dir() + path[1..]
	} else if !path.starts_with('/') {
		path = os.join_path(st.nav.current, path)
	}
	path = os.abs_path(path)
	if os.is_dir(path) {
		act_navigate(m, path)
	} else {
		m.update(fn [path] (mut s AppState) {
			s.status = 'Not a folder: ${path}'
		})
	}
}

fn key_handler(m opal.Model[AppState], entries []fsmodel.Entry) fn (string, platform.Modifiers) bool {
	return fn [m, entries] (key string, mod platform.Modifiers) bool {
		st := m.get()
		if st.menu != '' {
			if key == 'escape' {
				close_menu(m)
				return true
			}
			return false
		}
		if st.mode == 4 {
			match key {
				'enter', 'return' {
					act_go(m)
					return true
				}
				'escape' {
					m.update(fn (mut s AppState) {
						s.mode = 0
					})
					return true
				}
				else {
					return false
				}
			}
		}
		if st.mode == 1 || st.mode == 2 {
			match key {
				'enter', 'return' {
					act_confirm_edit(m)
					return true
				}
				'escape' {
					act_cancel_edit(m)
					return true
				}
				else {
					return false
				}
			}
		}
		if mod.alt {
			match key {
				'left' {
					act_back(m)
					return true
				}
				'right' {
					act_forward(m)
					return true
				}
				'up' {
					act_up(m)
					return true
				}
				else {}
			}
		}
		if mod.ctrl && mod.shift && key == 'n' {
			act_start_new_folder(m)
			return true
		}
		if mod.ctrl {
			match key {
				'c' {
					act_clipboard(m, entries, false)
					return true
				}
				'x' {
					act_clipboard(m, entries, true)
					return true
				}
				'v' {
					act_paste(m)
					return true
				}
				'a' {
					act_select_all(m, entries)
					return true
				}
				'l' {
					m.update(fn (mut s AppState) {
						s.mode = 4
						s.path_text = s.nav.current
					})
					return true
				}
				else {}
			}
		}
		match key {
			'enter', 'return' {
				if e := focused_entry(st, entries) {
					act_open(m, e)
				}
				return true
			}
			'backspace' {
				act_up(m)
				return true
			}
			'delete' {
				act_trash(m, entries)
				return true
			}
			'f2' {
				act_start_rename(m, entries)
				return true
			}
			'f5' {
				m.update(fn (mut s AppState) {
					s.status = 'Refreshed'
				})
				return true
			}
			'space' {
				act_toggle_focus(m, entries)
				return true
			}
			'up' {
				act_move_focus(m, entries, -1)
				return true
			}
			'down' {
				act_move_focus(m, entries, 1)
				return true
			}
			'home' {
				act_focus_edge(m, entries, false)
				return true
			}
			'end' {
				act_focus_edge(m, entries, true)
				return true
			}
			'pageup' {
				act_focus_page(m, entries, -1)
				return true
			}
			'pagedown' {
				act_focus_page(m, entries, 1)
				return true
			}
			'escape' {
				m.update(fn (mut s AppState) {
					s.selected = map[string]bool{}
				})
				return true
			}
			else {
				return false
			}
		}
	}
}

fn main() {
	mut start := os.home_dir()
	if os.args.len > 1 && os.is_dir(os.args[1]) {
		start = os.abs_path(os.args[1])
	}
	opal.app(
		title: 'Lyre'
		size:  opal.Size{1120, 720}
		root:  Lyre{
			start: start
		}
	)
}
