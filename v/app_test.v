module main

import os
import opal
import opal.core.mock
import opal.geom
import opal.layout
import opal.platform

// A headless smoke test: the real view tree on Opal's mock backend, the way
// Opal's own suite drives its views. It proves the window builds, lays out
// and paints a frame, and that keyboard input flows through the root
// handler without panicking.
fn test_app_renders_and_handles_keys() {
	root := os.join_path(os.temp_dir(), 'lyre_app_test')
	os.rmdir_all(root) or {}
	os.mkdir_all(os.join_path(root, 'folder')) or { panic(err) }
	defer {
		os.rmdir_all(root) or {}
	}
	os.write_file(os.join_path(root, 'notes.txt'), 'hello\n') or { panic(err) }
	os.write_file(os.join_path(root, 'photo.png'), 'not really a png') or { panic(err) }

	gpu := &mock.Renderer{}
	mut running := opal.launch(
		title:   'Lyre test'
		size:    geom.Size{1120, 720}
		root:    Lyre{
			start: root
		}
		backend: opal.Backend{
			platform: &mock.Platform{}
			renderer: gpu
			text:     &mock.TextSystem{}
			layout:   layout.new_engine()
		}
	) or { panic(err) }
	drawn := running.pump(10)
	assert drawn > 0
	assert gpu.frames > 0
	assert gpu.quads.len > 0

	// Click a row first: it selects the row and gives the window a focus
	// target, the same way a person's first click would.
	running.dispatch(platform.Event(platform.MouseDown{
		position:    geom.Point{500, 200}
		button:      .left
		click_count: 1
	}))
	running.dispatch(platform.Event(platform.MouseUp{
		position: geom.Point{500, 200}
		button:   .left
	}))
	running.pump(10)

	// Focus movement and selection through the root key handler.
	running.dispatch(platform.Event(platform.KeyDown{
		key: 'down'
	}))
	running.pump(10)
	running.dispatch(platform.Event(platform.KeyDown{
		key: 'space'
	}))
	running.pump(10)
	// Opening the focused entry (the folder sorts first) must not panic and
	// must redraw with the folder's contents; where it lands is covered by
	// the fsmodel navigation tests.
	frames_before := gpu.frames
	running.dispatch(platform.Event(platform.KeyDown{
		key: 'enter'
	}))
	running.pump(10)
	assert gpu.frames > frames_before
}
