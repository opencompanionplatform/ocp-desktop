extends SceneTree
## QA-only proof: predicted physics route warms a future pose without
## changing authoritative movement or animation playback.
const AnimationController = preload("res://scripts/runtime_v3/controllers/animation_controller.gd")

class PrefetchProbe:
	extends Node
	var requests: Array = []
	func threaded_animation_decode_enabled() -> bool:
		return true
	func prefetch_animation(name: StringName, frames: SpriteFrames, active: StringName, reason: String = "predictive") -> bool:
		requests.append([name, active, reason])
		return false

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var old_flag := OS.get_environment("OCP_QA_PREDICTIVE_ANIMATION")
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", "1")
	var frames := SpriteFrames.new()
	frames.remove_animation(&"default")
	frames.add_animation(&"fall")
	var pixel := Image.create(4, 4, false, Image.FORMAT_RGBA8)
	pixel.fill(Color.WHITE)
	frames.add_frame(&"fall", ImageTexture.create_from_image(pixel))
	var sprite := AnimatedSprite2D.new()
	sprite.sprite_frames = frames
	var controller = AnimationController.new()
	var service := PrefetchProbe.new()
	get_root().add_child(sprite)
	get_root().add_child(controller)
	get_root().add_child(service)
	controller.bind_sprite(sprite)
	controller._warm_predictable_next_pose(&"fall", service)
	var one_request := service.requests.size() == 1
	var correct_route: bool = one_request \
		and service.requests[0][0] == &"land" \
		and service.requests[0][1] == &"fall" \
		and service.requests[0][2] == "qa:route-next"
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", "0")
	controller._warm_predictable_next_pose(&"fall", service)
	var default_quiet := service.requests.size() == 1
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", old_flag)
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", "1")
	frames.remove_animation(&"fall")
	controller._warm_predictable_next_pose(&"climb_up_left", service)
	var urgent_first: bool = service.requests.back()[0] == &"fall"
	frames.add_animation(&"fall")
	frames.add_frame(&"fall", ImageTexture.create_from_image(pixel))
	controller._warm_predictable_next_pose(&"climb_up_left", service)
	var hang_next: bool = service.requests.back()[0] == &"hang"
	frames.remove_animation(&"fall")
	controller._warm_predictable_next_pose(&"climb_down_right", service, true)
	var missing_fall_fallback: bool = service.requests.back()[0] == &"hang"
	controller._warm_predictable_next_pose(&"hang_traverse", service)
	var directional_hang: bool = service.requests.back()[0] == &"fall"
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", old_flag)
	print("[FallPrefetchRegression] urgent_first=%s hang_next=%s missing_fall_fallback=%s directional_hang=%s" % [urgent_first,hang_next,missing_fall_fallback,directional_hang])
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", "1")
	frames.add_animation(&"fall")
	frames.add_frame(&"fall", ImageTexture.create_from_image(pixel))
	sprite.animation = &"fall"
	var prior_count: int = service.requests.size()
	controller._queue_predictive_pose(&"fall", service, frames, controller.animation_measurement_sequence)
	var deferred: bool = service.requests.size() == prior_count
	await process_frame
	await process_frame
	var executed: bool = service.requests.size() == prior_count + 1 and service.requests.back()[0] == &"land"
	prior_count = service.requests.size()
	controller._queue_predictive_pose(&"fall", service, frames, controller.animation_measurement_sequence)
	controller.animation_measurement_sequence += 1
	await process_frame
	await process_frame
	var stale_canceled: bool = service.requests.size() == prior_count
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", old_flag)
	print("[PredictiveFrameQueueRegression] deferred=%s executed=%s stale_canceled=%s" % [deferred,executed,stale_canceled])
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", "1")
	# Fall already resident: warm Land during the longer Hang dwell, not
	# during the short falling interval. Still one advisory request.
	prior_count = service.requests.size()
	controller._warm_predictable_next_pose(&"hang", service)
	var land_before_fall: bool = service.requests.size() == prior_count + 1 and service.requests.back()[0] == &"land" and service.requests.back()[1] == &"hang"
	OS.set_environment("OCP_QA_PREDICTIVE_ANIMATION", old_flag)
	print("[HangLandSuccessorReadiness] ok=%s" % land_before_fall)
	var ok := land_before_fall and deferred and executed and stale_canceled and one_request and correct_route and default_quiet and urgent_first and hang_next and missing_fall_fallback and directional_hang
	print("[OcpX64PredictivePoseQA] one=%s next_land=%s default_quiet=%s ok=%s" % [
		one_request, correct_route, default_quiet, ok
	])
	service.free()
	controller.free()
	sprite.free()
	quit(0 if ok else 1)
