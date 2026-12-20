extends SceneTree
## Headless CPU worker proof with the actual Bible .ocp sprite sheets.
## The native renderer (GPU upload) still requires separate physical QA.

const CharacterService = preload("res://scripts/runtime_v3/services/character_service.gd")
const AnimationController = preload("res://scripts/runtime_v3/controllers/animation_controller.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const DecodeWorker = preload("res://scripts/runtime_v3/services/sprite_sheet_decode_worker.gd")
const PreviewAdapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeServices:
	extends Node
	var character_service: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var root := OS.get_environment("OCP_QA_BIBLE_ROOT")
	var path := root.path_join("assets/character.json")
	if root.is_empty() or not FileAccess.file_exists(path):
		push_error("missing Bible fixture for async test")
		quit(1)
		return
	var entry_value: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	if not entry_value is Dictionary:
		push_error("malformed Bible fixture")
		quit(1)
		return
	var context = ContextScript.new()
	var bus = BusScript.new()
	var service = CharacterService.new()
	var services = FakeServices.new()
	var animation = AnimationController.new()
	var sprite = AnimatedSprite2D.new()
	for node in [context, bus, service, services, animation, sprite]:
		get_root().add_child(node)
	context.update_runtime_config({"native_presentation_enabled": true})
	service.context = context
	service.event_bus = bus
	# Exercise the actual startup pipeline and check that frame processing
	# continues while decoding, before testing lazy movement assets.
	var initial_load_events: Array = []
	bus.subscribe(&"character.loaded", func(payload: Dictionary): initial_load_events.append(payload))
	var startup_heartbeat := [0]
	var heartbeat := func(): startup_heartbeat[0] += 1
	process_frame.connect(heartbeat)
	var initial: Dictionary = await service.load_initial_character_async({"path": root, "packageId": "character.bible", "version": "1.0.0", "manifest": {"entry": "assets/character.json"}})
	process_frame.disconnect(heartbeat)
	var initial_frames: SpriteFrames = initial.get("frames")
	var startup_ok: bool = bool(initial.get("ok", false)) and initial_frames != null and initial_frames.has_animation(&"idle") and initial_frames.has_animation(&"appear") and startup_heartbeat[0] >= 2 and initial_load_events.size() == 1 and service._initial_decode_thread == null
	print("[InitialCharacterAsyncRegression] ready=%s heartbeat_frames=%d loaded_events=%d" % [startup_ok, startup_heartbeat[0], initial_load_events.size()])
	if not startup_ok:
		quit(1)
		return
	service.lazy_package_root = root
	service.lazy_entry = entry_value
	service.lazy_managed = false
	service.lazy_asset_hashes = {}
	services.character_service = service
	var idle_frames: SpriteFrames = service._build_sprite_frames_after_verification(
		root, entry_value, [&"idle"], false, {}
	)
	if idle_frames == null:
		push_error("Bible idle decode failed")
		quit(1)
		return
	sprite.sprite_frames = idle_frames
	sprite.play(&"idle")
	animation.configure(context, bus, services, null)
	animation.bind_sprite(sprite)
	animation.start()
	var records: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		if topic == &"character.animation_async_ready":
			records.append(payload.duplicate())
	)
	var start := Time.get_ticks_usec()
	animation._play_animation(&"fall", "physics")
	var immediate_ms := float(Time.get_ticks_usec() - start) / 1000.0
	var deferred: bool = not idle_frames.has_animation(&"fall") \
		and animation.pending_async_animation == &"fall"
	# A newer physics decision must win over the pending fall if it arrives
	# before CPU decoding finishes; the first worker remains bounded.
	animation._play_animation(&"hang", "physics")
	var switched_pending: bool = animation.pending_async_animation == &"hang"
	var deadline := Time.get_ticks_msec() + 5000
	while Time.get_ticks_msec() < deadline and sprite.animation != &"hang":
		await create_timer(0.01).timeout
	var hang_ok: bool = sprite.animation == &"hang" \
		and idle_frames.has_animation(&"hang") \
		and animation.pending_async_animation == &""
	var first_ready := records.any(func(event: Dictionary) -> bool:
		return str(event.get("name", "")) == "fall" and bool(event.get("ok", false))
	)
	var second_ready := records.any(func(event: Dictionary) -> bool:
		return str(event.get("name", "")) == "hang" and bool(event.get("ok", false))
	)
	# Reject a valid-looking but unsigned/tampered managed sprite sheet.
	var hash_guard := not bool(DecodeWorker.new().decode({
		"path": root.path_join("assets/fall.webp"),
		"relative_path": "assets/fall.webp",
		"managed": true,
		"sha256": "0".repeat(64),
		"frame_size": Vector2i(512, 512)
	}).get("ok", false))
	var queued_stale := not service.request_animation_async(&"walk_left", idle_frames, &"hang")
	service._async_generation += 1
	var stale_deadline := Time.get_ticks_msec() + 3000
	while Time.get_ticks_msec() < stale_deadline and service._async_thread != null:
		await create_timer(0.01).timeout
	var stale_event: bool = records.any(func(event: Dictionary) -> bool:
		return str(event.get("name", "")) == "walk_left" \
			and str(event.get("reason", "")) == "stale-character-generation"
	)
	var stale_rejected: bool = queued_stale and service._async_thread == null \
		and not idle_frames.has_animation(&"walk_left") and stale_event
	# AI can finish while the Think sheet is still on the worker. Its result
	# may populate the cache but must never start a stale presentation.
	animation._on_ai_thinking_started()
	var think_pending: bool = animation.pending_async_animation == &"think"
	animation._on_ai_thinking_finished()
	var think_canceled: bool = animation.pending_async_animation == &"" and animation.pending_async_started_us == 0
	var think_deadline := Time.get_ticks_msec() + 5000
	while Time.get_ticks_msec() < think_deadline and service._async_thread != null:
		await create_timer(0.01).timeout
	var think_no_late_play: bool = service._async_thread == null and sprite.animation != &"think"
	# Failure of the current custom presentation must release its lock.
	animation.pending_async_animation = &"qa-missing"
	animation.pending_async_source = "character-action"
	animation.pending_async_started_us = Time.get_ticks_usec()
	animation.presentation_lock = true
	animation.presentation_animation = &"qa-missing"
	animation.presentation_source = "character-action"
	animation._on_async_animation_ready({"name": "qa-missing", "ok": false, "reason": "unavailable"})
	var failed_owner_released: bool = not animation.presentation_lock and animation.pending_async_animation == &"" and animation.pending_async_started_us == 0
	print("[BibleAsyncOwnership] think_pending=%s canceled=%s no_late_play=%s failed_owner_released=%s" % [
		think_pending, think_canceled, think_no_late_play, failed_owner_released
	])
	# Enumerate the actual package, not a hardcoded list. This proves decode
	# and playback for each declared clip, not solver transitions or GPU presentation.
	var declared: Dictionary = entry_value.get("animations", {})
	var failed_clips: Array[String] = []
	var nonresident_requests := 0
	for clip in declared.keys():
		var clip_name := StringName(clip)
		if not idle_frames.has_animation(clip_name):
			nonresident_requests += 1
		animation._play_animation(clip_name, "qa-package-coverage")
		var deadline_ms := Time.get_ticks_msec() + 5000
		while Time.get_ticks_msec() < deadline_ms and (sprite.animation != clip_name or animation.pending_async_animation != &""):
			await create_timer(0.01).timeout
		if sprite.animation != clip_name or animation.pending_async_animation != &"" or not idle_frames.has_animation(clip_name) or idle_frames.get_frame_count(clip_name) == 0:
			failed_clips.append(str(clip))
	print("[BibleAsyncPackageCoverage] declared=%d passed=%d nonresident_requests=%d failures=%s" % [
		declared.size(), declared.size() - failed_clips.size(), nonresident_requests, failed_clips
	])
	# Same verified GPU sheet must also reuse the immutable frame view itself.
	var view_first: SpriteFrames = service._build_sprite_frames_after_verification(root, entry_value, [&"climb_up"], false, {})
	var view_second: SpriteFrames = service._build_sprite_frames_after_verification(root, entry_value, [&"climb_up"], false, {})
	var view_reused: bool = view_first != null and view_second != null and view_first.has_animation(&"climb_up") and view_second.has_animation(&"climb_up") and view_first.get_frame_texture(&"climb_up", 0) == view_second.get_frame_texture(&"climb_up", 0)
	var view_alpha_preserved: bool = view_reused and view_first.get_frame_texture(&"climb_up", 0).has_meta(&"ocp_alpha_rect")
	print("[AtlasFrameViewRegression] reused=%s alpha_preserved=%s" % [view_reused,view_alpha_preserved])
	var thumbnail_path := "assets/thumbnails/idle.png"
	var thumbnail_package := {"path": root}
	var thumbnail_snapshot := {"ok": true, "managed": true, "package_root": root, "entry": entry_value, "asset_hashes": {thumbnail_path: FileAccess.get_sha256(root.path_join(thumbnail_path))}}
	var verified_thumb: Dictionary = service.load_prepared_animation_thumbnail_png_bytes(thumbnail_package, ["idle"], thumbnail_snapshot)
	var thumbnail_verified: bool = not verified_thumb.get("thumbnails", {}).get("idle", PackedByteArray()).is_empty()
	thumbnail_snapshot["asset_hashes"][thumbnail_path] = "0".repeat(64)
	var rejected_thumb: Dictionary = service.load_prepared_animation_thumbnail_png_bytes(thumbnail_package, ["idle"], thumbnail_snapshot)
	var thumbnail_hash_guard: bool = rejected_thumb.get("thumbnails", {}).is_empty()
	thumbnail_snapshot["package_root"] = root.path_join("other")
	var wrong_root: Dictionary = service.load_prepared_animation_thumbnail_png_bytes(thumbnail_package, ["idle"], thumbnail_snapshot)
	var thumbnail_root_guard: bool = not bool(wrong_root.get("ok", false))
	print("[PreparedThumbnailRegression] verified=%s hash_guard=%s root_guard=%s" % [thumbnail_verified, thumbnail_hash_guard, thumbnail_root_guard])
	thumbnail_snapshot["package_root"] = root
	thumbnail_snapshot["asset_hashes"][thumbnail_path] = FileAccess.get_sha256(root.path_join(thumbnail_path))
	var adapter := PreviewAdapter.new()
	get_root().add_child(adapter)
	adapter.set_process(false)
	adapter.services = services
	adapter.preview_owner = "characters"
	adapter.preview_package_info = thumbnail_package.duplicate(true)
	adapter.preview_prepared_entry = thumbnail_snapshot.duplicate(true)
	adapter.preview_state = {"clips": ["idle"], "selectedAnimation":"idle", "packageId":"character.bible"}
	adapter._refresh_preview_shortcut_thumbnails()
	var thumbnail_deferred: bool = adapter.preview_thumbnail_thread != null and adapter.preview_state.get("clipThumbnailPngBase64", {}).is_empty()
	var thumbnail_deadline := Time.get_ticks_msec() + 3000
	while adapter.preview_thumbnail_thread != null and Time.get_ticks_msec() < thumbnail_deadline:
		await create_timer(0.01).timeout
		adapter._poll_preview_thumbnail_load()
	var thumbnail_ready: bool = adapter.preview_thumbnail_thread == null and not str(adapter.preview_state.get("clipThumbnailPngBase64", {}).get("idle", "")).is_empty()
	adapter.preview_thumbnail_attempted.clear()
	adapter.preview_thumbnail_base64_cache.clear()
	adapter._refresh_preview_shortcut_thumbnails()
	var thumbnail_inflight: bool = adapter.preview_thumbnail_thread != null
	adapter._close_preview()
	adapter.preview_owner = "none"
	thumbnail_deadline = Time.get_ticks_msec() + 3000
	while adapter.preview_thumbnail_thread != null and Time.get_ticks_msec() < thumbnail_deadline:
		await create_timer(0.01).timeout
		adapter._poll_preview_thumbnail_load()
	var thumbnail_stale_discarded: bool = thumbnail_inflight and adapter.preview_thumbnail_thread == null and adapter.preview_thumbnail_base64_cache.is_empty() and adapter.preview_state.get("clipThumbnailPngBase64", {}).is_empty()
	adapter.free()
	print("[PreviewThumbnailAsyncRegression] deferred=%s ready=%s stale_discarded=%s" % [thumbnail_deferred, thumbnail_ready, thumbnail_stale_discarded])
	var ok: bool = thumbnail_deferred and thumbnail_ready and thumbnail_stale_discarded and thumbnail_verified and thumbnail_hash_guard and thumbnail_root_guard and startup_ok and view_reused and view_alpha_preserved and deferred and switched_pending and hang_ok and first_ready and second_ready \
		and immediate_ms < 20.0 and hash_guard and stale_rejected \
		and think_pending and think_canceled and think_no_late_play and failed_owner_released \
		and not declared.is_empty() and failed_clips.is_empty()
	print("[BibleAsyncDecode] deferred=%s newest_wins=%s hang_played=%s worker_fall=%s worker_hang=%s hash_guard=%s stale_rejected=%s request_ms=%.3f total_ms=%.1f ok=%s" % [
		deferred, switched_pending, hang_ok, first_ready, second_ready, hash_guard, stale_rejected, immediate_ms,
		float(Time.get_ticks_usec() - start) / 1000.0, ok
	])
	animation.stop()
	quit(0 if ok else 1)
