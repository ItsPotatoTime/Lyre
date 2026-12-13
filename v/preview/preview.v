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

fn be16(b []u8, off int) int {
	return (int(b[off]) << 8) | int(b[off + 1])
}

fn be32(b []u8, off int) int {
	return (int(b[off]) << 24) | (int(b[off + 1]) << 16) | (int(b[off + 2]) << 8) | int(b[off + 3])
}

fn le16(b []u8, off int) int {
	return int(b[off]) | (int(b[off + 1]) << 8)
}

fn le32(b []u8, off int) int {
	return int(b[off]) | (int(b[off + 1]) << 8) | (int(b[off + 2]) << 16) | (int(b[off + 3]) << 24)
}

// image_size returns an image file's pixel dimensions from its header, or
// none when the format is not one this reads, the dimensions are not in
// the part read, or the file is not a regular file. It exists so the
// preview pane can fit an image inside its band at the right aspect
// instead of stretching it to fill. The guards mirror text_preview's: the
// type is checked with lstat before anything is opened, only regular
// files pass, and at most 64 KB are read (a JPEG's frame header can sit
// behind comment and application segments, but not far).
pub fn image_size(path string) ?(int, int) {
	st := os.lstat(path) or { return none }
	if st.get_filetype() != .regular {
		return none
	}
	mut f := os.open(path) or { return none }
	defer {
		f.close()
	}
	buf := f.read_bytes(65536)
	if buf.len >= 24 && buf[0] == 0x89 && buf[1] == `P` && buf[2] == `N` && buf[3] == `G` {
		w, h := be32(buf, 16), be32(buf, 20)
		if w > 0 && h > 0 {
			return w, h
		}
		return none
	}
	if buf.len >= 10 && buf[0] == `G` && buf[1] == `I` && buf[2] == `F` && buf[3] == `8` {
		w, h := le16(buf, 6), le16(buf, 8)
		if w > 0 && h > 0 {
			return w, h
		}
		return none
	}
	if buf.len >= 26 && buf[0] == `B` && buf[1] == `M` {
		w := le32(buf, 18)
		mut h := le32(buf, 22)
		if h < 0 {
			h = -h // a negative BMP height is a top-down bitmap
		}
		if w > 0 && h > 0 {
			return w, h
		}
		return none
	}
	if buf.len >= 30 && buf[0] == `R` && buf[1] == `I` && buf[2] == `F` && buf[3] == `F`
		&& buf[8] == `W` && buf[9] == `E` && buf[10] == `B` && buf[11] == `P`
		&& buf[12] == `V` && buf[13] == `P` && buf[14] == `8` && buf[15] == `X` {
		// The VP8X header stores the canvas size minus one, in 24 bits.
		w := (int(buf[24]) | (int(buf[25]) << 8) | (int(buf[26]) << 16)) + 1
		h := (int(buf[27]) | (int(buf[28]) << 8) | (int(buf[29]) << 16)) + 1
		return w, h
	}
	if buf.len >= 4 && buf[0] == 0xFF && buf[1] == 0xD8 {
		// JPEG: walk the segments to a start-of-frame marker, which
		// carries the frame's height and width.
		mut p := 2
		for p + 9 < buf.len {
			if buf[p] != 0xFF {
				return none
			}
			marker := buf[p + 1]
			if marker in [u8(0xC0), 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD,
				0xCE, 0xCF] {
				h, w := be16(buf, p + 5), be16(buf, p + 7)
				if w > 0 && h > 0 {
					return w, h
				}
				return none
			}
			if marker == 0x01 || (marker >= 0xD0 && marker <= 0xD9) {
				p += 2 // these markers carry no length field
			} else {
				p += 2 + be16(buf, p + 2)
			}
		}
		return none
	}
	return none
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
