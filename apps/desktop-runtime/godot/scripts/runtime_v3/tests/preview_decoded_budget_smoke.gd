extends SceneTree

const Service = preload("res://scripts/runtime_v3/services/character_service.gd")
const Budget = preload("res://scripts/runtime_v3/services/preview_decode_budget.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", "0")
	var root_path := "user://g4-preview-budget"
	DirAccess.make_dir_recursive_absolute(root_path)
	var image := Image.create_empty(128, 128, false, Image.FORMAT_RGBA8)
	image.fill(Color(0.3, 0.4, 0.5, 1.0))
	var bytes := image.save_png_to_buffer()
	var formats_ok := Budget.dimensions(bytes, "png") == Vector2i(128,128) and Budget.dimensions(image.save_webp_to_buffer(true), "webp") == Vector2i(128,128) and Budget.dimensions(image.save_jpg_to_buffer(), "jpg") == Vector2i(128,128)
	var file := FileAccess.open(root_path.path_join("sheet.png"), FileAccess.WRITE)
	file.store_buffer(bytes)
	file.close()
	var indices: Array = []
	var probe_frames := int(OS.get_environment("OCP_G4_PREVIEW_PROBE_FRAMES"))
	indices.resize(probe_frames if probe_frames in [1,512] else 512)
	indices.fill(0)
	var entry := {"sprites": [{"id": "idle", "path": "sheet.png", "frameSize": [128,128]}], "animations": {"idle": {"sprite": "idle", "frames": indices, "fps": 8, "loop": true}}}
	var prepared := {"ok": true, "package_root": root_path, "entry": entry, "managed": false}
	var info := {"packageId": "character.g4-budget", "version": "1.0.0"}
	var service := Service.new()
	root.add_child(service)
	var before := OS.get_static_memory_usage()
	var peak_before := OS.get_static_memory_peak_usage()
	var result := service.build_preview_animation_payload(info, "idle", prepared)
	var peak_delta := maxi(0, OS.get_static_memory_peak_usage() - maxi(peak_before, before))
	var repeated_ok: bool = bool(result.get("ok", false)) and result.get("encoded_frames", []).size() == indices.size() and int(result.get("decoded_working_estimate_bytes", 0)) > 0
	var frames_equal := false
	if repeated_ok:
		var frames: Array = result["encoded_frames"]
		frames_equal = frames.all(func(frame: Variant) -> bool: return frame == frames[0])
	if probe_frames in [1,512]:
		print("[PreviewProcessProbe] frames=", indices.size(), " encoded=", result.get("encoded_bytes", 0), " estimate=", result.get("decoded_working_estimate_bytes", 0), " ok=", repeated_ok and frames_equal)
		await create_timer(0.3).timeout
		quit(0 if repeated_ok and frames_equal else 1)
		return
	var raw_bytes := 512 * 128 * 128 * 4
	# Modify only the header, not a huge actual allocation. Must fail before decode.
	var oversized := bytes.duplicate()
	oversized[16] = 0
	oversized[17] = 4
	oversized[18] = 0
	oversized[19] = 0
	file = FileAccess.open(root_path.path_join("sheet.png"), FileAccess.WRITE)
	file.store_buffer(oversized)
	file.close()
	var reject := service.build_preview_animation_payload(info, "idle", prepared)
	var rejected := not bool(reject.get("ok", false)) and str(reject.get("error", "")).contains("decoded atlas budget")
	# Frame cap independently of the atlas cap, using a bounded header-only probe.
	var frame_probe := bytes.duplicate()
	frame_probe[18] = 16
	frame_probe[19] = 0
	frame_probe[22] = 16
	frame_probe[23] = 0
	var frame_reject := Budget.check(frame_probe, "png", [4096,4096])
	var frame_rejected := not bool(frame_reject.get("ok", false)) and str(frame_reject.get("error", "")).contains("frame/working")
	# Cancellation callback present => no worker disk cache publication even if opt-in.
	file = FileAccess.open(root_path.path_join("sheet.png"), FileAccess.WRITE)
	file.store_buffer(bytes)
	file.close()
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", "1")
	var small_entry := entry.duplicate(true)
	small_entry["animations"]["idle"]["frames"] = [0,0]
	var small_prepared := prepared.duplicate(true)
	small_prepared["entry"] = small_entry
	var checks := [0]
	var canceled := service.build_preview_animation_payload(info, "idle", small_prepared, func() -> bool:
		checks[0] += 1
		return checks[0] >= 5
	)
	var completed := service.build_preview_animation_payload(info, "idle", small_prepared, func() -> bool: return false)
	var cache_dir := DirAccess.open(Service.PREVIEW_PAYLOAD_CACHE_DIR)
	var cache_empty := cache_dir == null or cache_dir.get_files().is_empty()
	var cancel_ok := bool(canceled.get("canceled", false)) and bool(completed.get("ok", false)) and cache_empty
	# Verify the same input dimensions are admissible regardless of frame count.
	# Release Godot can report zero static allocator statistics; do not treat
	# that as a measured memory improvement.
	var starter_path := OS.get_environment("OCP_EMBEDDED_STARTER_PACKAGE")
	var bible_checked := 0
	var bible_ok := not starter_path.is_empty()
	if bible_ok:
		var archive := ZIPReader.new()
		bible_ok = archive.open(starter_path) == OK
		if bible_ok:
			var bible_entry: Variant = JSON.parse_string(archive.read_file("assets/character.json").get_string_from_utf8())
			if bible_entry is Dictionary:
				for sprite in bible_entry.get("sprites", []):
					var asset := str(sprite.get("path", ""))
					var asset_path := asset if asset.begins_with("assets/") else "assets/".path_join(asset)
					var checked := Budget.check(archive.read_file(asset_path), asset.get_extension().to_lower(), sprite.get("frameSize", []))
					bible_ok = bible_ok and bool(checked.get("ok", false))
					bible_checked += 1
					if not bool(checked.get("ok", false)):
						print("[BiblePreviewBudget] rejected=", asset_path, " reason=", checked)
			archive.close()
		bible_ok = bible_ok and bible_checked > 0
	var ok: bool = formats_ok and repeated_ok and frames_equal and rejected and frame_rejected and cancel_ok and bible_ok
	print("[BiblePreviewBudget] checked=", bible_checked, " ok=", bible_ok)
	print("[PreviewDecodedBudget] formats=", formats_ok, " repeated=", repeated_ok, " equal=", frames_equal, " encoded=", result.get("encoded_bytes", 0), " measured_static_peak_delta=", peak_delta, " old_raw_frame_bytes=", raw_bytes, " atlas_rejected=", rejected, " frame_rejected=", frame_rejected, " cancellation_cache_safe=", cancel_ok, " ok=", ok)
	quit(0 if ok else 1)
