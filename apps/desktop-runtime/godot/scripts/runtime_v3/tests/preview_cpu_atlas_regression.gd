extends SceneTree

const Controller = preload("res://scripts/runtime_v3/controllers/effect_controller.gd")
const RuntimeContext = preload("res://scripts/runtime_v3/core/runtime_context.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var dir := "user://preview_cpu_atlas_%d" % Time.get_ticks_usec()
	var absolute := ProjectSettings.globalize_path(dir)
	DirAccess.make_dir_recursive_absolute(absolute)
	var sheet := Image.create(768, 256, false, Image.FORMAT_RGBA8)
	sheet.fill_rect(Rect2i(0, 0, 256, 256), Color.RED)
	sheet.fill_rect(Rect2i(256, 0, 256, 256), Color.GREEN)
	sheet.fill_rect(Rect2i(512, 0, 256, 256), Color.BLUE)
	if sheet.save_png(dir.path_join("atlas.png")) != OK:
		quit(1)
		return
	var host := Control.new()
	host.size = Vector2(384, 384)
	var character := AnimatedSprite2D.new()
	character.position = Vector2(192, 205)
	host.add_child(character)
	root.add_child(host)
	var controller := Controller.new()
	root.add_child(controller)
	var ctx := RuntimeContext.new()
	root.add_child(ctx)
	ctx.character["id"] = "character.preview-cpu-test"
	controller.context = ctx
	controller.bind_effect_layer(host, character)
	var config := {"renderer": "sprite-sheet-2d", "anchor": "character-center", "layer": "back-aura", "looped": true, "fps": 12, "tint": "#FFFFFF", "intensity": 100, "asset": "atlas.png", "frameWidth": 256, "frameHeight": 256, "frameCount": 3, "startFrame": 1, "endFrame": 2, "_packagePath": dir, "contentBounds": {"x": 0, "y": 0, "width": 256, "height": 256}}
	var effect := controller._build_effect_pack_sprite("bodyAura", config)
	if not is_instance_valid(effect):
		print("[PreviewCPUAtlas] build=false")
		quit(1)
		return
	controller.relationship_aura = effect
	controller.relationship_aura_config = config
	effect.pause()
	effect.position = Vector2(144, 205)
	effect.scale = Vector2(0.75, 1.25)
	effect.frame = 0
	var first: Dictionary = controller.capture_live_effect_preview_layer("bodyAura", "character.preview-cpu-test")
	effect.frame = 1
	var second: Dictionary = controller.capture_live_effect_preview_layer("bodyAura", "character.preview-cpu-test")
	var a: Image = first.get("image") as Image
	var b: Image = second.get("image") as Image
	var source_ok: bool = first.get("captureSource") == "cpu-atlas" and second.get("captureSource") == "cpu-atlas"
	var pixels_ok: bool = a != null and b != null and a.get_data() == sheet.get_region(Rect2i(256, 0, 256, 256)).get_data() and b.get_data() == sheet.get_region(Rect2i(512, 0, 256, 256)).get_data()
	var placement_ok: bool = first.get("position") == effect.position and first.get("scale") == effect.scale and first.get("z") == effect.z_index
	var rejected: bool = controller.capture_live_effect_preview_layer("bodyAura", "other").is_empty()
	var isolated := false
	if a != null:
		a.fill(Color.BLACK)
		effect.frame = 0
		var again: Dictionary = controller.capture_live_effect_preview_layer("bodyAura", "character.preview-cpu-test")
		var fresh: Image = again.get("image") as Image
		isolated = fresh != null and fresh.get_data() == sheet.get_region(Rect2i(256, 0, 256, 256)).get_data()
	print("[PreviewCPUAtlas] source=%s pixels=%s placement=%s identity=%s isolated=%s" % [source_ok,pixels_ok,placement_ok,rejected,isolated])
	controller._clear_relationship_aura()
	DirAccess.remove_absolute(absolute.path_join("atlas.png"))
	DirAccess.remove_absolute(absolute)
	quit(0 if source_ok and pixels_ok and placement_ok and rejected and isolated else 1)
