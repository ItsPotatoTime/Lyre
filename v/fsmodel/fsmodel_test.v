module fsmodel

import os

fn test_human_size() {
	assert human_size(0) == '0 B'
	assert human_size(512) == '512 B'
	assert human_size(1024) == '1.0 KB'
	assert human_size(1536) == '1.5 KB'
	assert human_size(1048576) == '1.0 MB'
	assert human_size(5 * 1024 * 1024 * 1024) == '5.0 GB'
}

fn test_parent_of() {
	assert parent_of('/a/b/c') == '/a/b'
	assert parent_of('/a') == '/'
	assert parent_of('/') == '/'
	assert parent_of('/a/b/') == '/a'
}

fn test_fold() {
	assert fold('Țări') == 'tari'
	assert fold('CAFÉ') == 'cafe'
	assert fold('Report.TXT') == 'report.txt'
	assert fold('') == ''
}

fn test_nav() {
	mut n := Nav{
		current: '/a'
	}
	n.go('/a/b')
	assert n.current == '/a/b'
	assert n.can_back()
	assert !n.can_forward()
	n.go('/a/b/c')
	assert n.go_back()
	assert n.current == '/a/b'
	assert n.can_forward()
	assert n.go_forward()
	assert n.current == '/a/b/c'
	n.go('/elsewhere')
	assert !n.can_forward()
	assert n.go_back()
	assert n.current == '/a/b/c'
	mut fresh := Nav{}
	assert !fresh.go_back()
}

fn test_list_and_sort() {
	root := os.join_path(os.temp_dir(), 'lyre_fsmodel_test')
	os.rmdir_all(root) or {}
	os.mkdir_all(root) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	os.mkdir(os.join_path(root, 'zdir')) or { panic(err) }
	os.write_file(os.join_path(root, 'b.txt'), 'bb') or { panic(err) }
	os.write_file(os.join_path(root, 'A.txt'), 'a') or { panic(err) }
	os.write_file(os.join_path(root, '.hidden'), 'h') or { panic(err) }

	visible := list_dir(root, false) or { panic(err) }
	assert visible.len == 3
	all := list_dir(root, true) or { panic(err) }
	assert all.len == 4

	mut sorted := list_dir(root, false) or { panic(err) }
	sort_entries(mut sorted, .name, true)
	// Folders lead; then case-insensitive name order.
	assert sorted[0].name == 'zdir'
	assert sorted[1].name == 'A.txt'
	assert sorted[2].name == 'b.txt'

	sort_entries(mut sorted, .size, false)
	assert sorted[0].is_dir
	assert sorted[1].name == 'b.txt' // 2 bytes beats 1, descending
}

fn test_search_names() {
	root := os.join_path(os.temp_dir(), 'lyre_fsmodel_search')
	os.rmdir_all(root) or {}
	os.mkdir_all(os.join_path(root, 'sub', 'deep')) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	os.write_file(os.join_path(root, 'Țări.txt'), 'x') or { panic(err) }
	os.write_file(os.join_path(root, 'sub', 'target.md'), 'x') or { panic(err) }
	os.write_file(os.join_path(root, 'sub', 'deep', 'other.txt'), 'x') or { panic(err) }

	hits := search_names(root, 'tari', false, 100)
	assert hits.len == 1
	assert hits[0].name == 'Țări.txt'
	deep := search_names(root, 'target', false, 100)
	assert deep.len == 1
	assert deep[0].path.ends_with('target.md')
	assert search_names(root, 'zzz', false, 100).len == 0
}

fn test_strip_ext() {
	assert strip_ext('notes.txt') == 'notes'
	assert strip_ext('archive.tar.gz') == 'archive.tar'
	assert strip_ext('README') == 'README'
	assert strip_ext('.gitignore') == '.gitignore'
	assert strip_ext('a.') == 'a'
}
