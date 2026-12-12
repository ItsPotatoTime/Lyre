// fsmodel: the filesystem as data. Directory listings, sorting, places,
// navigation history and name search, with no UI and no side effects beyond
// reading. Everything here is exercised by fsmodel_test.v.
module fsmodel

import os

pub struct Entry {
pub:
	name     string
	path     string
	is_dir   bool
	is_link  bool
	size     i64 // bytes; 0 for directories
	modified i64 // unix seconds
	hidden   bool
}

pub enum SortKey {
	name
	size
	modified
	kind
}

// ext_of is the lowercase extension used by the kind sort: the part after
// the last dot, '' for dotfiles and extensionless names.
fn ext_of(name string) string {
	idx := name.last_index('.') or { return '' }
	if idx <= 0 {
		return ''
	}
	return name[idx + 1..].to_lower()
}

// strip_ext removes the extension for display when the View menu's File
// name extensions option is off. Dotfiles and extensionless names are
// returned unchanged.
pub fn strip_ext(name string) string {
	idx := name.last_index('.') or { return name }
	if idx <= 0 {
		return name
	}
	return name[..idx]
}

// list_dir reads one directory. Entries whose metadata cannot be read are
// skipped rather than failing the whole listing: a folder with one broken
// symlink in it still opens.
pub fn list_dir(path string, show_hidden bool) ![]Entry {
	names := os.ls(path)!
	mut entries := []Entry{cap: names.len}
	for name in names {
		hidden := name.starts_with('.')
		if hidden && !show_hidden {
			continue
		}
		full := os.join_path(path, name)
		st := os.lstat(full) or { continue }
		ft := st.get_filetype()
		is_dir := ft == .directory || (ft == .symbolic_link && os.is_dir(full))
		entries << Entry{
			name:     name
			path:     full
			is_dir:   is_dir
			is_link:  ft == .symbolic_link
			size:     if is_dir { i64(0) } else { i64(st.size) }
			modified: st.mtime
			hidden:   hidden
		}
	}
	return entries
}

// sort_entries orders a listing the way Explorer does: folders always lead,
// then the chosen key. Name order is case-insensitive with a case-sensitive
// tiebreak so the result is stable and total.
pub fn sort_entries(mut entries []Entry, key SortKey, ascending bool) {
	entries.sort_with_compare(fn [key, ascending] (a &Entry, b &Entry) int {
		if a.is_dir != b.is_dir {
			return if a.is_dir { -1 } else { 1 }
		}
		mut c := 0
		match key {
			.name {
				la, lb := a.name.to_lower(), b.name.to_lower()
				c = if la < lb {
					-1
				} else if la > lb {
					1
				} else if a.name < b.name {
					-1
				} else if a.name > b.name {
					1
				} else {
					0
				}
			}
			.size {
				c = if a.size < b.size {
					-1
				} else if a.size > b.size {
					1
				} else {
					0
				}
			}
			.modified {
				c = if a.modified < b.modified {
					-1
				} else if a.modified > b.modified {
					1
				} else {
					0
				}
			}
			.kind {
				ea, eb := ext_of(a.name), ext_of(b.name)
				c = if ea < eb {
					-1
				} else if ea > eb {
					1
				} else if a.name.to_lower() < b.name.to_lower() {
					-1
				} else if a.name.to_lower() > b.name.to_lower() {
					1
				} else {
					0
				}
			}
		}
		if !ascending {
			c = -c
		}
		return c
	})
}

pub fn human_size(size i64) string {
	if size < 1024 {
		return '${size} B'
	}
	units := ['KB', 'MB', 'GB', 'TB']
	mut v := f64(size)
	mut u := -1
	for v >= 1024 && u < units.len - 1 {
		v /= 1024
		u++
	}
	return '${v:.1f} ${units[u]}'
}

pub fn parent_of(path string) string {
	clean := path.trim_right('/')
	if clean == '' {
		return '/'
	}
	idx := clean.last_index('/') or { return '/' }
	if idx == 0 {
		return '/'
	}
	return clean[..idx]
}

// Nav is per-window navigation history: a current path, a back stack and a
// forward stack. Going somewhere new clears the forward stack.
pub struct Nav {
pub mut:
	current string
	back    []string
	forward []string
}

pub fn (mut n Nav) go(path string) {
	if path == n.current {
		return
	}
	if n.current != '' {
		n.back << n.current
	}
	n.forward = []
	n.current = path
}

pub fn (mut n Nav) go_back() bool {
	if n.back.len == 0 {
		return false
	}
	n.forward << n.current
	n.current = n.back.last()
	n.back.delete_last()
	return true
}

pub fn (mut n Nav) go_forward() bool {
	if n.forward.len == 0 {
		return false
	}
	n.back << n.current
	n.current = n.forward.last()
	n.forward.delete_last()
	return true
}

pub fn (n Nav) can_back() bool {
	return n.back.len > 0
}

pub fn (n Nav) can_forward() bool {
	return n.forward.len > 0
}

pub struct Place {
pub:
	name string
	path string
}

// places returns the navigation rail's fixed entries: Home and the XDG user
// directories that exist on this machine.
pub fn places() []Place {
	home := os.home_dir()
	mut out := [Place{'Home', home}]
	for name in ['Desktop', 'Documents', 'Downloads', 'Pictures', 'Music', 'Videos'] {
		p := os.join_path(home, name)
		if os.is_dir(p) {
			out << Place{name, p}
		}
	}
	return out
}

// volumes returns mounted filesystems worth showing: the root and anything
// mounted under the usual removable-media roots. Read from /proc/mounts;
// pseudo filesystems never appear there under those roots.
pub fn volumes() []Place {
	mut out := [Place{'File System', '/'}]
	content := os.read_file('/proc/mounts') or { return out }
	for line in content.split('\n') {
		fields := line.split(' ')
		if fields.len < 2 {
			continue
		}
		mount := fields[1].replace('\\040', ' ')
		if mount.starts_with('/media/') || mount.starts_with('/run/media/')
			|| mount.starts_with('/mnt/') {
			name := mount.all_after_last('/')
			out << Place{if name == '' { mount } else { name }, mount}
		}
	}
	return out
}

// fold lowercases s and strips the diacritics a person is unlikely to type,
// so `tari` finds `Țări` the way the Rust build's search does.
pub fn fold(s string) string {
	mut out := []rune{cap: s.len}
	for r in s.runes() {
		out << fold_rune(r)
	}
	return out.string()
}

fn fold_rune(r rune) rune {
	low := if r >= `A` && r <= `Z` { r + 32 } else { r }
	return match low {
		`à`, `á`, `â`, `ã`, `ä`, `å`, `ā`, `ă`, `ą`, `À`, `Á`, `Â`, `Ã`, `Ä`, `Å`,
		`Ā`, `Ă`, `Ą` {
			`a`
		}
		`ç`, `ć`, `č`, `Ç`, `Ć`, `Č` { `c` }
		`è`, `é`, `ê`, `ë`, `ē`, `ĕ`, `ė`, `ę`, `ě`, `È`, `É`, `Ê`, `Ë`, `Ē`, `Ĕ`,
		`Ė`, `Ę`, `Ě` {
			`e`
		}
		`ì`, `í`, `î`, `ï`, `ī`, `ĭ`, `į`, `Ì`, `Í`, `Î`, `Ï`, `Ī`, `Ĭ`, `Į` { `i` }
		`ñ`, `ń`, `ň`, `Ñ`, `Ń`, `Ň` { `n` }
		`ò`, `ó`, `ô`, `õ`, `ö`, `ø`, `ō`, `ŏ`, `ő`, `Ò`, `Ó`, `Ô`, `Õ`, `Ö`, `Ø`,
		`Ō`, `Ŏ`, `Ő` {
			`o`
		}
		`ù`, `ú`, `û`, `ü`, `ū`, `ŭ`, `ů`, `ű`, `ų`, `Ù`, `Ú`, `Û`, `Ü`, `Ū`, `Ŭ`,
		`Ů`, `Ű`, `Ų` {
			`u`
		}
		`ý`, `ÿ`, `Ý` { `y` }
		`ș`, `ş`, `š`, `Ș`, `Ş`, `Š` { `s` }
		`ț`, `ţ`, `ť`, `Ț`, `Ţ`, `Ť` { `t` }
		`ź`, `ż`, `ž`, `Ź`, `Ż`, `Ž` { `z` }
		`ŕ`, `ř`, `Ŕ`, `Ř` { `r` }
		`ĺ`, `ľ`, `Ĺ`, `Ľ` { `l` }
		`đ`, `ð`, `Đ`, `Ð` { `d` }
		`ß` { `s` }
		`æ`, `Æ` { `e` }
		`œ`, `Œ` { `e` }
		else { low }
	}
}

// search_names walks root breadth-first collecting entries whose folded name
// contains the folded query. The walk is bounded on both results and visited
// entries so a search typed at / cannot run away.
pub fn search_names(root string, query string, show_hidden bool, limit int) []Entry {
	q := fold(query)
	if q == '' {
		return []
	}
	mut results := []Entry{}
	mut queue := [root]
	mut visited := 0
	for queue.len > 0 && results.len < limit && visited < 200000 {
		dir := queue[0]
		queue.delete(0)
		entries := list_dir(dir, show_hidden) or { continue }
		visited += entries.len
		for e in entries {
			if fold(e.name).contains(q) {
				results << e
				if results.len >= limit {
					break
				}
			}
			if e.is_dir && !e.is_link {
				queue << e.path
			}
		}
	}
	return results
}
