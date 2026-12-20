extends SceneTree

## Structural headless acceptance for the starter Rune.
## Godot --headless uses the dummy rendering backend on this host, so it
## CANNOT verify GPU pixel alpha. Instead assert the Rune makes only bounded,
## partially translucent Line2D geometry, never an opaque ColorRect/texture.
const Effects = preload("res://scripts/runtime_v3/controllers/effect_controller.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var host := Control.new()
	host.size = Vector2(384, 384)
	root.add_child(host)
	var character := AnimatedSprite2D.new()
	character.position = Vector2(192, 180)
	host.add_child(character)
	var effects = Effects.new()
	root.add_child(effects)
	effects.set_process(false)
	effects.bind_effect_layer(host, character)
	effects._build_ground_rune({
		"renderer": "procedural-rings-v1",
		"tint": "#38BDF8",
		"intensity": 80,
		"speedPermille": 500,
	})
	var rune: Node = effects.ground_rune
	var count := 0
	var not_opaque := true
	var only_lines := true
	var fits_native_canvas := true
	var stack: Array[Node] = []
	if is_instance_valid(rune):
		stack.append(rune)
	while not stack.is_empty():
		var node: Node = stack.pop_back()
		for child in node.get_children():
			if not child is Line2D:
				only_lines = false
			else:
				count += 1
				var line := child as Line2D
				not_opaque = not_opaque and line.default_color.a < 1.0
				fits_native_canvas = fits_native_canvas and line.width < 8.0
			stack.push_back(child)
	var ok := is_instance_valid(rune) and count >= 25 and only_lines and not_opaque and fits_native_canvas
	print("[RuneStructuralAlpha] lines=", count,
		" noOpaque=", not_opaque,
		" onlyLines=", only_lines,
		" bounded=", fits_native_canvas,
		" ok=", ok)
	effects.free()
	host.free()
	quit(0 if ok else 1)
