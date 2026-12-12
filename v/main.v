// Lyre, rewritten in V on Opal: an experimental port of the Rust file
// manager in ../rune-ui. See README.md in this folder for what is covered,
// what is not, and how to build it.
module main

import os
import time
import opal
import opal.platform
import fileops
import fsmodel
import preview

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
	entries := visible_entries(st)
	focused := focused_entry(st, entries) or { fsmodel.Entry{} }
	have_focus := entries.len > 0

	mut root := opal.vstack([
		toolbar(m, st, handle),
		command_bar(m, st, entries),
		editor_bar(m, st),
		conflict_bar(m, st),
		opal.hstack([
			sidebar(m),
			opal.divider(),
			listing(m, st, entries),
			opal.divider(),
			preview_pane(focused, have_focus),
		], spacing: 0).frame(max_height: opal.inf),
		status_bar(st, entries),
	], spacing: 0, alignment: .leading).frame(max_width: opal.inf, max_height: opal.inf)
	root = root.focusable().on_key(key_handler(m, entries))
	return root
}

fn toolbar(m opal.Model[AppState], st &AppState, handle opal.AppHandle) opal.View {
	return opal.hstack([
		opal.button('Back', fn [m] () {
			act_back(m)
		}).disabled(!st.nav.can_back()),
		opal.button('Forward', fn [m] () {
			act_forward(m)
		}).disabled(!st.nav.can_forward()),
		opal.button('Up', fn [m] () {
			act_up(m)
		}),
		opal.button('Open folder…', fn [m, handle] () {
			handle.pick_folder('Open folder', fn [m] (path string) {
				if path != '' {
					act_navigate(m, path)
				}
			})
		}),
		opal.text_field('Path', opal.bind(m, 'path_text')).frame(max_width: opal.inf),
		opal.button('Go', fn [m] () {
			act_go(m)
		}),
		opal.text_field('Search this folder', opal.bind(m, 'query')).frame(width: 210),
	], spacing: 6).padding(8).background(opal.theme.secondary_surface)
}

fn command_bar(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) opal.View {
	return opal.hstack([
		opal.button('New folder', fn [m] () {
			act_start_new_folder(m)
		}),
		opal.button('Rename', fn [m, entries] () {
			act_start_rename(m, entries)
		}),
		opal.button('Copy', fn [m, entries] () {
			act_clipboard(m, entries, false)
		}),
		opal.button('Cut', fn [m, entries] () {
			act_clipboard(m, entries, true)
		}),
		opal.button('Paste', fn [m] () {
			act_paste(m)
		}).disabled(st.clip.len == 0),
		opal.button('Trash', fn [m, entries] () {
			act_trash(m, entries)
		}),
		opal.button('Open', fn [m, entries] () {
			if e := focused_entry(m.get(), entries) {
				act_open(m, e)
			}
		}),
		opal.spacer(),
		opal.text('Sort:'),
		sort_button(m, st, 'Name', 0),
		sort_button(m, st, 'Size', 1),
		sort_button(m, st, 'Date', 2),
		opal.toggle('Hidden', opal.bind(m, 'show_hidden')),
	], spacing: 6).padding(8)
}

fn sort_button(m opal.Model[AppState], st &AppState, label string, key int) opal.View {
	mut text := label
	if st.sort_key == key {
		text += if st.sort_asc { ' ↑' } else { ' ↓' }
	}
	return opal.button(text, fn [m, key] () {
		act_sort(m, key)
	})
}

fn editor_bar(m opal.Model[AppState], st &AppState) opal.View {
	if st.mode != 1 && st.mode != 2 {
		return opal.empty()
	}
	label := if st.mode == 1 { 'Rename to:' } else { 'New folder:' }
	return opal.hstack([
		opal.text(label),
		opal.text_field('Name', opal.bind(m, 'edit_text')).frame(max_width: opal.inf),
		opal.button('OK', fn [m] () {
			act_confirm_edit(m)
		}),
		opal.button('Cancel', fn [m] () {
			act_cancel_edit(m)
		}),
	], spacing: 6).padding(8).background(opal.theme.secondary_surface)
}

fn conflict_bar(m opal.Model[AppState], st &AppState) opal.View {
	if st.mode != 3 {
		return opal.empty()
	}
	return opal.hstack([
		opal.text(st.status),
		opal.spacer(),
		opal.button('Replace', fn [m] () {
			act_resolve_conflict(m, fileops.Conflict.replace)
		}),
		opal.button('Keep both', fn [m] () {
			act_resolve_conflict(m, fileops.Conflict.keep_both)
		}),
		opal.button('Skip', fn [m] () {
			act_skip_conflict(m)
		}),
	], spacing: 6).padding(8).background(opal.theme.secondary_surface)
}

fn sidebar(m opal.Model[AppState]) opal.View {
	mut items := []opal.View{}
	items << opal.text('Places').font(.headline).padding(6)
	for p in fsmodel.places() {
		items << opal.button(p.name, fn [m, p] () {
			act_navigate(m, p.path)
		}).frame(max_width: opal.inf)
	}
	items << opal.text('Volumes').font(.headline).padding(6)
	for p in fsmodel.volumes() {
		items << opal.button(p.name, fn [m, p] () {
			act_navigate(m, p.path)
		}).frame(max_width: opal.inf)
	}
	return opal.scroll(opal.vstack(items, spacing: 2, alignment: .leading).padding(6))
		.frame(width: 180, max_height: opal.inf)
		.background(opal.theme.secondary_surface)
}

fn listing(m opal.Model[AppState], st &AppState, entries []fsmodel.Entry) opal.View {
	header := opal.hstack([
		opal.text('Name').frame(max_width: opal.inf),
		opal.text('Size').frame(width: 90),
		opal.text('Modified').frame(width: 150),
	], spacing: 8).padding_xy(10, 4)
	rows := opal.lazy_vstack(entries.len, 28, fn [m, entries, st] (i int) opal.View {
		e := entries[i]
		selected := st.selected[e.path]
		focused := i == st.focus
		bg := if selected {
			opal.theme.accent
		} else if focused {
			opal.rgb(0x3a4356)
		} else {
			opal.rgba(0x00000000)
		}
		fg := if selected { opal.theme.on_accent } else { opal.theme.label }
		dot_color := if e.is_dir {
			opal.rgb(0xe8b34b)
		} else if preview.is_image(e.path) {
			opal.rgb(0x6aa6e8)
		} else {
			opal.rgb(0x9aa3ad)
		}
		date := if e.modified > 0 {
			time.unix(e.modified).custom_format('YYYY-MM-DD HH:mm')
		} else {
			''
		}
		size := if e.is_dir { '' } else { fsmodel.human_size(e.size) }
		return opal.hstack([
			opal.empty().frame(width: 10, height: 10).background(dot_color).corner_radius(3),
			opal.text(e.name).foreground(fg).frame(max_width: opal.inf),
			opal.text(size).foreground(fg).frame(width: 90),
			opal.text(date).foreground(fg).frame(width: 150),
		], spacing: 8).padding_xy(10, 4).background(bg).on_tap(fn [m, i, e] () {
			act_tap(m, i, e)
		})
	})
	return opal.vstack([header, opal.divider(), rows], spacing: 0, alignment: .leading)
		.frame(max_width: opal.inf, max_height: opal.inf)
}

fn preview_pane(e fsmodel.Entry, have bool) opal.View {
	if !have {
		return opal.vstack([opal.text('Nothing selected').foreground(opal.theme.secondary_label)],
			spacing:   8
			alignment: .leading
		).padding(10).frame(width: 250, max_height: opal.inf)
			.background(opal.theme.secondary_surface)
	}
	mut items := []opal.View{}
	items << opal.text(e.name).font(.headline)
	if d := preview.describe(e.path) {
		items << opal.text(d.type_label).foreground(opal.theme.secondary_label)
		if !d.is_dir {
			items << opal.text('Size: ${fsmodel.human_size(d.size)}')
		}
		items << opal.text('Modified: ${time.unix(d.modified).custom_format('YYYY-MM-DD HH:mm:ss')}')
		items << opal.text('Permissions: ${d.mode:03o}')
		if d.link_to != '' {
			items << opal.text('Link to: ${d.link_to}')
		}
	}
	if preview.is_image(e.path) {
		items << opal.image(e.path, resizable: true).frame(max_width: opal.inf, height: 190)
	} else if preview.is_text_candidate(e.path) {
		body := preview.text_preview(e.path, 8192, 80)
		if body != '' {
			items << opal.divider()
			items << opal.scroll(opal.text(body).monospaced().font_size(11))
				.frame(max_height: opal.inf)
		}
	}
	return opal.vstack(items, spacing: 8, alignment: .leading).padding(10)
		.frame(width: 250, max_height: opal.inf).background(opal.theme.secondary_surface)
}

fn status_bar(st &AppState, entries []fsmodel.Entry) opal.View {
	mut parts := []string{}
	parts << '${entries.len} item(s)'
	if st.query.trim_space() != '' {
		parts << 'searching in ${st.nav.current}'
	}
	if st.selected.len > 0 {
		parts << '${st.selected.len} selected'
	}
	if st.status != '' {
		parts << st.status
	}
	return opal.text(parts.join('  ·  ')).padding(8)
		.frame(max_width: opal.inf).background(opal.theme.secondary_surface)
}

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
