extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const AiServiceScript = preload("res://scripts/runtime_v3/services/ai_service.gd")
const EmbodimentScript = preload("res://scripts/runtime_v3/controllers/embodiment_controller.gd")


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var ai := AiServiceScript.new()
	var embodiment := EmbodimentScript.new()
	var services := Node.new()
	var state_machine := Node.new()
	for node in [context, bus, ai, embodiment, services, state_machine]:
		holder.add_child(node)
	context.update_settings({"language": "en"})
	context.update_character({"soul_profile": {"traits": {"energy": 0.8}}})
	ai.configure(context, bus)
	embodiment.configure(context, bus, services, state_machine)
	embodiment.start()

	var events: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)}))

	# Physics owns the body before semantic metadata arrives.
	bus.publish(&"character.physics_moved", {
		"companionId": "default",
		"movementState": "walking",
		"surfaceKind": "desktop_floor",
	})
	ai._on_provider_response_completed({
		"message_id": "semantic-1",
		"text": "That sounds exciting!",
		"request": {"prompt": "I finally finished it", "source": "user"},
		"provider_id": "openai-compatible",
		"semantic_emotion": {
			"emotion": "excited",
			"intensity": 0.72,
			"gesture": "wave",
			"source": "provider-structured-output",
		},
	})

	var emotion_payload := _last_payload(events, &"emotion.changed")
	var response_payload := _last_payload(events, &"ai.response_received")
	var candidate := _last_payload(events, &"embodiment.gesture_candidate")
	var state := embodiment.snapshot()
	var semantic_ok := str(emotion_payload.get("emotion", "")) == "excited" \
		and is_equal_approx(float(emotion_payload.get("intensity", 0.0)), 0.72) \
		and str(emotion_payload.get("gestureSuggestion", "")) == "wave" \
		and str(response_payload.get("text", "")) == "That sounds exciting!"
	var arbitration_ok := str(state.get("mode", "")) == "moving" \
		and str(state.get("emotion", "")) == "excited" \
		and is_equal_approx(float(state.get("emotionIntensity", 0.0)), 0.72) \
		and str(candidate.get("gesture", "")) == "wave" \
		and not bool(candidate.get("eligible", true)) \
		and bool(candidate.get("requiresBehaviorApproval", false)) \
		and _topic_count(events, &"animation.requested") == 0

	# Invalid model metadata must be normalized rather than forwarded as a new
	# action/emotion vocabulary.
	ai._on_provider_response_completed({
		"message_id": "semantic-2",
		"text": "Still safe.",
		"request": {"prompt": "test", "source": "user"},
		"provider_id": "openai-compatible",
		"semantic_emotion": {"emotion": "execute-shell", "intensity": 9.0, "gesture": "delete-files"},
	})
	var invalid_payload := _last_payload(events, &"emotion.changed")
	var validation_ok := str(invalid_payload.get("emotion", "")) == "neutral" \
		and is_equal_approx(float(invalid_payload.get("intensity", -1.0)), 1.0) \
		and str(invalid_payload.get("gestureSuggestion", "invalid")) == ""

	var ok := semantic_ok and arbitration_ok and validation_ok
	print("[SEMANTIC-EMOTION] semantic=", semantic_ok, " arbitration=", arbitration_ok, " validation=", validation_ok, " ok=", ok)
	embodiment.stop()
	holder.free()
	await process_frame
	quit(0 if ok else 1)


func _last_payload(events: Array[Dictionary], topic: StringName) -> Dictionary:
	for index in range(events.size() - 1, -1, -1):
		var entry: Dictionary = events[index]
		if entry.get("topic") == topic:
			return entry.get("payload", {})
	return {}


func _topic_count(events: Array[Dictionary], topic: StringName) -> int:
	var count := 0
	for entry in events:
		if entry.get("topic") == topic:
			count += 1
	return count
