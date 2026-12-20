extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeController:
	extends Node
	var calls := 0
	func prepare_effect_preview_asset(_config: Dictionary) -> Dictionary:
		calls += 1
		var image := Image.create(64, 64, false, Image.FORMAT_RGBA8)
		image.fill(Color.WHITE)
		return {"image": image}

func _initialize() -> void:
	var adapter := Adapter.new()
	var controller := FakeController.new()
	root.add_child(adapter)
	root.add_child(controller)
	adapter.bind_effect_controller(controller)
	var resolved := {"path": "fixture"}
	var first: Dictionary = adapter._effect_preview_asset(resolved, {"asset": "a"})
	var second: Dictionary = adapter._effect_preview_asset(resolved, {"asset": "a"})
	var hit := controller.calls == 1 and first == second
	for i in range(5):
		adapter._effect_preview_asset(resolved, {"asset": str(i)})
	var bounded := adapter.effect_preview_prepared_assets.size() == 4 and adapter.effect_preview_prepared_bytes == 4 * 64 * 64 * 4
	var before := controller.calls
	adapter._effect_preview_asset(resolved, {"asset": "0"})
	var eviction := controller.calls == before + 1
	adapter._clear_prepared_effect_assets()
	var cleared := adapter.effect_preview_prepared_assets.is_empty() and adapter.effect_preview_prepared_bytes == 0
	var large := Image.create(4096, 2304, false, Image.FORMAT_RGBA8)
	adapter._remember_prepared_effect_asset("large", {"image": large})
	var oversized := adapter.effect_preview_prepared_assets.is_empty()
	var image := Image.create(2, 2, false, Image.FORMAT_RGBA8)
	image.fill(Color(0.3, 0.5, 0.7, 0.4))
	var tinted: Image = adapter._tint_effect_preview_image(image, Color.WHITE, 1.0)
	var identity := tinted.get_data() == image.get_data()
	tinted.fill(Color.RED)
	identity = identity and tinted.get_data() != image.get_data()
	print("[PreparedEffectPreviewCache] hit=%s bounded=%s eviction=%s cleared=%s oversized=%s identity=%s" % [hit,bounded,eviction,cleared,oversized,identity])
	quit(0 if hit and bounded and eviction and cleared and oversized and identity else 1)
