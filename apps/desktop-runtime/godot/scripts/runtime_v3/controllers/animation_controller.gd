extends "res://scripts/runtime_v3/controllers/runtime_controller.gd"
class_name RuntimeV3AnimationController

var sprite: AnimatedSprite2D
var ai_thinking := false
# Presentation animations requested by Offline Presence (think/speak) must not
# be overwritten by canonical physics animation events while they are playing.
var presentation_lock := false
var presentation_animation: StringName = &""
var presentation_source := ""
var presentation_interruptible := true
var presentation_priority := 0
var animation_measurement_sequence := 0
var pending_async_animation: StringName = &""
var pending_async_source := ""
var pending_async_started_us := 0

func bind_sprite(target: AnimatedSprite2D) -> void:
	sprite = target
	if is_instance_valid(sprite):
		var callback := Callable(self, "_on_animation_finished")
		if not sprite.animation_finished.is_connected(callback):
			sprite.animation_finished.connect(callback)

func start() -> void:
	# Reconnect after a stop/start cycle without duplicating the callback.
	bind_sprite(sprite)
	event_bus.subscribe(&"animation.requested", Callable(self, "_on_animation_requested"))
	event_bus.subscribe(&"animation.presentation_yield_requested", Callable(self, "_on_presentation_yield_requested"))
	event_bus.subscribe(&"ai.thinking_started", Callable(self, "_on_ai_thinking_started"))
	event_bus.subscribe(&"ai.thinking_finished", Callable(self, "_on_ai_thinking_finished"))
	event_bus.subscribe(&"character.animation_async_ready", Callable(self, "_on_async_animation_ready"))
	event_bus.subscribe(&"character.loaded", Callable(self, "_on_character_loaded"))

func stop() -> void:
	event_bus.unsubscribe(&"animation.requested", Callable(self, "_on_animation_requested"))
	event_bus.unsubscribe(&"animation.presentation_yield_requested", Callable(self, "_on_presentation_yield_requested"))
	event_bus.unsubscribe(&"ai.thinking_started", Callable(self, "_on_ai_thinking_started"))
	event_bus.unsubscribe(&"ai.thinking_finished", Callable(self, "_on_ai_thinking_finished"))
	event_bus.unsubscribe(&"character.animation_async_ready", Callable(self, "_on_async_animation_ready"))
	event_bus.unsubscribe(&"character.loaded", Callable(self, "_on_character_loaded"))
	ai_thinking = false
	presentation_lock = false
	presentation_animation = &""
	presentation_source = ""
	presentation_interruptible = true
	presentation_priority = 0
	animation_measurement_sequence += 1
	_clear_pending_async_animation()
	# Stop rendering callbacks before services release their animation resources.
	if is_instance_valid(sprite):
		var callback := Callable(self, "_on_animation_finished")
		if sprite.animation_finished.is_connected(callback):
			sprite.animation_finished.disconnect(callback)
		sprite.stop()


# Terminal shutdown only. Ordinary stop/start retains the current frames.
# Drop the sprite's texture ownership while RenderingServer is still alive,
# after the controller and decode/preview workers have been stopped.
static func release_shutdown_sprite(target: AnimatedSprite2D) -> void:
	if not is_instance_valid(target):
		return
	target.stop()
	target.hide()
	target.process_mode = Node.PROCESS_MODE_DISABLED
	target.sprite_frames = null
	target.material = null


func _clear_pending_async_animation() -> void:
	pending_async_animation = &""
	pending_async_source = ""
	pending_async_started_us = 0


func _on_character_loaded(_payload: Dictionary) -> void:
	_clear_pending_async_animation()
	animation_measurement_sequence += 1


func _on_async_animation_ready(payload: Dictionary) -> void:
	if pending_async_animation == &"":
		# Chain bounded route prefetch only after a worker completes. Fall is
		# urgent while climbing; Hang can be warmed after the Fall pose.
		if is_instance_valid(sprite):
			var completed := StringName(payload.get("name", ""))
			var succeeded := bool(payload.get("ok", false))
			var climb_route := _is_climb_route_pose(sprite.animation)
			var hang_fall_ready := sprite.animation in [&"hang", &"hang_left", &"hang_right", &"hang_traverse"] and completed == &"fall" and succeeded
			if (climb_route and (succeeded or completed == &"fall")) or hang_fall_ready:
				var character_service: Variant = services.get("character_service") if is_instance_valid(services) else null
				_queue_predictive_pose(sprite.animation, character_service, sprite.sprite_frames, animation_measurement_sequence, completed == &"fall" and not succeeded)
		return
	var pending := pending_async_animation
	var source := pending_async_source
	# A CPU worker may finish a previous pose after Physics has switched to a
	# different state. Only the last desired pose can become visible.
	if StringName(payload.get("name", "")) == pending and not bool(payload.get("ok", false)) \
	and str(payload.get("reason", "")) != "stale-character-generation":
		_clear_pending_async_animation()
		if presentation_lock and presentation_animation == pending and presentation_source == source:
			_clear_presentation_owner()
		event_bus.publish(&"animation.missing", {"name": pending, "source": source})
		return
	# Retain the original request timestamp through retries until the pose
	# actually starts. The request handler clears stale intents on a new name.
	_play_animation(pending, source)


func _on_ai_thinking_started(_payload: Dictionary = {}) -> void:
	ai_thinking = true
	_play_animation(&"think", "ai-thinking")

func _on_ai_thinking_finished(_payload: Dictionary = {}) -> void:
	ai_thinking = false
	# A late decoder result must not start Think after AI has finished.
	if pending_async_animation == &"think" and pending_async_source == "ai-thinking":
		_clear_pending_async_animation()
	if is_instance_valid(sprite) and sprite.animation == &"think":
		_play_animation(&"idle", "ai-thinking-finished")

func _action_priority_rank(value: String) -> int:
	match value:
		"ambient": return 10
		"presentation": return 20
		"reaction": return 30
		"lifecycle": return 40
		_: return 20


func _clear_presentation_owner() -> void:
	presentation_lock = false
	presentation_animation = &""
	presentation_source = ""
	presentation_interruptible = true
	presentation_priority = 0


func _on_presentation_yield_requested(payload: Dictionary) -> void:
	# Ambient clips are cosmetic and can loop forever. Release that ownership
	# before an accepted autonomous Physics walk, without faking a physics
	# animation or interrupting AI/character-action presentation.
	if str(payload.get("owner", "")) != "autonomous-patrol":
		return
	if not presentation_lock or presentation_source != "offline-presence" or ai_thinking:
		return
	_clear_presentation_owner()
	_play_animation(&"idle", "autonomous-patrol-yield")
	print("[AnimationPlayback] ambient-yielded-to-patrol")


func _on_animation_requested(payload: Dictionary) -> void:
	var name: StringName = StringName(payload.get("name", "idle"))
	var source := str(payload.get("source", "event"))
	var incoming_priority := _action_priority_rank(str(payload.get("priority", "presentation")))
	# Repeated lifecycle requests must not replay the same pending decode,
	# first-frame probe, cache trim or animation.started event.
	if source == "lifecycle" and name in [&"appear", &"disappear"]:
		if pending_async_animation == name and pending_async_source == source:
			return
		if is_instance_valid(sprite) and sprite.animation == name and sprite.is_playing():
			return
	# Custom actions may protect themselves from other presentation requests, but
	# canonical Physics always remains authoritative and can interrupt them.
	if presentation_lock \
	and presentation_source == "character-action" \
	and source not in ["physics", "physics-transition"] \
	and name != presentation_animation:
		if not presentation_interruptible:
			return
		if source == "character-action" and incoming_priority < presentation_priority:
			return
	# Offline Presence clips may be authored as looping animations. When the
	# scheduler replaces one of those clips (for example think -> happy -> idle),
	# AnimatedSprite2D does not emit animation_finished for the interrupted loop.
	# Clear the old ownership explicitly so later canonical Physics animations
	# are not rejected forever while the sprite remains visually idle.
	if presentation_lock \
	and source not in ["physics", "physics-transition"] \
	and name != presentation_animation:
		_clear_presentation_owner()
	# A canonical body that is already moving is the source of truth for the
	# visible pose. Physics therefore always clears presentation ownership.
	if presentation_lock and source in ["physics", "physics-transition"]:
		if ai_thinking:
			return
		_clear_presentation_owner()
	if ai_thinking and name != &"think" and name != &"speak":
		return
	if source in ["offline-presence", "local-reaction", "character-action"]:
		presentation_lock = true
		presentation_animation = name
		presentation_source = source
		presentation_interruptible = bool(payload.get("interruptible", true)) if source == "character-action" else true
		presentation_priority = incoming_priority if source == "character-action" else 0
	_play_animation(name, source)

func _play_animation(name: StringName, source: String = "event") -> void:
	var request_started_us := Time.get_ticks_usec()
	if name == pending_async_animation and pending_async_source == source and pending_async_started_us > 0:
		request_started_us = pending_async_started_us
	if name != pending_async_animation or source != pending_async_source:
		_clear_pending_async_animation()
	if not is_instance_valid(sprite):
		event_bus.publish(&"animation.missing", {"name": name, "source": source})
		return
	if sprite.sprite_frames == null:
		event_bus.publish(&"animation.missing", {"name": name, "source": source})
		return
	var character_service: Variant = services.get("character_service") if is_instance_valid(services) else null
	if not sprite.sprite_frames.has_animation(name) \
	and character_service != null \
	and character_service.has_method("ensure_animation_loaded"):
		if character_service.has_method("threaded_animation_decode_enabled") \
		and character_service.call("threaded_animation_decode_enabled"):
			pending_async_animation = name
			pending_async_source = source
			pending_async_started_us = request_started_us
			if not character_service.call("request_animation_async", name, sprite.sprite_frames, sprite.animation):
				# Keep drawing the current pose instead of freezing the main thread
				# for a 100-280ms synchronous image verification/decode.
				return
			_clear_pending_async_animation()
		else:
			character_service.call("ensure_animation_loaded", name, sprite.sprite_frames)
	if not sprite.sprite_frames.has_animation(name):
		event_bus.publish(&"animation.missing", {"name": name, "source": source})
		return
	var profile := OS.get_environment("OCP_QA_DEEP_PROFILE") == "1"
	var profile_start := Time.get_ticks_usec() if profile else 0
	sprite.play(name)
	_clear_pending_async_animation()
	if OS.get_environment("OCP_QA_BRIDGE_TRACE") == "1" and source in ["physics", "physics-transition"]:
		print("[MotionAnimationSyncQA] name=%s source=%s timestamp_ms=%.3f request_to_play_ms=%.3f" % [name,source,Time.get_ticks_usec()/1000.0,(Time.get_ticks_usec()-request_started_us)/1000.0])
	animation_measurement_sequence += 1
	var measurement_sequence := animation_measurement_sequence
	call_deferred("_measure_first_frame", name, source, request_started_us, measurement_sequence)
	var profile_play_done := Time.get_ticks_usec() if profile else 0
	if character_service != null and character_service.has_method("trim_animation_cache"):
		character_service.call("trim_animation_cache", sprite.sprite_frames, name)
	var profile_trim_done := Time.get_ticks_usec() if profile else 0
	# Warm the next native physics pose while this pose is on-screen.
	# The single background worker never blocks the animation/main loop.
	_queue_predictive_pose(name, character_service, sprite.sprite_frames, measurement_sequence)
	var profile_prefetch_done := Time.get_ticks_usec() if profile else 0
	_apply_visual_profile(name)
	print(
		"[AnimationPlayback] started=%s source=%s frames=%d loop=%s" % [
			name,
			source,
			sprite.sprite_frames.get_frame_count(name),
			sprite.sprite_frames.get_animation_loop(name),
		]
	)
	var profile_publish_start := Time.get_ticks_usec() if profile else 0
	event_bus.publish(&"animation.started", {"name": name, "source": source})
	if profile:
		var profile_end := Time.get_ticks_usec()
		print("[AnimationStartBreakdownQA] name=%s source=%s total_ms=%.3f play_ms=%.3f trim_ms=%.3f prefetch_ms=%.3f visual_log_ms=%.3f subscribers_ms=%.3f" % [name, source, (profile_end-profile_start)/1000.0, (profile_play_done-profile_start)/1000.0, (profile_trim_done-profile_play_done)/1000.0, (profile_prefetch_done-profile_trim_done)/1000.0, (profile_publish_start-profile_prefetch_done)/1000.0, (profile_end-profile_publish_start)/1000.0])

# Prefetch is advisory, never part of the synchronous playback transaction.
# A newer animation or character load invalidates a scheduled hint.
func _queue_predictive_pose(name: StringName, character_service: Variant, frames: SpriteFrames, sequence: int, skip_fall: bool = false) -> void:
	if name not in [&"climb_ready", &"hang", &"hang_left", &"hang_right", &"hang_traverse", &"fall"] and not _is_climb_route_pose(name):
		return
	if character_service == null or not is_instance_valid(character_service):
		return
	await get_tree().process_frame
	if sequence != animation_measurement_sequence or not is_instance_valid(sprite) or sprite.sprite_frames != frames or sprite.animation != name or pending_async_animation != &"" or not is_instance_valid(character_service):
		return
	var started := Time.get_ticks_usec()
	_warm_predictable_next_pose(name, character_service, skip_fall)
	if OS.get_environment("OCP_QA_DEEP_PROFILE") == "1":
		print("[PredictivePoseWorkQA] name=%s duration_ms=%.3f" % [name, (Time.get_ticks_usec()-started)/1000.0])


func _is_climb_route_pose(name: StringName) -> bool:
	return str(name).begins_with("climb_up") or str(name).begins_with("climb_down") or name == &"climb" or name == &"climbing"

func _warm_predictable_next_pose(current: StringName, character_service: Variant, skip_fall: bool = false) -> void:
	if OS.get_environment("OCP_QA_PREDICTIVE_ANIMATION") == "0" \
	or character_service == null \
	or not character_service.has_method("threaded_animation_decode_enabled") \
	or not character_service.call("threaded_animation_decode_enabled") \
	or not character_service.has_method("prefetch_animation") \
	or not is_instance_valid(sprite) or sprite.sprite_frames == null:
		return
	var next_pose: StringName = &""
	match current:
		&"climb_ready": next_pose = &"climb_up"
		&"hang", &"hang_left", &"hang_right", &"hang_traverse":
			# Preserve emergency Fall priority, then use remaining Hang dwell
			# to prepare Land inside the existing temporary cache allowance.
			next_pose = &"land" if sprite.sprite_frames.has_animation(&"fall") else &"fall"
		&"fall": next_pose = &"land"
	if _is_climb_route_pose(current):
		# Gravity can interrupt a climb before Hang is ever entered. Prepare
		# the emergency pose first, then Hang on worker completion. No Physics wait.
		next_pose = &"fall" if not skip_fall and not sprite.sprite_frames.has_animation(&"fall") else &"hang"
	if next_pose == &"" or sprite.sprite_frames.has_animation(next_pose):
		return
	# Only a hint: physics remains authoritative and may choose another state.
	character_service.call("prefetch_animation", next_pose, sprite.sprite_frames, current, "qa:route-next")


func _measure_first_frame(name: StringName, source: String, request_started_us: int, sequence: int) -> void:
	await get_tree().process_frame
	if sequence != animation_measurement_sequence:
		return
	if not is_instance_valid(sprite) or sprite.animation != name:
		return
	var first_frame_ms := float(Time.get_ticks_usec() - request_started_us) / 1000.0
	event_bus.publish(&"animation.first_frame_measured", {
		"name": name,
		"source": source,
		"firstFrameMs": first_frame_ms,
		"frame": sprite.frame,
	})


func _apply_visual_profile(name: StringName) -> void:
	if not is_instance_valid(sprite):
		return
	# Native presentation scale is owned exclusively by CharacterController.
	# It fits the canonical idle alpha bounds to the native canvas, applies DPI
	# compensation and the user's presentation-size preset, then repositions the
	# visual bounds on every animation.started event. Reapplying a legacy
	# base/profile scale here fights that fitted value and makes the companion
	# jump back to a different size whenever an animation changes.
	if context != null and bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	var profiles: Dictionary = context.character.get("visual_profiles", {})
	var profile: Dictionary = profiles.get(str(name), {})
	var base_scale := float(context.character.get("scale", 0.6))
	var profile_scale := clampf(float(profile.get("scale", 1.0)), 0.25, 2.0)
	sprite.scale = Vector2.ONE * base_scale * profile_scale

func _on_animation_finished() -> void:
	if not is_instance_valid(sprite):
		return
	var finished: StringName = sprite.animation
	event_bus.publish(&"animation.finished", {"name": finished})
	if presentation_lock and finished == presentation_animation:
		_clear_presentation_owner()
		# Physics was intentionally suppressed during the presentation clip.
		# Return to a stable visual pose without allowing a stale physics event to
		# immediately overwrite the presentation animation.
		if not ai_thinking:
			_play_animation(&"idle", "presentation-finished")
