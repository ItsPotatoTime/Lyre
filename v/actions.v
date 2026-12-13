module main

import os
import time
import opal
import fileops
import fsmodel

// The window's whole state. Views read it through the model; every action
// below mutates it through the model, which is what redraws.
struct AppState {
mut:
	nav           fsmodel.Nav
	selected      map[string]bool
	focus         int // index into the visible entries
	status        string
	show_hidden   bool
	sort_key      int // 0 name, 1 size, 2 modified, 3 type
	sort_asc      bool = true
	query         string
	path_text     string
	preview_on    bool = true // the details pane, toggled from the command bar
	vol_open      bool   // the This PC rail group is expanded
	hover         string // id of the control or row under the pointer
	mode          int    // 0 normal, 1 rename, 2 new folder, 3 paste conflict, 4 address edit
	edit_text     string
	edit_target   string
	clip          []string
	clip_cut      bool
	pending       []string // paste queue, head is the item in flight
	pending_cut   bool
	conflict_dst  string // folder the head of the paste queue is headed to
	last_tap_path string
	last_tap_ms   i64
	menu          string // '' or the open command-bar menu: new, sort, view, filter, more
	filter        int    // 0 all, 1 folders, 2 documents, 3 images, 4 video, 5 audio, 6 archives, 7 code
	show_ext      bool = true // file name extensions, from the View menu
	compact       bool // compact rows, from the View menu
	nav_open      bool = true // the navigation rail, from the View menu
	list_nonce    int // bumped by the error state's retry to force a re-read
}

// visible_entries computes what the listing shows right now: the current
// folder's entries, or the search results when a query is typed. Reading on
// each build keeps the port simple and always current; the Rust build
// streams and caches instead, which the README for this port says plainly.
// The second result is the folder read error, '' when the read worked: an
// unreadable folder must render as an error, never as an empty folder.
fn visible_entries(st &AppState) ([]fsmodel.Entry, string) {
	mut entries := []fsmodel.Entry{}
	mut read_err := ''
	if st.query.trim_space() != '' {
		entries = fsmodel.search_names(st.nav.current, st.query, st.show_hidden, 500)
	} else {
		entries = fsmodel.list_dir(st.nav.current, st.show_hidden) or {
			read_err = err.msg()
			[]fsmodel.Entry{}
		}
	}
	key := match st.sort_key {
		1 { fsmodel.SortKey.size }
		2 { fsmodel.SortKey.modified }
		3 { fsmodel.SortKey.kind }
		else { fsmodel.SortKey.name }
	}
	fsmodel.sort_entries(mut entries, key, st.sort_asc)
	if st.filter != 0 {
		entries = entries.filter(filter_match(st.filter, it))
	}
	return entries, read_err
}

// filter_match is the Filter menu's predicate, kind for kind the same
// table the Rust build's Filter::matches uses.
fn filter_match(f int, e fsmodel.Entry) bool {
	k := classify(e.name, e.is_dir)
	return match f {
		1 { e.is_dir }
		2 { k in [.pdf, .document, .sheet, .slides, .text] }
		3 { k == .image }
		4 { k == .video }
		5 { k == .audio }
		6 { k == .archive }
		7 { k in [.code, .app] }
		else { true }
	}
}

fn focused_entry(st &AppState, entries []fsmodel.Entry) ?fsmodel.Entry {
	if entries.len == 0 {
		return none
	}
	idx := if st.focus < 0 {
		0
	} else if st.focus >= entries.len {
		entries.len - 1
	} else {
		st.focus
	}
	return entries[idx]
}

// targets returns what an operation should act on: the selection when there
// is one, else the focused entry.
fn targets(st &AppState, entries []fsmodel.Entry) []string {
	if st.selected.len > 0 {
		mut out := []string{}
		for e in entries {
			if st.selected[e.path] {
				out << e.path
			}
		}
		if out.len > 0 {
			return out
		}
	}
	if e := focused_entry(st, entries) {
		return [e.path]
	}
	return []
}

fn act_navigate(m opal.Model[AppState], path string) {
	m.update(fn [path] (mut st AppState) {
		st.nav.go(path)
		st.selected = map[string]bool{}
		st.focus = 0
		st.query = ''
		st.path_text = path
		st.mode = 0
		st.status = ''
	})
}

fn act_up(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		parent := fsmodel.parent_of(st.nav.current)
		if parent != st.nav.current {
			st.nav.go(parent)
			st.selected = map[string]bool{}
			st.focus = 0
			st.query = ''
			st.path_text = parent
			st.mode = 0
		}
	})
}

fn act_back(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		if st.nav.go_back() {
			st.selected = map[string]bool{}
			st.focus = 0
			st.query = ''
			st.path_text = st.nav.current
			st.mode = 0
		}
	})
}

fn act_forward(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		if st.nav.go_forward() {
			st.selected = map[string]bool{}
			st.focus = 0
			st.query = ''
			st.path_text = st.nav.current
			st.mode = 0
		}
	})
}

fn act_open(m opal.Model[AppState], e fsmodel.Entry) {
	if e.is_dir {
		act_navigate(m, e.path)
		return
	}
	fileops.open_default(e.path) or {
		msg := 'Could not open ${e.name}: ${err.msg()}'
		m.update(fn [msg] (mut st AppState) {
			st.status = msg
		})
		return
	}
	m.update(fn [e] (mut st AppState) {
		st.status = 'Opened ${e.name}'
	})
}

// act_tap is a row click: select, and open on a double click, which the
// view layer does not distinguish, so two taps on the same row inside the
// double-click window are treated as one open.
fn act_tap(m opal.Model[AppState], idx int, e fsmodel.Entry) {
	now := time.sys_mono_now() / 1_000_000
	st := m.get()
	open := st.last_tap_path == e.path && now - st.last_tap_ms < 450
	m.update(fn [now, idx, e, open] (mut s AppState) {
		s.last_tap_path = if open { '' } else { e.path }
		s.last_tap_ms = now
		s.focus = idx
		s.selected = {
			e.path: true
		}
	})
	if open {
		act_open(m, e)
	}
}

fn act_toggle_focus(m opal.Model[AppState], entries []fsmodel.Entry) {
	m.update(fn [entries] (mut st AppState) {
		if e := focused_entry(st, entries) {
			if st.selected[e.path] {
				st.selected.delete(e.path)
			} else {
				st.selected[e.path] = true
			}
		}
	})
}

fn act_select_all(m opal.Model[AppState], entries []fsmodel.Entry) {
	m.update(fn [entries] (mut st AppState) {
		for e in entries {
			st.selected[e.path] = true
		}
	})
}

fn act_clipboard(m opal.Model[AppState], entries []fsmodel.Entry, cut bool) {
	paths := targets(m.get(), entries)
	if paths.len == 0 {
		return
	}
	m.update(fn [paths, cut] (mut st AppState) {
		st.clip = paths.clone()
		st.clip_cut = cut
		st.status = if cut {
			'Cut ${paths.len} ${item_word(paths.len)}'
		} else {
			'Copied ${paths.len} ${item_word(paths.len)}'
		}
	})
}

fn act_paste(m opal.Model[AppState]) {
	st := m.get()
	if st.clip.len == 0 {
		return
	}
	dst := st.nav.current
	pending := st.clip.clone()
	cut := st.clip_cut
	m.update(fn [pending, cut, dst] (mut s AppState) {
		s.pending = pending
		s.pending_cut = cut
		s.conflict_dst = dst
	})
	paste_step(m)
}

// paste_attempt runs one paste item and reports (done, error message).
fn paste_attempt(src string, dst string, cut bool, how fileops.Conflict) (bool, string) {
	if cut {
		fileops.move_entry(src, dst, how) or { return false, err.msg() }
	} else {
		fileops.copy_entry(src, dst, how) or { return false, err.msg() }
	}
	return true, ''
}

// paste_step works through the paste queue with the strict conflict policy;
// the first item that collides stops the queue and raises the conflict bar,
// which the resolve actions below then answer for that one item.
fn paste_step(m opal.Model[AppState]) {
	for {
		st := m.get()
		if st.pending.len == 0 {
			m.update(fn (mut s AppState) {
				s.mode = 0
			})
			return
		}
		src := st.pending[0]
		dst := st.conflict_dst
		ok, msg := paste_attempt(src, dst, st.pending_cut, .fail)
		if !ok {
			target := os.join_path(dst, os.base(src))
			if os.exists(target) {
				m.update(fn [src] (mut s AppState) {
					s.mode = 3
					s.status = '${os.base(src)} already exists here'
				})
				return
			}
			m.update(fn [msg] (mut s AppState) {
				s.status = msg
				if s.pending.len > 0 {
					s.pending.delete(0)
				}
			})
			continue
		}
		m.update(fn [src] (mut s AppState) {
			s.pending.delete(0)
			s.status = 'Pasted ${os.base(src)}'
			if s.pending_cut && s.pending.len == 0 {
				s.clip = []
				s.clip_cut = false
			}
		})
	}
}

fn act_resolve_conflict(m opal.Model[AppState], how fileops.Conflict) {
	st := m.get()
	if st.pending.len == 0 {
		return
	}
	src := st.pending[0]
	if how != .fail {
		ok, msg := paste_attempt(src, st.conflict_dst, st.pending_cut, how)
		if !ok {
			m.update(fn [msg] (mut s AppState) {
				s.status = msg
			})
			return
		}
	}
	m.update(fn (mut s AppState) {
		if s.pending.len > 0 {
			s.pending.delete(0)
		}
		s.mode = 0
	})
	paste_step(m)
}

fn act_skip_conflict(m opal.Model[AppState]) {
	m.update(fn (mut s AppState) {
		if s.pending.len > 0 {
			s.pending.delete(0)
		}
		s.mode = 0
	})
	paste_step(m)
}

fn act_trash(m opal.Model[AppState], entries []fsmodel.Entry) {
	paths := targets(m.get(), entries)
	if paths.len == 0 {
		return
	}
	mut done := 0
	mut failure := ''
	for p in paths {
		fileops.trash_entry(p) or {
			failure = err.msg()
			continue
		}
		done++
	}
	m.update(fn [done, failure] (mut st AppState) {
		st.selected = map[string]bool{}
		st.status = if failure != '' {
			failure
		} else {
			'Moved ${done} ${item_word(done)} to the trash'
		}
	})
}

fn act_start_rename(m opal.Model[AppState], entries []fsmodel.Entry) {
	if e := focused_entry(m.get(), entries) {
		m.update(fn [e] (mut st AppState) {
			st.mode = 1
			st.edit_target = e.path
			st.edit_text = e.name
		})
	}
}

fn act_start_new_folder(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		st.mode = 2
		st.edit_text = 'New Folder'
		st.edit_target = ''
	})
}

fn act_confirm_edit(m opal.Model[AppState]) {
	st := m.get()
	mode := st.mode
	text := st.edit_text
	target := st.edit_target
	current := st.nav.current
	mut failure := ''
	mut created := ''
	if mode == 1 {
		fileops.rename_entry(target, text) or { failure = err.msg() }
	} else if mode == 2 {
		created = fileops.create_folder(current, text) or {
			failure = err.msg()
			''
		}
	}
	m.update(fn [failure, created] (mut s AppState) {
		if failure != '' {
			s.status = failure
		} else {
			s.mode = 0
			if created != '' {
				s.selected = {
					created: true
				}
				s.status = 'Created ${os.base(created)}'
			}
		}
	})
}

fn act_cancel_edit(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		st.mode = 0
	})
}

fn act_sort(m opal.Model[AppState], key int) {
	m.update(fn [key] (mut st AppState) {
		if st.sort_key == key {
			st.sort_asc = !st.sort_asc
		} else {
			st.sort_key = key
			st.sort_asc = true
		}
	})
}

// act_move_focus moves the keyboard focus and selects what it lands on.
// The original's move_focus selects the entry it lands on, so the selection,
// the focus ring and the details pane all track the arrows together; moving
// focus alone left the ring invisible (it renders only on the selected row)
// while the pane followed focus, so the two visibly disagreed.
fn act_move_focus(m opal.Model[AppState], entries []fsmodel.Entry, delta int) {
	m.update(fn [entries, delta] (mut st AppState) {
		if entries.len == 0 {
			return
		}
		mut f := st.focus + delta
		if f < 0 {
			f = 0
		}
		if f >= entries.len {
			f = entries.len - 1
		}
		st.focus = f
		st.selected = {
			entries[f].path: true
		}
	})
}

// act_focus_edge is Home and End: focus and select the first or last entry.
fn act_focus_edge(m opal.Model[AppState], entries []fsmodel.Entry, last bool) {
	m.update(fn [entries, last] (mut st AppState) {
		if entries.len == 0 {
			return
		}
		st.focus = if last { entries.len - 1 } else { 0 }
		st.selected = {
			entries[st.focus].path: true
		}
	})
}

// act_focus_page is PageUp and PageDown. The original pages by the number
// of rows on screen; the port's model carries no viewport metric, so a page
// is a fixed ten rows.
fn act_focus_page(m opal.Model[AppState], entries []fsmodel.Entry, dir int) {
	act_move_focus(m, entries, dir * 10)
}

fn item_word(n int) string {
	return if n == 1 { 'item' } else { 'items' }
}

// act_retry_listing answers the listing error state's Try again: the
// listing re-reads the folder on every build, so bumping the nonce is all
// a retry takes.
fn act_retry_listing(m opal.Model[AppState]) {
	m.update(fn (mut st AppState) {
		st.list_nonce++
	})
}
