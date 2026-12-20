extends SceneTree
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class SettingsFixture extends Node:
	var reads := 0
	func load_character_presentation_scale(_id: String) -> float:
		reads += 1
		return 0.5

class ServicesFixture extends Node:
	var settings_service: Node

class LiveFixture extends Node:
	var available := true
	var scale_present := true
	func preview_runtime_character_geometry(_id: String) -> Dictionary:
		if not available:
			return {}
		var result := {"surfaceSize": Vector2(384, 384), "spriteScale": Vector2(0.5, 0.5)}
		if scale_present:
			result["presentationScale"] = 0.75
		return result

func _initialize() -> void:
	var adapter := Adapter.new()
	var settings := SettingsFixture.new()
	var services := ServicesFixture.new()
	services.settings_service = settings
	var live := LiveFixture.new()
	adapter.services = services
	adapter.effect_controller = live
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.qa"
	adapter.preview_active_payload = {"frame_width": 160, "frame_height": 240, "source_frame_width": 160, "source_frame_height": 240, "runtime_union_alpha": {"x": 20, "y": 10, "width": 120, "height": 220}}
	var live_geometry := adapter._resolve_preview_character_geometry_for_size(Vector2i(160, 240), 0)
	var no_reads: bool = settings.reads == 0 and live_geometry.get("presentation_scale") == 0.75
	live.scale_present = false
	var missing_scale := adapter._resolve_preview_character_geometry_for_size(Vector2i(160, 240), 0)
	var missing_fallback: bool = settings.reads == 1 and missing_scale.get("presentation_scale") == 0.5
	live.available = false
	var fallback := adapter._resolve_preview_character_geometry_for_size(Vector2i(160, 240), 0)
	var inactive_fallback: bool = settings.reads == 2 and fallback.get("presentation_scale") == 0.5
	var rect := Rect2(100, 80, 80, 160)
	var surface := Vector2(384, 384)
	var config := {"renderer": "procedural-rings-v1", "scale": 1.25, "tint": "#22D3EE", "intensity": 80, "durationMs": 1400}
	var exact := true
	var no_image := true
	var fit_equal := true
	var no_extra_entries := true
	var warm_start := Time.get_ticks_usec()
	for phase in [0.0, 0.31, 0.89, 1.21]:
		adapter.effect_preview_elapsed = phase
		var full_layers: Array[Dictionary] = []
		var bounds_layers: Array[Dictionary] = []
		for slot in ["bodyAura", "groundRune", "levelUpBurst"]:
			var full := adapter._procedural_effect_preview_layer(slot, config, rect, surface)
			var image: Image = full.get("image") as Image
			var before: int = adapter.procedural_preview_resized_cache.size()
			var bounds := adapter._procedural_effect_preview_layer(slot, config, rect, surface, true)
			exact = exact and image != null and bounds.get("visibleRect") == image.get_used_rect() and bounds.get("position") == full.get("position")
			no_image = no_image and bounds.get("image") == null
			no_extra_entries = no_extra_entries and before == adapter.procedural_preview_resized_cache.size()
			full.erase("visibleRect")
			full_layers.append(full)
			bounds_layers.append(bounds)
		fit_equal = fit_equal and adapter._fit_preview_display_transform(rect, full_layers) == adapter._fit_preview_display_transform(rect, bounds_layers)
	var elapsed := (Time.get_ticks_usec() - warm_start) / 1000.0
	# Fixed warm procedural inputs: compare the legacy full-image/alpha scan
	# work with the bounds-only path at exactly the same geometry and phase.
	adapter.effect_preview_elapsed = 0.0
	for slot in ["bodyAura", "groundRune", "levelUpBurst"]:
		adapter._procedural_effect_preview_layer(slot, config, rect, surface)
	var benchmark_start := Time.get_ticks_usec()
	for i in range(100):
		var full: Array[Dictionary] = []
		for slot in ["bodyAura", "groundRune", "levelUpBurst"]:
			var layer := adapter._procedural_effect_preview_layer(slot, config, rect, surface)
			layer.erase("visibleRect")
			full.append(layer)
		adapter._fit_preview_display_transform(rect, full)
	var legacy_ms := float(Time.get_ticks_usec()-benchmark_start)/100000.0
	benchmark_start = Time.get_ticks_usec()
	for i in range(100):
		var bounds: Array[Dictionary] = []
		for slot in ["bodyAura", "groundRune", "levelUpBurst"]:
			bounds.append(adapter._procedural_effect_preview_layer(slot, config, rect, surface, true))
		adapter._fit_preview_display_transform(rect, bounds)
	var bounds_ms := float(Time.get_ticks_usec()-benchmark_start)/100000.0
	print("[PreviewCameraBoundsBenchmark] full_scan_ms=%.3f bounds_only_ms=%.3f" % [legacy_ms,bounds_ms])
	print("[PreviewCameraBounds] exact=%s no_image=%s fit_equal=%s cache_reuse=%s no_settings_reads=%s missing_fallback=%s inactive_fallback=%s elapsed_ms=%.3f" % [exact, no_image, fit_equal, no_extra_entries, no_reads, missing_fallback, inactive_fallback, elapsed])
	adapter.free()
	settings.free()
	services.free()
	live.free()
	quit(0 if exact and no_image and fit_equal and no_extra_entries and no_reads and missing_fallback and inactive_fallback else 1)
