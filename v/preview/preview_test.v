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

fn test_image_size_reads_headers() {
	root := os.join_path(os.temp_dir(), 'lyre_preview_imgsize')
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	// A PNG signature plus an IHDR carrying 880x560.
	mut png := []u8{len: 33}
	png[0] = 0x89
	png[1] = `P`
	png[2] = `N`
	png[3] = `G`
	png[18] = 0x03
	png[19] = 0x70 // width 880, big-endian at offset 16
	png[22] = 0x02
	png[23] = 0x30 // height 560, big-endian at offset 20
	p := os.join_path(root, 'a.png')
	os.write_bytes(p, png) or { panic(err) }
	w, h := image_size(p) or { panic('png size not read') }
	assert w == 880
	assert h == 560
	// A GIF header carrying 24x18, little-endian.
	g := os.join_path(root, 'b.gif')
	os.write_bytes(g, [u8(`G`), `I`, `F`, `8`, `9`, `a`, 24, 0, 18, 0]) or { panic(err) }
	gw, gh := image_size(g) or { panic('gif size not read') }
	assert gw == 24
	assert gh == 18
	// Not an image, a missing file, and a directory all give none.
	t := os.join_path(root, 'c.txt')
	os.write_file(t, 'plain text') or { panic(err) }
	assert image_size(t) == none
	assert image_size(os.join_path(root, 'nope.png')) == none
	assert image_size(root) == none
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
