extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeLiveController extends Node:
	var source := Image.create(384, 384, false, Image.FORMAT_RGBA8)
	var position := Vector2(140, 210)
	var tint := "#80C0FF"
	func capture_live_effect_preview_layer(_slot: String, _id: String = "") -> Dictionary:
		return {"image": source.duplicate(), "position": position, "scale": Vector2(1.25, 1.25), "config": {"tint": tint, "intensity": 75}, "z": -20}

func _initialize() -> void:
	var adapter := Adapter.new()
	var controller := FakeLiveController.new()
	controller.source.fill(Color.TRANSPARENT)
	controller.source.fill_rect(Rect2i(40, 40, 304, 304), Color(0.7, 0.5, 0.8, 0.7))
	adapter.effect_controller = controller
	var rect := Rect2(100, 80, 80, 160)
	var surface := Vector2(384, 384)
	var start := Time.get_ticks_usec()
	var first: Dictionary = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0)
	var cold_ms := float(Time.get_ticks_usec() - start) / 1000.0
	var first_image: Image = first.get("image")
	var reference := controller.source.duplicate()
	reference.resize(480, 480, Image.INTERPOLATE_LANCZOS)
	reference = adapter._tint_effect_preview_image(reference, Color("#80C0FF"), 0.75, false)
	var exact: bool = first_image.get_data() == reference.get_data() and first_image.get_size() == reference.get_size()
	var reused := true
	start = Time.get_ticks_usec()
	for i in range(5):
		controller.position += Vector2(1, 0)
		var next: Dictionary = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0)
		reused = reused and next.get("image") == first_image and next.get("center") == controller.position
	var warm_ms := float(Time.get_ticks_usec() - start) / 5000.0
	controller.source.set_pixel(200, 200, Color.RED)
	var changed: Image = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0).get("image")
	var pixel_change := changed.get_data() != first_image.get_data()
	controller.tint = "#FFFFFF"
	var tinted: Image = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0).get("image")
	var tint_change := tinted.get_data() != changed.get_data()
	adapter._clear_prepared_effect_assets()
	var cleared: Image = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0).get("image")
	var invalidated := cleared != tinted and cleared.get_data() == tinted.get_data()
	print("[PreviewRasterCache] exact=%s reused=%s pixel_change=%s tint_change=%s invalidated=%s cold_ms=%.3f warm_ms=%.3f" % [exact,reused,pixel_change,tint_change,invalidated,cold_ms,warm_ms])
	# Exercise the actual bounded cache with distinct source content, then a
	# byte-budget case whose four frames cannot all remain resident.
	adapter._clear_prepared_effect_assets()
	var small := Image.create(8, 8, false, Image.FORMAT_RGBA8)
	var first_small: Image
	for i in range(33):
		small.fill(Color(float(i) / 255.0, 0.5, 0.0, 1.0))
		var raster: Image = adapter._prepare_preview_raster(small, Vector2i(8, 8), Color.WHITE, 1.0, false)
		if i == 0:
			first_small = raster
	var entries_bounded: bool = adapter.preview_raster_cache.size() == 32
	small.fill(Color(0.0, 0.5, 0.0, 1.0))
	var evicted: bool = adapter._prepare_preview_raster(small, Vector2i(8, 8), Color.WHITE, 1.0, false) != first_small
	adapter._clear_prepared_effect_assets()
	var large := Image.create(1100, 1100, false, Image.FORMAT_RGBA8)
	for i in range(4):
		large.fill(Color(float(i) / 255.0, 0.5, 0.0, 1.0))
		adapter._prepare_preview_raster(large, large.get_size(), Color.WHITE, 1.0, false)
	var bytes_bounded: bool = adapter.preview_raster_cache_bytes <= 16 * 1024 * 1024 and adapter.preview_raster_cache.size() == 3
	adapter._clear_prepared_effect_assets()
	var cleared_bytes: bool = adapter.preview_raster_cache.is_empty() and adapter.preview_raster_cache_bytes == 0
	print("[PreviewRasterBounds] entries=%s evicted=%s bytes=%s cleared=%s" % [entries_bounded, evicted, bytes_bounded, cleared_bytes])
	adapter.free()
	controller.free()
	quit(0 if exact and reused and pixel_change and tint_change and invalidated and entries_bounded and evicted and bytes_bounded and cleared_bytes else 1)
