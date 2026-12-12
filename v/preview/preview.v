// preview: what the preview pane can say about one entry. Type labels and
// details from metadata, image detection by extension, and a bounded text
// preview.
//
// The text preview is written against a specific failure: reading a file to
// show its first lines must never open a FIFO, a device, or a socket, because
// opening one can block the window forever, and must never read a whole file
// of any size into memory. So the type is checked with lstat before anything
// is opened, only regular files pass, and at most max_bytes are read.
module preview

import os

pub struct Details {
pub:
	type_label string
	is_dir     bool
	is_link    bool
	size       i64
	modified   i64
	mode       u32    // permission bits
	link_to    string // symlink target, '' when not a link
}

pub fn describe(path string) ?Details {
	st := os.lstat(path) or { return none }
	ft := st.get_filetype()
	is_dir := ft == .directory
	return Details{
		type_label: type_label(path, is_dir)
		is_dir:     is_dir
		is_link:    ft == .symbolic_link
		size:       i64(st.size)
		modified:   st.mtime
		mode:       st.mode & 0o777
		link_to:    if ft == .symbolic_link { os.readlink(path) or { '' } } else { '' }
	}
}

pub fn extension_of(name string) string {
	idx := name.last_index('.') or { return '' }
	if idx <= 0 {
		return ''
	}
	return name[idx + 1..].to_lower()
}

const image_exts = ['png', 'jpg', 'jpeg', 'gif', 'bmp', 'webp', 'svg', 'ico', 'avif']

const text_exts = ['txt', 'md', 'markdown', 'rst', 'log', 'v', 'rs', 'c', 'h', 'cpp', 'hpp', 'py',
	'js', 'ts', 'tsx', 'jsx', 'json', 'toml', 'yaml', 'yml', 'xml', 'html', 'css', 'sh', 'bash',
	'zsh', 'ini', 'cfg', 'conf', 'csv', 'go', 'java', 'rb', 'pl', 'lua', 'sql', 'diff', 'patch',
	'gitignore', 'env', 'lock']

pub fn is_image(path string) bool {
	return extension_of(os.base(path)) in image_exts
}

pub fn is_text_candidate(path string) bool {
	ext := extension_of(os.base(path))
	if ext in text_exts {
		return true
	}
	// Extensionless files are text often enough (README, Makefile, LICENSE)
	// that the preview should try, guarded by text_preview's own checks.
	return ext == ''
}

pub fn type_label(path string, is_dir bool) string {
	if is_dir {
		return 'Folder'
	}
	ext := extension_of(os.base(path))
	return match ext {
		'png', 'jpg', 'jpeg', 'gif', 'bmp', 'webp', 'svg', 'ico', 'avif' { 'Image' }
		'mp3', 'flac', 'wav', 'ogg', 'm4a', 'opus' { 'Audio' }
		'mp4', 'mkv', 'webm', 'mov', 'avi' { 'Video' }
		'zip', 'tar', 'gz', 'xz', 'zst', '7z', 'rar', 'bz2' { 'Archive' }
		'pdf' { 'PDF document' }
		'txt', 'md', 'markdown', 'rst', 'log' { 'Text' }
		'v', 'rs', 'c', 'h', 'cpp', 'hpp', 'py', 'js', 'ts', 'tsx', 'jsx', 'go', 'java',
		'rb', 'sh' {
			'Source code'
		}
		'json', 'toml', 'yaml', 'yml', 'xml', 'ini', 'cfg', 'conf', 'csv' { 'Data' }
		'' { 'File' }
		else { '${ext.to_upper()} file' }
	}
}

// text_preview returns up to max_lines lines from the start of a regular
// text file, or '' when the file is not one this should show: not regular
// (FIFO, device, socket, directory), unreadable, or binary (a NUL byte in
// the part read). At most max_bytes are ever read.
pub fn text_preview(path string, max_bytes int, max_lines int) string {
	st := os.lstat(path) or { return '' }
	if st.get_filetype() != .regular {
		return ''
	}
	mut f := os.open(path) or { return '' }
	defer {
		f.close()
	}
	buf := f.read_bytes(max_bytes)
	if buf.len == 0 || buf.contains(u8(0)) {
		return ''
	}
	text := buf.bytestr()
	lines := text.split('\n')
	keep := if lines.len < max_lines { lines.len } else { max_lines }
	return lines[..keep].join('\n')
}
