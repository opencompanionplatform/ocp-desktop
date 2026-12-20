extends SceneTree
## QA-only regression: the production cache stays at 2, and the larger x64
## trial is explicitly bounded. Duplicate logical clips sharing one atlas
## are charged once against the atlas memory ceiling.
const CharacterService = preload("res://scripts/runtime_v3/services/character_service.gd")
const RuntimeContext = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var limits_ok := (
		CharacterService.resolve_qa_animation_cache_limit("") == 2
		and CharacterService.resolve_qa_animation_cache_limit("2") == 2
		and CharacterService.resolve_qa_animation_cache_limit("3") == 3
		and CharacterService.resolve_qa_animation_cache_limit("4") == 4
		and CharacterService.resolve_qa_animation_cache_limit("100") == 2
		and CharacterService.resolve_qa_animation_cache_limit("-1") == 2
	)
	var service = CharacterService.new()
	get_root().add_child(service)
	var frames := SpriteFrames.new()
	frames.remove_animation(&"default")
	var image := Image.create(16, 16, false, Image.FORMAT_RGBA8)
	image.fill(Color.WHITE)
	var backing := ImageTexture.create_from_image(image)
	var shared_a := AtlasTexture.new()
	shared_a.atlas = backing
	shared_a.region = Rect2(0, 0, 8, 8)
	var shared_b := AtlasTexture.new()
	shared_b.atlas = backing
	shared_b.region = Rect2(8, 0, 8, 8)
	frames.add_animation(&"idle")
	frames.add_frame(&"idle", shared_a)
	frames.add_animation(&"walk_right")
	frames.add_frame(&"walk_right", shared_b)
	var image2 := Image.create(32, 8, false, Image.FORMAT_RGBA8)
	image2.fill(Color.WHITE)
	var second := ImageTexture.create_from_image(image2)
	frames.add_animation(&"fall")
	frames.add_frame(&"fall", second)
	var bytes_ok := service._resident_atlas_bytes(frames) == (16 * 16 + 32 * 8) * 4
	# With no QA native presentation context the original two-entry behavior
	# must remain intact, irrespective of the CI environment.
	var default_ok := service._animation_cache_limit() == 2
	service.lazy_animation_order.append(&"walk_right")
	service.lazy_animation_order.append(&"fall")
	service.trim_animation_cache(frames, &"fall")
	var active_ok := frames.has_animation(&"fall") and frames.has_animation(&"idle")
	# Simulate Native Presentation explicitly in this test process only. The
	# actual QA flag must never increase the cache in normal/overlay mode.
	var previous_async := OS.get_environment("OCP_QA_ASYNC_SPRITE")
	var previous_limit := OS.get_environment("OCP_QA_ANIMATION_CACHE_LIMIT")
	OS.set_environment("OCP_QA_ASYNC_SPRITE", "1")
	OS.set_environment("OCP_QA_ANIMATION_CACHE_LIMIT", "4")
	var context = RuntimeContext.new()
	var bus = EventBus.new()
	get_root().add_child(context)
	get_root().add_child(bus)
	context.runtime_config["native_presentation_enabled"] = true
	service.configure(context, bus)
	# Production native playback uses CPU background decode automatically.
	# An explicit 0 remains available only for controlled regression comparison.
	OS.set_environment("OCP_QA_ASYNC_SPRITE", "")
	OS.set_environment("OCP_QA_ANIMATION_CACHE_LIMIT", "")
	var production_async_ok: bool = service.threaded_animation_decode_enabled() \
		and service._animation_cache_limit() == 2
	OS.set_environment("OCP_QA_ASYNC_SPRITE", "0")
	var qa_optout_ok: bool = not service.threaded_animation_decode_enabled()
	OS.set_environment("OCP_QA_ASYNC_SPRITE", "1")
	OS.set_environment("OCP_QA_ANIMATION_CACHE_LIMIT", "4")
	var qa_limit_ok := service._animation_cache_limit() == 4
	var qa_frames := SpriteFrames.new()
	qa_frames.remove_animation(&"default")
	service.lazy_animation_order.clear()
	for clip in [&"idle", &"walk_right", &"climb_ready", &"hang", &"fall", &"land"]:
		var texture_image := Image.create(8, 8, false, Image.FORMAT_RGBA8)
		texture_image.fill(Color.WHITE)
		var texture := ImageTexture.create_from_image(texture_image)
		qa_frames.add_animation(clip)
		qa_frames.add_frame(clip, texture)
		if clip != &"idle":
			service._touch_lazy_animation(clip)
			service.trim_animation_cache(qa_frames, clip)
	var qa_bounded: bool = service.lazy_animation_order.size() == 4 \
		and qa_frames.get_animation_names().size() == 5 \
		and qa_frames.has_animation(&"idle") \
		and qa_frames.has_animation(&"land") \
		and not qa_frames.has_animation(&"walk_right")
	# The new GPU sheet cache is bounded independently of the two-clip
	# production animation LRU. Eviction must discard oldest sheet refs.
	var atlas_test_bytes := 100 * 1024 * 1024
	for index in range(5):
		service._cache_sheet_atlas("atlas-fixture-%d" % index, {
			"texture": backing, "size_bytes": atlas_test_bytes,
		})
	var sheet_budget_ok: bool = service.sheet_atlas_cache_bytes <= CharacterService.SHEET_ATLAS_CACHE_BUDGET_BYTES \
		and service.sheet_atlas_cache.size() == 3 \
		and not service.sheet_atlas_cache.has("atlas-fixture-0") \
		and service.sheet_atlas_cache.has("atlas-fixture-4")
	OS.set_environment("OCP_QA_ASYNC_SPRITE", previous_async)
	OS.set_environment("OCP_QA_ANIMATION_CACHE_LIMIT", previous_limit)
	var ok: bool = limits_ok and bytes_ok and default_ok and active_ok and qa_limit_ok and qa_bounded and sheet_budget_ok \
		and production_async_ok and qa_optout_ok
	print("[OcpX64MovementCacheQA] limits=%s bytes=%s default=%s active=%s nativeQa=%s bounded=%s sheet_budget=%s production_async=%s optout=%s ok=%s" % [
		limits_ok, bytes_ok, default_ok, active_ok, qa_limit_ok, qa_bounded, sheet_budget_ok, production_async_ok, qa_optout_ok, ok
	])
	service.free()
	context.free()
	bus.free()
	quit(0 if ok else 1)
