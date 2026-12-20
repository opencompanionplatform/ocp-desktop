extends SceneTree
# Resident synthetic clips: verifies actual catalog, resolver and request/playback
# integration. Does NOT certify cold assets, legal solver edges, or HWND timing.
const Character = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const AnimationScript = preload("res://scripts/runtime_v3/controllers/animation_controller.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const Catalog = preload("res://scripts/runtime_v3/core/local_behavior_catalog.gd")

class OrderingCharacter extends Character:
	# Exercise the production subscription and pose selector without a native HWND.
	func _on_presentation_state(payload: Dictionary) -> void:
		_apply_physics_animation(str(payload["movementState"]), payload["velocity"], str(payload["facing"]))
	func _on_physics_moved(payload: Dictionary) -> void:
		_on_presentation_state(payload)
	func _on_animation_started(_payload: Dictionary) -> void:
		pass

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	root.add_child(holder)
	var bus := Bus.new()
	var context := Context.new()
	var character := OrderingCharacter.new()
	var animation := AnimationScript.new()
	var sprite := AnimatedSprite2D.new()
	for node in [bus, context, character, animation, sprite]:
		holder.add_child(node)
	character.context = context
	character.event_bus = bus
	character.sprite = sprite
	animation.context = context
	animation.event_bus = bus
	animation.bind_sprite(sprite)
	animation.start()
	var frames := SpriteFrames.new()
	var image := Image.create(2, 2, false, Image.FORMAT_RGBA8)
	image.fill(Color.WHITE)
	var texture := ImageTexture.create_from_image(image)
	var names: Array = Catalog.CHARACTER3_ANIMATIONS.duplicate()
	names.append_array(Catalog.OPTIONAL_BEHAVIOR_OWNER.keys())
	var failures: Array[String] = []
	var starts: Array[String] = []
	bus.subscribe(&"animation.started", func(payload: Dictionary) -> void:
		starts.append(str(payload.get("name", "")))
	)
	for name in names:
		frames.add_animation(StringName(name))
		frames.add_frame(StringName(name), texture)
		if name in ["land", "climb_top", "appear", "disappear", "drag_release"]:
			frames.set_animation_loop(StringName(name), false)
	sprite.sprite_frames = frames
	for name in names:
		var before := starts.size()
		bus.publish(&"animation.requested", {"name": name, "source": "qa-catalog"})
		if Catalog.owner_for(str(name)) == "unmapped" or sprite.animation != StringName(name) or starts.size() != before + 1:
			failures.append("catalog:%s" % name)
	# Exercise the real selector -> animation.requested -> sprite.play path.
	# These are controller state samples, not proof of solver-valid transitions.
	var samples: Array = [
		["stationary", Vector2.ZERO, "right", "idle"],
		["walking", Vector2(-10, 0), "left", "walk_left"],
		["walking", Vector2(10, 0), "right", "walk_right"],
		["stationary", Vector2.ZERO, "right", "idle"],
		["climb-ready", Vector2.ZERO, "left", "climb_ready_left"],
		["climbing", Vector2(0, -10), "left", "climb_up_left"],
		["climbing", Vector2(0, 10), "left", "climb_down_left"],
		["climb-ready", Vector2.ZERO, "right", "climb_ready_right"],
		["climbing", Vector2(0, -10), "right", "climb_up_right"],
		["climbing", Vector2(0, 10), "right", "climb_down_right"],
		["hanging", Vector2.ZERO, "right", "hang"],
		["hanging", Vector2(-10, 0), "left", "hang_left"],
		["hanging", Vector2(10, 0), "right", "hang_right"],
		["stationary", Vector2.ZERO, "right", "climb_top"],
		["stationary", Vector2.ZERO, "right", "idle"],
		["sitting", Vector2.ZERO, "right", "sit"],
		["airborne-rising", Vector2(0, -10), "right", "jump"],
		["airborne-falling", Vector2(0, 10), "right", "fall"],
		["stationary", Vector2.ZERO, "right", "land"],
		["stationary", Vector2.ZERO, "right", "idle"],
	]
	for sample in samples:
		character._apply_physics_animation(sample[0], sample[1], sample[2])
		if sprite.animation != StringName(sample[3]):
			failures.append("state:%s expected:%s got:%s" % [sample[0], sample[3], sprite.animation])
		if sample[3] in ["land", "climb_top"]:
			var before := starts.size()
			character._apply_physics_animation("stationary", Vector2.ZERO, "right")
			if sprite.animation != StringName(sample[3]) or starts.size() != before:
				failures.append("one-shot-interrupted:%s" % sample[3])
			character._on_animation_finished({"name": sample[3]})
			if sprite.animation != &"idle":
				failures.append("one-shot-recovery:%s" % sample[3])
	character._apply_physics_animation("airborne-falling", Vector2(0, 10), "right")
	character._apply_physics_animation("stationary", Vector2.ZERO, "right")
	character._apply_physics_animation("airborne-falling", Vector2(0, 10), "right")
	if sprite.animation != &"fall":
		failures.append("urgent-fall-interrupt")
	character._apply_physics_animation("stationary", Vector2.ZERO, "right")
	character._on_animation_finished({"name": "land"})
	frames.remove_animation(&"hang_left")
	frames.remove_animation(&"hang_right")
	character._apply_physics_animation("hanging", Vector2(-10, 0), "left")
	if sprite.animation != &"hang_traverse" or not sprite.flip_h:
		failures.append("hang-traverse-left")
	character._apply_physics_animation("hanging", Vector2(10, 0), "right")
	if sprite.animation != &"hang_traverse" or sprite.flip_h:
		failures.append("hang-traverse-right")
	# Native service subscribes before controllers at production startup.
	# Observe the pose at the instant its movement subscriber would dispatch.
	var dispatch_poses: Array[StringName] = []
	var native_probe := func(payload: Dictionary) -> void:
		if payload["movementState"] == "walking":
			dispatch_poses.append(sprite.animation)
	for topic in [&"character.presentation_state", &"character.physics_moved"]:
		bus.subscribe(topic, native_probe)
	character.start()
	character.set_process(false)
	for topic in [&"character.presentation_state", &"character.physics_moved"]:
		for facing in ["left", "right"]:
			bus.publish(topic, {"movementState": "stationary", "velocity": Vector2.ZERO, "facing": facing})
			bus.publish(topic, {"movementState": "walking", "velocity": Vector2(-10 if facing == "left" else 10, 0), "facing": facing})
	var ordered := dispatch_poses == [&"walk_left", &"walk_right", &"walk_left", &"walk_right"]
	print("[WalkNativeDispatchOrdering] poses=%s ok=%s" % [dispatch_poses, ordered])
	if not ordered:
		failures.append("native-dispatch-before-walk-pose")
	character.stop()
	animation.stop()
	await process_frame
	await process_frame
	await process_frame
	holder.free()
	print("[FullMotionAnimationCatalog] clips=%d state_samples=%d failures=%s" % [names.size(), samples.size() + 2, failures])
	quit(0 if failures.is_empty() else 1)
