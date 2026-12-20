extends SceneTree

const CharacterControllerScript = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var context = ContextScript.new()
	var controller = CharacterControllerScript.new()
	var host = Control.new()
	var sprite = AnimatedSprite2D.new()
	get_root().add_child(context)
	get_root().add_child(controller)
	get_root().add_child(host)
	host.add_child(sprite)
	controller.context = context
	controller.host = host
	controller.sprite = sprite
	context.update_runtime_config({"native_presentation_enabled": true})
	context.update_character({"render_size": Vector2i(384, 384)})
	var frames := SpriteFrames.new()
	if frames.has_animation(&"default"):
		frames.remove_animation(&"default")
	var image := Image.create(512, 512, false, Image.FORMAT_RGBA8)
	image.fill(Color(0.15, 0.5, 0.85))
	var base := ImageTexture.create_from_image(image)
	for name in [&"idle", &"hang", &"fall", &"climb_up"]:
		frames.add_animation(name)
		var texture := AtlasTexture.new()
		texture.atlas = base
		texture.region = Rect2(0, 0, 512, 512)
		var rect := Rect2i(Vector2i(170, 120), Vector2i(160, 375))
		if name == &"hang":
			rect = Rect2i(Vector2i(25, 5), Vector2i(450, 190))
		elif name == &"fall":
			rect = Rect2i(Vector2i(20, 240), Vector2i(470, 140))
		elif name == &"climb_up":
			rect = Rect2i(Vector2i(105, 10), Vector2i(265, 465))
		texture.set_meta(&"ocp_alpha_rect", rect)
		frames.add_frame(name, texture)
	sprite.sprite_frames = frames
	sprite.scale = Vector2.ONE * 0.7
	sprite.play(&"idle")
	controller._sync_host_to_sprite_visual_bounds(frames)
	var idle_host_size: Vector2 = host.size
	var idle_sprite_position: Vector2 = sprite.position
	var native_stable := true
	for name in [&"hang", &"fall", &"climb_up", &"idle"]:
		sprite.play(name)
		controller._sync_host_to_sprite_visual_bounds(frames)
		native_stable = native_stable and host.size.is_equal_approx(idle_host_size) \
			and sprite.position.is_equal_approx(idle_sprite_position)
	context.update_runtime_config({"native_presentation_enabled": false})
	sprite.play(&"hang")
	controller._sync_host_to_sprite_visual_bounds(frames)
	var debug_distinct: bool = not sprite.position.is_equal_approx(idle_sprite_position)
	print("[NativePoseOrigin] native_stable=%s debug_distinct=%s idle_host=%s idle_sprite=%s hang_debug_sprite=%s" % [
		str(native_stable), str(debug_distinct), idle_host_size, idle_sprite_position, sprite.position
	])
	quit(0 if native_stable and debug_distinct else 1)
