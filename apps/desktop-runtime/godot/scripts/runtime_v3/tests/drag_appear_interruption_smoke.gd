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
	var tex := ImageTexture.create_from_image(image)
	# Bible v1.0.1 has Drag Hold but no separately authored Drag Release.
	for name in [&"idle", &"appear", &"disappear", &"drag_hold", &"fall", &"land", &"walk_left", &"happy"]:
		frames.add_animation(name)
		frames.set_animation_loop(name, name in [&"idle", &"drag_hold", &"fall", &"walk_left", &"happy"])
		frames.set_animation_speed(name, 1.0)
		frames.add_frame(name, tex)
		frames.add_frame(name, tex)
	sprite.sprite_frames=frames
	for node in [bus, context, character, animation, sprite]:
		holder.add_child(node)
	character.event_bus=bus
	character.context=context
	character.sprite=sprite
	animation.event_bus=bus
	animation.context=context
	animation.bind_sprite(sprite)
	animation.start()
	bus.subscribe(&"animation.started", Callable(character,"_on_animation_started"))
	bus.subscribe(&"animation.finished", Callable(character,"_on_animation_finished"))
	if character.has_method("_on_animation_missing"):
		bus.subscribe(&"animation.missing", Callable(character,"_on_animation_missing"))
	# 1. Interrupt the actual one-shot Appear before it emits finished.
	character._on_appear_requested({})
	var appear_started := sprite.animation == &"appear" and character.lifecycle_animation == &"appear"
	character._on_character_drag_started({"source":"native-host"})
	var hold := sprite.animation == &"drag_hold" and character.lifecycle_animation == &"" and character.native_drag_visual_active
	character._apply_physics_animation("airborne-falling",Vector2(0,100))
	var held := sprite.animation == &"drag_hold"
	# Delayed finish notification from interrupted Appear cannot steal Drag Hold.
	bus.publish(&"animation.finished",{"name":&"appear"})
	var stale_ignored := sprite.animation == &"drag_hold"
	character._on_character_drag_finished({"source":"native-host","desktopFeet":Vector2(100,200)})
	character._apply_physics_animation("airborne-falling",Vector2(0,100))
	var fall := sprite.animation == &"fall" and not character.native_drag_visual_active
	character._apply_physics_animation("stationary",Vector2.ZERO)
	var land := sprite.animation == &"land"
	animation._on_animation_finished()
	var idle := sprite.animation == &"idle"

	# 2. An ordinary non-interrupted Appear still owns playback until it finishes.
	character._on_appear_requested({})
	character._apply_physics_animation("stationary",Vector2.ZERO)
	var lifecycle_preserved := sprite.animation == &"appear" and character.lifecycle_animation == &"appear"
	animation._on_animation_finished()
	var lifecycle_finished := sprite.animation == &"idle" and character.lifecycle_animation == &""

	# 3. Any actual interruption after Appear starts must give physics back ownership.
	character._on_appear_requested({})
	bus.publish(&"animation.requested",{"name":&"happy","source":"offline-presence"})
	var ambient_cancel := character.lifecycle_animation == &""
	character._apply_physics_animation("walking",Vector2(-100,0),"left")
	var walk := sprite.animation == &"walk_left"

	# 4. Pending (not yet started) Appear also cannot survive a real drag begin.
	character.lifecycle_animation = &"appear"
	character._on_character_drag_started({"source":"native-host"})
	var pending_cancel := character.lifecycle_animation == &"" and sprite.animation == &"drag_hold"
	character._on_character_drag_finished({"source":"native-host","desktopFeet":Vector2(10,20)})

	# 5. A failed lifecycle decode cannot leave a permanent physics lock.
	character.lifecycle_animation = &"appear"
	character.appear_playback_requested = true
	bus.publish(&"animation.missing",{"name":&"appear","source":"character-load-deferred"})
	character._apply_physics_animation("airborne-falling",Vector2(0,100))
	var missing_released := character.lifecycle_animation == &"" and sprite.animation == &"fall"
	var ok := appear_started and hold and held and stale_ignored and fall and land and idle and lifecycle_preserved and lifecycle_finished and ambient_cancel and walk and pending_cancel and missing_released
	print("[DragAppearInterruption] appear=",appear_started," hold=",hold," held=",held," stale_ignored=",stale_ignored," fall=",fall," land=",land," idle=",idle," normal_lifecycle=",lifecycle_preserved and lifecycle_finished," ambient_cancel=",ambient_cancel," walk=",walk," pending_cancel=",pending_cancel," OK=",ok)
	animation.stop()
	await process_frame
	await process_frame
	holder.free()
	quit(0 if ok else 1)
