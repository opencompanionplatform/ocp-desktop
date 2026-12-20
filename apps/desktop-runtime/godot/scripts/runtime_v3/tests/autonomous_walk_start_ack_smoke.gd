extends SceneTree
## A bridge request is not an acknowledgement from Canonical Physics. A lost
## start should not leave the companion in a phantom 13-second walk.

const ControllerScript = preload("res://scripts/runtime_v3/controllers/autonomous_floor_walk_controller.gd")
const CharacterControllerScript = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

class TestContext:
	extends Node
	signal context_changed(section: StringName)
	var character := {}
	var package := {}
	var settings := {"offline_presence_enabled": true}
	var window := {"hidden_to_tray": false}
	var runtime_config := {}

class TestBridge:
	extends Node
	var actions: Array[String] = []
	func request_companion_movement(_id: String, action: String) -> bool:
		actions.append(action)
		return true

class TestCharacterService:
	extends Node
	var prefetched: Array[StringName] = []
	func threaded_animation_decode_enabled() -> bool:
		return true
	func prefetch_animation(name: StringName, frames: SpriteFrames, _active: StringName, _reason: String) -> bool:
		prefetched.append(name)
		frames.add_animation(name)
		frames.add_frame(name, PlaceholderTexture2D.new())
		return true

class TestServices:
	extends Node
	var bridge_adapter: Node
	var character_service: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var bus := EventBusScript.new()
	var ctx := TestContext.new()
	var bridge := TestBridge.new()
	var services := TestServices.new()
	var state := Node.new()
	var controller := ControllerScript.new()
	for node in [bus, ctx, bridge, services, state, controller]:
		holder.add_child(node)
	services.bridge_adapter = bridge
	controller.configure(ctx, bus, services, state)
	controller.start()
	controller.set_process(false)
	bus.publish(&"character.presentation_state", {
		"companionId": "default",
		"movementState": "stationary", "surfaceKind": "desktop_floor",
	})
	var started: bool = controller._start_walk() and controller.walk_start_ack_pending
	controller._process(0.5)
	var pending_ok: bool = started and controller.walking and controller.walk_start_ack_pending
	controller._process(1.4)
	var timed_out: bool = not controller.walking and not controller.walk_start_ack_pending \
		and controller.policy_state == "Cooldown" \
		and bridge.actions == ["walk-left", "stop"]
	# Once cooldown has been completed, a new request can start normally.
	controller.cooldown_remaining_seconds = 0.0
	var restarted: bool = controller._start_walk() and controller.walk_start_ack_pending
	bus.publish(&"character.presentation_state", {
		"companionId": "default",
		"movementState": "walking", "surfaceKind": "desktop_floor",
	})
	var acked: bool = restarted and controller.walking and not controller.walk_start_ack_pending
	controller._process(2.0)
	var no_spurious_stop: bool = controller.walking and bridge.actions == [
		"walk-left", "stop", "walk-right"
	]
	# Explicit drag must interrupt the confirmed walk and reset any watchdog.
	bus.publish(&"character.drag_started", {})
	var drag_cancelled: bool = not controller.walking and not controller.walk_start_ack_pending \
		and bridge.actions.back() == "stop"
	# A cold authored walk must not reach Physics while it is still loading.
	controller.dragging = false
	controller.cooldown_remaining_seconds = 0.0
	controller.last_surface_kind = "desktop_floor"
	var gate := {"readiness":"pending", "direction":""}
	controller.bind_walk_pose_prepare(func(direction: String) -> String:
		gate["direction"] = direction
		return str(gate["readiness"])
	)
	var prior_count := bridge.actions.size()
	var cold_blocked: bool = not controller._start_walk() and bridge.actions.size() == prior_count and not controller.walking and controller.walk_pose_wait_started_ms >= 0 and gate["direction"] == "left"
	gate["readiness"] = "ready"
	var warm_started: bool = controller._start_walk() and bridge.actions.size() == prior_count+1 and bridge.actions.back() == "walk-left" and controller.walk_pose_wait_started_ms == -1
	controller._stop_walk("test")
	gate["readiness"] = "pending"
	prior_count = bridge.actions.size()
	controller._start_walk()
	# The gate uses monotonic wall time, not accelerated headless game time.
	OS.delay_msec(controller.WALK_POSE_WAIT_LIMIT_MS + 50)
	var bounded: bool = not controller._start_walk() and bridge.actions.size() == prior_count and controller.policy_state == "Cooldown"
	controller.cooldown_remaining_seconds = 0.0
	controller._start_walk()
	bus.publish(&"character.drag_started", {})
	gate["readiness"] = "ready"
	var pending_drag: bool = controller.walk_pose_wait_started_ms == -1 and not controller._start_walk() and bridge.actions.size() == prior_count
	print("[AutonomousWalkPoseGate] cold_blocked=%s warm_started=%s bounded=%s pending_drag=%s" % [cold_blocked,warm_started,bounded,pending_drag])
	var character := CharacterControllerScript.new()
	var sprite := AnimatedSprite2D.new()
	var animation_service := TestCharacterService.new()
	holder.add_child(character)
	holder.add_child(sprite)
	holder.add_child(animation_service)
	services.character_service = animation_service
	character.context = ctx
	character.services = services
	character.sprite = sprite
	sprite.sprite_frames = SpriteFrames.new()
	sprite.sprite_frames.add_animation(&"idle")
	sprite.sprite_frames.add_frame(&"idle", PlaceholderTexture2D.new())
	sprite.animation = &"idle"
	sprite.flip_h = true
	ctx.character["animations"] = ["idle", "walk_left", "walk_right"]
	var first_pending: bool = character.prepare_autonomous_walk("left") == "pending" and sprite.flip_h
	await process_frame
	var second_pending: bool = character.prepare_autonomous_walk("left") == "pending" and sprite.flip_h
	await process_frame
	var both_ready: bool = character.prepare_autonomous_walk("left") == "ready" and character.prepare_autonomous_walk("right") == "ready" and sprite.flip_h and animation_service.prefetched == [&"walk_left", &"walk_right"] and sprite.animation == &"idle"
	print("[WalkPoseDirectionalReadiness] first_pending=%s second_pending=%s both_ready=%s" % [first_pending,second_pending,both_ready])
	# Exercise both directional climb roles and gate cancellation on drag,
	# timeout, and canonical fall. No real Kernel is started by this fixture.
	ctx.character["animations"] = ["idle", "climb_up_left", "climb_up_right", "climb_down_left", "climb_down_right"]
	var climb_up_first: bool = character.prepare_autonomous_climb("climb-up") == "pending"
	await process_frame
	var climb_up_second: bool = character.prepare_autonomous_climb("climb-up") == "pending"
	await process_frame
	var climb_up_ready: bool = character.prepare_autonomous_climb("climb-up") == "ready" and sprite.flip_h and sprite.animation == &"idle"
	var climb_down_first: bool = character.prepare_autonomous_climb("climb-down") == "pending"
	await process_frame
	var climb_down_second: bool = character.prepare_autonomous_climb("climb-down") == "pending"
	await process_frame
	var climb_down_ready: bool = character.prepare_autonomous_climb("climb-down") == "ready" and sprite.flip_h
	controller.dragging = false
	controller.movement_phase = "idle"
	controller.last_movement_state = "stationary"
	controller.last_surface_kind = "desktop_floor"
	controller.bind_climb_pose_prepare(func(action: String) -> String:
		gate["direction"] = action
		return str(gate["readiness"])
	)
	gate["readiness"] = "pending"
	prior_count = bridge.actions.size()
	var climb_queued: bool = controller._start_climb() and controller.movement_phase == "climb-pose-wait"
	controller._poll_climb_pose()
	var climb_cold_blocked: bool = climb_queued and bridge.actions.size() == prior_count
	gate["readiness"] = "ready"
	controller._poll_climb_pose()
	var climb_warm_started: bool = bridge.actions.size() == prior_count + 1 and bridge.actions.back() == "climb-up" and controller.movement_phase == "climb-requested"
	controller._stop_surface_behavior("test-climb")
	controller.last_surface_kind = "monitor_edge"
	controller.last_movement_state = "hanging"
	gate["readiness"] = "pending"
	prior_count = bridge.actions.size()
	controller._start_climb_down()
	controller._poll_climb_pose()
	var down_cold_blocked: bool = bridge.actions.size() == prior_count and gate["direction"] == "climb-down"
	gate["readiness"] = "ready"
	controller._poll_climb_pose()
	var down_warm_started: bool = bridge.actions.size() == prior_count + 1 and bridge.actions.back() == "climb-down"
	controller._stop_surface_behavior("test-down")
	gate["readiness"] = "pending"
	controller._start_climb_down()
	bus.publish(&"character.drag_started", {})
	var climb_drag_cancel: bool = controller.pending_climb_action == "" and controller.movement_phase == "idle"
	controller.dragging = false
	controller.last_movement_state = "hanging"
	controller._start_climb_down()
	prior_count = bridge.actions.size()
	bus.publish(&"character.presentation_state", {"companionId":"default", "movementState":"airborne-falling", "surfaceKind":"none"})
	var climb_fall_cancel: bool = controller.pending_climb_action == "" and controller.movement_phase == "falling" and bridge.actions.size() == prior_count
	controller.movement_phase = "idle"
	controller.last_surface_kind = "desktop_floor"
	controller.last_movement_state = "stationary"
	controller._start_climb()
	controller.climb_pose_wait_started_ms -= controller.WALK_POSE_WAIT_LIMIT_MS + 1
	controller._poll_climb_pose()
	var climb_timeout: bool = controller.pending_climb_action == "" and controller.policy_state == "Cooldown"
	var climb_ok: bool = climb_up_first and climb_up_second and climb_up_ready and climb_down_first and climb_down_second and climb_down_ready and climb_cold_blocked and climb_warm_started and down_cold_blocked and down_warm_started and climb_drag_cancel and climb_fall_cancel and climb_timeout
	print("[ClimbPoseGateRegression] directional_up=%s directional_down=%s cold=%s warm=%s down_cold=%s down_warm=%s drag=%s fall=%s timeout=%s ok=%s" % [climb_up_ready,climb_down_ready,climb_cold_blocked,climb_warm_started,down_cold_blocked,down_warm_started,climb_drag_cancel,climb_fall_cancel,climb_timeout,climb_ok])
	var generic_frames := SpriteFrames.new()
	generic_frames.add_animation(&"idle")
	generic_frames.add_frame(&"idle", PlaceholderTexture2D.new())
	sprite.sprite_frames = generic_frames
	sprite.animation = &"idle"
	sprite.flip_h = true
	ctx.character["animations"] = ["idle", "climb_up", "hang"]
	var generic_first: bool = character.prepare_autonomous_climb("climb-up") == "pending"
	await process_frame
	var successor_pending: bool = character.prepare_autonomous_climb("climb-up") == "pending"
	await process_frame
	var successor_ready: bool = character.prepare_autonomous_climb("climb-up") == "ready" and generic_frames.has_animation(&"hang") and sprite.animation == &"idle" and sprite.flip_h
	var generic_ok: bool = generic_first and successor_pending and successor_ready
	print("[ClimbSuccessorReadiness] first=%s pending=%s ready=%s ok=%s" % [generic_first, successor_pending, successor_ready, generic_ok])
	var ok: bool = generic_ok and climb_ok and first_pending and second_pending and both_ready and pending_ok and timed_out and acked and no_spurious_stop and drag_cancelled and cold_blocked and warm_started and bounded and pending_drag
	print("[AutonomousWalkStartAck] pending=%s timeout=%s acked=%s no_false_stop=%s drag_cancel=%s ok=%s" % [
		pending_ok, timed_out, acked, no_spurious_stop, drag_cancelled, ok])
	controller.stop()
	holder.free()
	quit(0 if ok else 1)
