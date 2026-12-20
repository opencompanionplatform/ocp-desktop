extends SceneTree

const CharacterServiceScript = preload("res://scripts/runtime_v3/services/character_service.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var root := OS.get_environment("OCP_QA_BIBLE_ROOT")
	var entry_path := root.path_join("assets/character.json")
	if root.is_empty() or not FileAccess.file_exists(entry_path):
		push_error("Bible QA fixture missing")
		quit(1)
		return
	var entry_value: Variant = JSON.parse_string(FileAccess.get_file_as_string(entry_path))
	if not entry_value is Dictionary:
		push_error("invalid Bible fixture entry")
		quit(1)
		return
	var service = CharacterServiceScript.new()
	var bus = BusScript.new()
	get_root().add_child(service)
	get_root().add_child(bus)
	service.event_bus = bus
	var entry: Dictionary = entry_value
	var start := Time.get_ticks_usec()
	var frames: SpriteFrames = service._build_sprite_frames_after_verification(root, entry, [&"idle"], false, {})
	if frames == null:
		push_error("failed to build Bible idle")
		quit(1)
		return
	service.lazy_package_root = root
	service.lazy_entry = entry
	service.lazy_managed = false
	service.lazy_asset_hashes = {}
	var names := [&"fall", &"land", &"climb_ready", &"climb_up", &"hang", &"climb_down", &"walk_left", &"walk_right"]
	var ok := true
	var slow_count := 0
	for name in names + names:
		var started := Time.get_ticks_usec()
		var loaded: bool = service.ensure_animation_loaded(name, frames)
		if loaded:
			service.trim_animation_cache(frames, name)
		var ms := float(Time.get_ticks_usec() - started) / 1000.0
		print("[BibleRealProfile] animation=%s loaded=%s ms=%.2f frames=%d cache_count=%d" % [
			name, loaded, ms, frames.get_frame_count(name) if frames.has_animation(name) else 0, service.lazy_animation_order.size()
		])
		ok = ok and loaded
		if ms > 50.0:
			slow_count += 1
	print("[BibleRealProfile] total_ms=%.2f slow_over50ms=%d ok=%s" % [
		float(Time.get_ticks_usec() - start) / 1000.0, slow_count, str(ok)
	])
	service.free()
	bus.free()
	quit(0 if ok else 1)
