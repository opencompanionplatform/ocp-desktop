extends SceneTree
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Worker = preload("res://scripts/runtime_v3/services/preview_image_worker.gd")
func _initialize() -> void:
	call_deferred("_run")

func _wait_for_result(adapter: Node, worker: RefCounted) -> bool:
	var deadline := Time.get_ticks_msec() + 3000
	while worker.busy() and Time.get_ticks_msec() < deadline:
		adapter._poll_preview_image_worker()
		await process_frame
	return not worker.busy()

func _run() -> void:
	var adapter := Adapter.new()
	root.add_child(adapter)
	var worker := Worker.new()
	if not worker.start():
		adapter.free()
		quit(1)
		return
	adapter.preview_image_worker = worker
	adapter.preview_owner = "characters"
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.qa"
	adapter.preview_state["version"] = "1.0.0"
	adapter.preview_state["selectedAnimation"] = "idle"
	adapter.preview_state["status"] = "playing"
	adapter.preview_state["isPlaying"] = true
	adapter.preview_state["loop"] = true
	var image := Image.create(160, 240, false, Image.FORMAT_RGBA8)
	image.fill(Color.TRANSPARENT)
	image.fill_rect(Rect2i(28, 12, 104, 216), Color.RED)
	var first := Marshalls.raw_to_base64(image.save_png_to_buffer())
	image.fill_rect(Rect2i(28, 12, 104, 216), Color.BLUE)
	var second := Marshalls.raw_to_base64(image.save_png_to_buffer())
	adapter.preview_active_payload = {"animation": "idle", "encoded_frames": [first, second], "frame_width": 160, "frame_height": 240, "source_frame_width": 160, "source_frame_height": 240, "source_crop_width": 160, "source_crop_height": 240, "runtime_union_alpha": {"x": 28, "y": 12, "width": 104, "height": 216}, "fps": 8.0}
	adapter.preview_animation_cache["idle"] = adapter.preview_active_payload.duplicate(true)
	var initial_payload: Dictionary = adapter.preview_active_payload.duplicate(true)
	var expected_first: Dictionary = adapter._compose_preview_frame(first, 0)
	var initial_started := Time.get_ticks_usec()
	adapter._activate_preview_payload("idle", initial_payload, true, "test", 0)
	var initial_ms := (Time.get_ticks_usec()-initial_started)/1000.0
	var initial_deferred: bool = worker.busy() and adapter.preview_state["status"] == "loading" and not adapter.preview_state["isPlaying"] and adapter.preview_state["framePngBase64"] == ""
	var initial_done := await _wait_for_result(adapter, worker)
	var initial_parity: bool = initial_done and adapter.preview_state["status"] == "playing" and adapter.preview_state["isPlaying"] and adapter.preview_state["framePngBase64"] == expected_first["encoded"] and adapter.preview_last_frame_index == 0
	print("[PreviewInitialFrameRegression] deferred=%s parity=%s owner_ms=%.3f" % [initial_deferred,initial_parity,initial_ms])
	var old_frame: String = adapter.preview_state["framePngBase64"]
	adapter.preview_elapsed = 0.15
	var expected: Dictionary = adapter._compose_preview_frame(second, 1)
	var started := Time.get_ticks_usec()
	adapter._refresh_preview_frame(false)
	var submit_ms := (Time.get_ticks_usec()-started)/1000.0
	var deferred: bool = worker.busy() and adapter.preview_state["framePngBase64"] == old_frame
	var bounded: bool = not worker.submit({})
	var completed := await _wait_for_result(adapter, worker)
	var parity: bool = adapter.preview_state["framePngBase64"] == expected["encoded"] and adapter.preview_state["frameWidth"] == expected["width"] and adapter.preview_state["frameHeight"] == expected["height"] and adapter.preview_last_frame_index == 1
	# A forced selection must invalidate a previously in-flight result.
	adapter.preview_elapsed = 0.0
	adapter._refresh_preview_frame(false)
	adapter.preview_elapsed = 0.15
	adapter._refresh_preview_frame(true)
	var forced_frame: String = adapter.preview_state["framePngBase64"]
	var forced_done := await _wait_for_result(adapter, worker)
	var force_fenced: bool = adapter.preview_state["framePngBase64"] == forced_frame and adapter.preview_last_frame_index == 1
	# Close while work is pending, then poll: never revive media.
	adapter.preview_elapsed = 0.0
	adapter._refresh_preview_frame(false)
	adapter._close_preview()
	var close_done := await _wait_for_result(adapter, worker)
	var closed: bool = adapter.preview_state["framePngBase64"] == "" and adapter.preview_state["status"] == "idle"
	# A first-frame completion must not reopen a closed lease.
	adapter.preview_state["packageId"] = "character.qa"
	adapter.preview_state["version"] = "1.0.0"
	adapter._activate_preview_payload("idle", initial_payload, false, "test-close", 0)
	var initial_close_queued: bool = worker.busy() and adapter.preview_state["status"] == "loading"
	adapter._close_preview()
	var initial_close_done := await _wait_for_result(adapter, worker)
	var initial_close_ok: bool = initial_close_queued and initial_close_done and adapter.preview_state["status"] == "idle" and adapter.preview_state["framePngBase64"] == "" and adapter.preview_initial_frame_token == -1
	print("[PreviewInitialFrameClose] ok=%s" % initial_close_ok)
	adapter._stop_preview_image_worker()
	var joined: bool = adapter.preview_image_worker == null
	print("[PreviewImageWorkerRegression] deferred=%s bounded=%s completed=%s parity=%s forced=%s close=%s joined=%s submit_ms=%.3f" % [deferred,bounded,completed,parity,forced_done and force_fenced,close_done and closed,joined,submit_ms])
	adapter.free()
	quit(0 if initial_close_ok and initial_deferred and initial_parity and deferred and bounded and completed and parity and forced_done and force_fenced and close_done and closed and joined else 1)
