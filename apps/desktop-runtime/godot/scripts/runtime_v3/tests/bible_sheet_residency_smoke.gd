extends SceneTree
## Real 48MB movement atlases: a second walk/climb/hang/fall/land lap
## must reuse the original GPU ImageTexture after logical-clip eviction.
const CharacterService = preload("res://scripts/runtime_v3/services/character_service.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var root := OS.get_environment("OCP_QA_BIBLE_ROOT")
	if root.is_empty() or not FileAccess.file_exists(root.path_join("assets/character.json")):
		push_error("Bible sprite fixture missing")
		quit(1)
		return
	var entry_value: Variant = JSON.parse_string(FileAccess.get_file_as_string(root.path_join("assets/character.json")))
	if not entry_value is Dictionary:
		push_error("Invalid fixture character.json")
		quit(1)
		return
	var service = CharacterService.new()
	var context = Context.new()
	var bus = Bus.new()
	for n in [service, context, bus]:
		get_root().add_child(n)
	service.configure(context, bus)
	service.lazy_package_root = root
	service.lazy_entry = (entry_value as Dictionary).duplicate(true)
	service.lazy_managed = false
	service.lazy_asset_hashes = {}
	var frames: SpriteFrames = service._build_sprite_frames_after_verification(root, entry_value, [&"idle"], false, {})
	if frames == null:
		push_error("Cannot load initial idle frames")
		quit(1)
		return
	var sequence: Array[StringName] = [
		&"walk_right", &"climb_ready", &"climb_up", &"hang", &"fall", &"land",
	]
	var sheet_ids: Dictionary = {}
	var first_pass_us: Array[float] = []
	var repeat_us: Array[float] = []
	var all_ok := true
	var reuse_checks := 0
	for lap in range(3):
		for clip in sequence:
			var start_us := Time.get_ticks_usec()
			if not service.ensure_animation_loaded(clip, frames) or not frames.has_animation(clip):
				push_error("Missing movement clip: " + str(clip))
				all_ok = false
				break
			var texture: Texture2D = frames.get_frame_texture(clip, 0)
			var atlas: Texture2D = (texture as AtlasTexture).atlas if texture is AtlasTexture else texture
			var sprite_id := service._animation_sprite_id(clip)
			if sheet_ids.has(sprite_id):
				if int(sheet_ids[sprite_id]) != atlas.get_instance_id():
					push_error("Reuploaded sprite sheet in movement loop: " + sprite_id)
					all_ok = false
				reuse_checks += 1
			else:
				sheet_ids[sprite_id] = atlas.get_instance_id()
			service.trim_animation_cache(frames, clip)
			var elapsed_ms := float(Time.get_ticks_usec() - start_us) / 1000.0
			if lap == 0:
				first_pass_us.append(elapsed_ms)
			else:
				repeat_us.append(elapsed_ms)
			if service.sheet_atlas_cache_bytes > CharacterService.SHEET_ATLAS_CACHE_BUDGET_BYTES:
				push_error("GPU atlas cache exceeded its byte budget")
				all_ok = false
		if not all_ok:
			break
	var sorted_repeat := repeat_us.duplicate()
	sorted_repeat.sort()
	var p95: float = float(sorted_repeat[int(floor(float(sorted_repeat.size() - 1) * 0.95))]) if not sorted_repeat.is_empty() else 1000000.0
	# Loading the clips again must not decode/upload the 32-48MB sheets.
	var ok: bool = all_ok and reuse_checks >= 10 and sorted_repeat.size() == 12 \
		and p95 < 25.0 and service.sheet_atlas_cache_bytes <= CharacterService.SHEET_ATLAS_CACHE_BUDGET_BYTES
	print("[BibleSheetResidency] atlas_count=%d reuse_checks=%d cache_mb=%.2f repeat_p95_ms=%.2f ok=%s" % [
		sheet_ids.size(), reuse_checks, float(service.sheet_atlas_cache_bytes) / 1048576.0,
		p95, str(ok),
	])
	quit(0 if ok else 1)
