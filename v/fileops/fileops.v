// fileops: real file operations. Copy, move, rename, new folder, delete to
// the freedesktop trash, permanent delete, and opening a file with the
// desktop's default application.
//
// Nothing here ever builds a command line. The one external program, the
// opener, is spawned with an argument array, so a file named
// `$(rm -rf x).txt` is an argument, never a shell string.
module fileops

import os
import time

pub enum Conflict {
	fail
	replace
	keep_both
}

// split_name splits "report.txt" into ("report", ".txt") and ".bashrc" into
// (".bashrc", ""): a leading dot is part of the name, not an extension.
pub fn split_name(name string) (string, string) {
	idx := name.last_index('.') or { return name, '' }
	if idx <= 0 {
		return name, ''
	}
	return name[..idx], name[idx..]
}

// unique_path returns a path in dir for name that does not exist yet,
// numbering later copies the way Explorer does: "name (2).ext".
pub fn unique_path(dir string, name string) string {
	candidate := os.join_path(dir, name)
	if !os.exists(candidate) {
		return candidate
	}
	base, ext := split_name(name)
	for i in 2 .. 10000 {
		p := os.join_path(dir, '${base} (${i})${ext}')
		if !os.exists(p) {
			return p
		}
	}
	return os.join_path(dir, '${base} (${time.now().unix()})${ext}')
}

fn resolve_target(src string, dst_dir string, on_conflict Conflict) !string {
	name := os.base(src)
	target := os.join_path(dst_dir, name)
	if !os.exists(target) {
		return target
	}
	match on_conflict {
		.fail {
			return error('${name} already exists in ${dst_dir}')
		}
		.replace {
			delete_entry(target)!
			return target
		}
		.keep_both {
			return unique_path(dst_dir, name)
		}
	}
}

// copy_entry copies a file or a whole folder tree into dst_dir and returns
// the path it landed at.
pub fn copy_entry(src string, dst_dir string, on_conflict Conflict) !string {
	if !os.exists(src) {
		return error('${src} does not exist')
	}
	target := resolve_target(src, dst_dir, on_conflict)!
	copy_tree(src, target)!
	return target
}

fn copy_tree(src string, target string) ! {
	st := os.lstat(src)!
	match st.get_filetype() {
		.directory {
			os.mkdir_all(target)!
			for name in os.ls(src)! {
				copy_tree(os.join_path(src, name), os.join_path(target, name))!
			}
		}
		.symbolic_link {
			link := os.readlink(src)!
			os.symlink(link, target)!
		}
		else {
			os.cp(src, target)!
		}
	}
}

// move_entry moves a file or folder into dst_dir. A rename is tried first;
// when the destination is on another device the tree is copied and the
// source removed, and only then is the move reported done.
pub fn move_entry(src string, dst_dir string, on_conflict Conflict) !string {
	if !os.exists(src) {
		return error('${src} does not exist')
	}
	if os.abs_path(src) == os.abs_path(os.join_path(dst_dir, os.base(src))) {
		return os.abs_path(src)
	}
	target := resolve_target(src, dst_dir, on_conflict)!
	mut renamed := true
	os.rename(src, target) or { renamed = false }
	if renamed {
		return target
	}
	copy_tree(src, target) or {
		delete_entry(target) or {}
		return err
	}
	delete_entry(src)!
	return target
}

// rename_entry renames path in place. The new name must be a name, not a
// path: no separators, not empty, not . or ...
pub fn rename_entry(path string, new_name string) !string {
	name := new_name.trim_space()
	if name == '' || name == '.' || name == '..' || name.contains('/') || name.contains('\\') {
		return error('"${new_name}" is not a valid name')
	}
	target := os.join_path(os.dir(path), name)
	if target == path {
		return path
	}
	if os.exists(target) {
		return error('${name} already exists')
	}
	os.mv(path, target)!
	return target
}

// new_folder creates "New Folder", or the next numbered variant, in dir.
pub fn new_folder(dir string) !string {
	target := unique_path(dir, 'New Folder')
	os.mkdir(target)!
	return target
}

// create_folder creates a folder with a caller-chosen name in dir. The name
// gets the same validation as a rename: a name, not a path.
pub fn create_folder(dir string, new_name string) !string {
	name := new_name.trim_space()
	if name == '' || name == '.' || name == '..' || name.contains('/') || name.contains('\\') {
		return error('"${new_name}" is not a valid name')
	}
	target := os.join_path(dir, name)
	if os.exists(target) {
		return error('${name} already exists')
	}
	os.mkdir(target)!
	return target
}

// delete_entry removes a file, a symlink, or a whole folder tree. Symlinks
// are unlinked, never followed.
pub fn delete_entry(path string) ! {
	st := os.lstat(path)!
	if st.get_filetype() == .directory {
		for name in os.ls(path)! {
			delete_entry(os.join_path(path, name))!
		}
		os.rmdir(path)!
	} else {
		os.rm(path)!
	}
}

// trash_dir returns (files dir, info dir) for the freedesktop trash of the
// current user, creating both.
pub fn trash_dirs() !(string, string) {
	data_home := os.getenv('XDG_DATA_HOME')
	base := if data_home != '' { data_home } else { os.join_path(os.home_dir(), '.local', 'share') }
	files := os.join_path(base, 'Trash', 'files')
	info := os.join_path(base, 'Trash', 'info')
	os.mkdir_all(files)!
	os.mkdir_all(info)!
	return files, info
}

// trash_entry moves path into the trash and writes its .trashinfo record
// first, so a failed move never leaves a record pointing at nothing and a
// completed one always has the record a restore needs: the original path
// (percent-encoded, per the spec) and the deletion date.
pub fn trash_entry(path string) !string {
	abs := os.abs_path(path)
	if !os.exists(abs) {
		return error('${path} does not exist')
	}
	files_dir, info_dir := trash_dirs()!
	mut target := os.join_path(files_dir, os.base(abs))
	if os.exists(target) || os.exists(os.join_path(info_dir, os.base(abs) + '.trashinfo')) {
		target = unique_path(files_dir, os.base(abs))
	}
	info_path := os.join_path(info_dir, os.base(target) + '.trashinfo')
	now := time.now()
	stamp := '${now.year:04d}-${now.month:02d}-${now.day:02d}T${now.hour:02d}:${now.minute:02d}:${now.second:02d}'
	record := '[Trash Info]\nPath=${percent_encode(abs)}\nDeletionDate=${stamp}\n'
	os.write_file(info_path, record)!
	os.mv(abs, target) or {
		os.rm(info_path) or {}
		// Cross-device: the trash lives on the home volume. Copy then delete.
		copy_tree(abs, target) or {
			os.rm(info_path) or {}
			return err
		}
		delete_entry(abs)!
		return target
	}
	return target
}

// percent_encode encodes a path for a .trashinfo file: unreserved characters
// and the path separator stay, everything else becomes %XX of its UTF-8
// bytes.
pub fn percent_encode(s string) string {
	mut out := []u8{cap: s.len}
	for b in s.bytes() {
		if (b >= `a` && b <= `z`) || (b >= `A` && b <= `Z`) || (b >= `0` && b <= `9`)
			|| b in [`-`, `_`, `.`, `~`, `/`] {
			out << b
		} else {
			out << `%`
			out << hex_digit(b >> 4)
			out << hex_digit(b & 0xf)
		}
	}
	return out.bytestr()
}

fn hex_digit(n u8) u8 {
	return if n < 10 { `0` + n } else { `a` + n - 10 }
}

// open_default hands a file or folder to the desktop's default application
// through xdg-open, spawned directly with an argument array. The child is
// not waited on.
pub fn open_default(path string) ! {
	opener := os.find_abs_path_of_executable('xdg-open')!
	mut p := os.new_process(opener)
	p.set_args([path])
	p.run()
}
