module preview

import os

fn C.mkfifo(path &char, mode u32) int

fn test_type_labels() {
	assert type_label('/x/photo.PNG', false) == 'Image'
	assert type_label('/x/notes.md', false) == 'Text'
	assert type_label('/x/main.v', false) == 'Source code'
	assert type_label('/x/anything', true) == 'Folder'
	assert type_label('/x/mystery.qqq', false) == 'QQQ file'
	assert is_image('/x/a.webp')
	assert !is_image('/x/a.txt')
	assert is_text_candidate('/x/Makefile')
	assert is_text_candidate('/x/data.json')
	assert !is_text_candidate('/x/photo.png')
}

fn test_text_preview_reads_text() {
	root := os.join_path(os.temp_dir(), 'lyre_preview_test')
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	p := os.join_path(root, 'lines.txt')
	os.write_file(p, 'one\ntwo\nthree\nfour\n') or { panic(err) }
	assert text_preview(p, 8192, 2) == 'one\ntwo'
	assert text_preview(p, 8192, 10).contains('three')
	d := describe(p) or { panic('describe failed') }
	assert d.type_label == 'Text'
	assert !d.is_dir
}

fn test_text_preview_rejects_binary_and_missing() {
	root := os.join_path(os.temp_dir(), 'lyre_preview_test2')
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	p := os.join_path(root, 'bin.dat')
	os.write_bytes(p, [u8(1), 0, 2, 3]) or { panic(err) }
	assert text_preview(p, 8192, 10) == ''
	assert text_preview(os.join_path(root, 'nope.txt'), 8192, 10) == ''
	// A directory is not a previewable regular file.
	assert text_preview(root, 8192, 10) == ''
}

fn test_text_preview_never_opens_a_fifo() {
	root := os.join_path(os.temp_dir(), 'lyre_preview_fifo')
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	fifo := os.join_path(root, 'pipe')
	// mkfifo through the C library: opening this for reading would block
	// until a writer appears, which is exactly what the guard prevents.
	res := C.mkfifo(&char(fifo.str), 0o600)
	assert res == 0
	// If the guard failed this call would hang the whole test run.
	assert text_preview(fifo, 8192, 10) == ''
}
