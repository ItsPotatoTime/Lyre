module fileops

import os

fn scratch(name string) string {
	root := os.join_path(os.temp_dir(), name)
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	return root
}

fn test_split_name() {
	base, ext := split_name('report.txt')
	assert base == 'report' && ext == '.txt'
	b2, e2 := split_name('.bashrc')
	assert b2 == '.bashrc' && e2 == ''
	b3, e3 := split_name('archive.tar.gz')
	assert b3 == 'archive.tar' && e3 == '.gz'
	b4, e4 := split_name('noext')
	assert b4 == 'noext' && e4 == ''
}

fn test_unique_path() {
	root := scratch('lyre_fileops_unique')
	defer {
		os.rmdir_all(root) or {}
	}
	assert unique_path(root, 'a.txt') == os.join_path(root, 'a.txt')
	os.write_file(os.join_path(root, 'a.txt'), 'x') or { panic(err) }
	assert unique_path(root, 'a.txt') == os.join_path(root, 'a (2).txt')
	os.write_file(os.join_path(root, 'a (2).txt'), 'x') or { panic(err) }
	assert unique_path(root, 'a.txt') == os.join_path(root, 'a (3).txt')
}

fn test_copy_move_rename() {
	root := scratch('lyre_fileops_ops')
	defer {
		os.rmdir_all(root) or {}
	}
	src_dir := os.join_path(root, 'src')
	dst_dir := os.join_path(root, 'dst')
	os.mkdir_all(os.join_path(src_dir, 'tree', 'leaf')) or { panic(err) }
	os.mkdir_all(dst_dir) or { panic(err) }
	os.write_file(os.join_path(src_dir, 'tree', 'leaf', 'f.txt'), 'hello') or { panic(err) }
	os.write_file(os.join_path(src_dir, 'plain.txt'), 'p') or { panic(err) }

	// Copy a tree.
	landed := copy_entry(os.join_path(src_dir, 'tree'), dst_dir, .fail) or { panic(err) }
	assert os.read_file(os.join_path(landed, 'leaf', 'f.txt')) or { panic(err) } == 'hello'

	// Conflict with .fail errors; with .keep_both it numbers the copy.
	mut conflicted := false
	copy_entry(os.join_path(src_dir, 'tree'), dst_dir, .fail) or {
		assert err.msg().contains('already exists')
		conflicted = true
	}
	assert conflicted, 'expected a conflict error'

	second := copy_entry(os.join_path(src_dir, 'tree'), dst_dir, .keep_both) or { panic(err) }
	assert os.base(second) == 'tree (2)'

	// Move a file.
	moved := move_entry(os.join_path(src_dir, 'plain.txt'), dst_dir, .fail) or { panic(err) }
	assert os.exists(moved)
	assert !os.exists(os.join_path(src_dir, 'plain.txt'))

	// Rename in place, and reject names that are paths.
	renamed := rename_entry(moved, 'renamed.txt') or { panic(err) }
	assert os.base(renamed) == 'renamed.txt'
	mut rejected := false
	rename_entry(renamed, 'a/b') or {
		assert err.msg().contains('not a valid name')
		rejected = true
	}
	assert rejected, 'expected an invalid name error'
}

fn test_new_folder_and_delete() {
	root := scratch('lyre_fileops_newfolder')
	defer {
		os.rmdir_all(root) or {}
	}
	first := new_folder(root) or { panic(err) }
	assert os.base(first) == 'New Folder'
	second := new_folder(root) or { panic(err) }
	assert os.base(second) == 'New Folder (2)'
	os.write_file(os.join_path(second, 'x.txt'), 'x') or { panic(err) }
	delete_entry(second) or { panic(err) }
	assert !os.exists(second)
}

fn test_percent_encode() {
	assert percent_encode('/home/user/a b.txt') == '/home/user/a%20b.txt'
	assert percent_encode('/tmp/100%.txt') == '/tmp/100%25.txt'
	assert percent_encode('/plain/path.txt') == '/plain/path.txt'
}

fn test_trash_entry() {
	root := scratch('lyre_fileops_trash')
	defer {
		os.rmdir_all(root) or {}
	}
	victim := os.join_path(root, 'gone.txt')
	os.write_file(victim, 'bye') or { panic(err) }
	landed := trash_entry(victim) or { panic(err) }
	assert !os.exists(victim)
	assert os.exists(landed)
	files_dir, info_dir := trash_dirs() or { panic(err) }
	assert os.dir(landed) == files_dir
	info := os.join_path(info_dir, os.base(landed) + '.trashinfo')
	record := os.read_file(info) or { panic(err) }
	assert record.contains('[Trash Info]')
	assert record.contains('Path=${percent_encode(victim)}')
	assert record.contains('DeletionDate=')
	// Clean the shared trash back up.
	os.rm(landed) or {}
	os.rm(info) or {}
}
