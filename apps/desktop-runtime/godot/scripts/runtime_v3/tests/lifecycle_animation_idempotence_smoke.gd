extends SceneTree

const Character = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const AnimationScript = preload("res://scripts/runtime_v3/controllers/animation_controller.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	root.add_child(holder)
	var bus := Bus.new()
	var context := Context.new()
	var character := Character.new()
	var animation := AnimationScript.new()
	var sprite := AnimatedSprite2D.new()
	var frames := SpriteFrames.new()
	var image := Image.create(2, 2, false, Image.FORMAT_RGBA8)
	image.fill(Color.WHITE)
	var texture := ImageTexture.create_from_image(image)
	for name in [&"idle", &"appear", &"disappear", &"climb_top", &"land"]:
		frames.add_animation(name)
		frames.set_animation_loop(name, name == &"idle")
		frames.set_animation_speed(name, 1.0)
		frames.add_frame(name, texture)
		frames.add_frame(name, texture)
	sprite.sprite_frames = frames
	for node in [bus, context, character, animation, sprite]:
		holder.add_child(node)
	character.context = context
	character.event_bus = bus
	character.sprite = sprite
	animation.context = context
	animation.event_bus = bus
	animation.bind_sprite(sprite)
	animation.start()
	var requests: Array[String] = []
	var starts: Array[String] = []
	bus.subscribe(&"animation.requested", func(payload: Dictionary) -> void: requests.append(str(payload.get("name",""))))
	bus.subscribe(&"animation.started", func(payload: Dictionary) -> void: starts.append(str(payload.get("name",""))))
	character._on_appear_requested({})
	character._on_appear_requested({})
	var character_dedup := requests.count("appear") == 1 and starts.count("appear") == 1
	bus.publish(&"animation.requested", {"name":"appear", "source":"lifecycle"})
	var playing_dedup := starts.count("appear") == 1
	animation.pending_async_animation = &"disappear"
	animation.pending_async_source = "lifecycle"
	bus.publish(&"animation.requested", {"name":"disappear", "source":"lifecycle"})
	var pending_dedup := starts.count("disappear") == 0 and animation.pending_async_animation == &"disappear"
	animation.pending_async_animation = &""
	animation.pending_async_source = ""
	character._on_animation_finished({"name":"appear"})
	character._on_appear_requested({})
	var next_lifecycle := starts.count("appear") == 2
	character._on_animation_finished({"name":"appear"})
	character.physics_last_movement_state = "hanging"
	character._apply_physics_animation("stationary", Vector2.ZERO, "unchanged", true)
	var landed: bool = requests.back() == "land"
	character.physics_last_movement_state = "hanging"
	character._apply_physics_animation("stationary", Vector2.ZERO)
	var climb_preserved: bool = requests.back() == "climb_top"
	animation.stop()
	var stop_disconnected := not sprite.animation_finished.is_connected(Callable(animation, "_on_animation_finished"))
	var stop_quiet := not sprite.is_playing()
	# A controller stop must remain restartable; terminal shutdown releases
	# frames separately, after all worker owners have stopped.
	var retained_on_stop := sprite.sprite_frames != null
	animation.release_shutdown_sprite(sprite)
	animation.release_shutdown_sprite(sprite)
	var release_ok := sprite.sprite_frames == null and not sprite.visible and not sprite.is_playing() and sprite.process_mode == Node.PROCESS_MODE_DISABLED
	print("[AnimationShutdownResourceRelease] retained_on_stop=", retained_on_stop, " released=", release_ok)
	var stop_ok := stop_disconnected and stop_quiet and retained_on_stop and release_ok
	print("[AnimationShutdownQuiescence] disconnected=", stop_disconnected, " stopped=", stop_quiet, " ok=", stop_ok)
	# Drain the deferred first-frame probes before freeing their owner.
	await process_frame
	await process_frame
	await process_frame
	holder.free()
	var ok := character_dedup and playing_dedup and pending_dedup and next_lifecycle and stop_ok and landed and climb_preserved
	print("[LifecycleAnimationIdempotence] character=", character_dedup, " playing=", playing_dedup, " pending=", pending_dedup, " next=", next_lifecycle, " ok=", ok)
	quit(0 if ok else 1)
