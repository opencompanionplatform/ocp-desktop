extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const ServicesScript = preload("res://scripts/runtime_v3/core/runtime_services.gd")
const OrchestratorScript = preload("res://scripts/runtime_v3/controllers/chat_session_orchestrator.gd")


class FakeAIService:
	extends Node
	var requested: Array[String] = []
	var cancelled: Array[String] = []

	func request(payload: Dictionary) -> void:
		requested.append(str(payload.get("message_id", "")))

	func cancel(message_id: String) -> void:
		cancelled.append(message_id)


var events: Array[Dictionary] = []
var bus: Node


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	bus = EventBusScript.new()
	var services := ServicesScript.new()
	var ai := FakeAIService.new()
	var orchestrator := OrchestratorScript.new()
	for node in [context, bus, services, ai, orchestrator]:
		holder.add_child(node)
	services.register_service(&"ai", ai)
	bus.event_published.connect(_record_event)
	orchestrator.configure(context, bus, services, null)
	orchestrator.start()

	bus.publish(&"ai.prompt_requested", {
		"message_id": "voice-thinking-1",
		"prompt": "first voice turn",
		"source": "voice-asr",
		"voice_session_id": "voice-session-1",
	})
	var before_false_start := events.size()
	bus.publish(&"voice.user_speech_started", {"session_id": "noise-1"})
	var false_start_events := events.slice(before_false_start)
	var thinking_guard_ok := ai.cancelled.is_empty() \
		and orchestrator._active_message_id == "voice-thinking-1" \
		and _topic_count(false_start_events, &"chat.response_interrupted") == 0 \
		and _topic_count(false_start_events, &"tts.cancel_requested") == 0

	# Once assistant audio is genuinely speaking, speech-start must still retain
	# low-latency barge-in semantics and cancel immediately.
	orchestrator._tts_pending_chunks["voice-thinking-1"] = 1
	orchestrator._tts_speaking_latched["voice-thinking-1"] = true
	var before_real_barge := events.size()
	bus.publish(&"voice.user_speech_started", {"session_id": "barge-2"})
	var barge_events := events.slice(before_real_barge)
	var cancel_payload := _first_payload(barge_events, &"tts.cancel_requested")
	var interrupted_payload := _first_payload(barge_events, &"chat.response_interrupted")
	var speaking_barge_ok := ai.cancelled == ["voice-thinking-1"] \
		and orchestrator._active_message_id.is_empty() \
		and str(cancel_payload.get("message_id", "")) == "voice-thinking-1" \
		and str(cancel_payload.get("reason", "")) == "new-user-turn" \
		and str(interrupted_payload.get("message_id", "")) == "voice-thinking-1"

	var ok := thinking_guard_ok and speaking_barge_ok
	print("[VOICE-THINKING-GUARD] thinking_guard=", thinking_guard_ok,
		" speaking_barge=", speaking_barge_ok,
		" cancelled=", ai.cancelled,
		" ok=", ok)

	orchestrator.stop()
	holder.free()
	await process_frame
	quit(0 if ok else 1)


func _record_event(topic: StringName, payload: Dictionary) -> void:
	events.append({"topic": topic, "payload": payload.duplicate(true)})


func _topic_count(source: Array, topic: StringName) -> int:
	var count := 0
	for entry_value in source:
		var entry: Dictionary = entry_value
		if entry.get("topic") == topic:
			count += 1
	return count


func _first_payload(source: Array, topic: StringName) -> Dictionary:
	for entry_value in source:
		var entry: Dictionary = entry_value
		if entry.get("topic") == topic:
			return (entry.get("payload", {}) as Dictionary).duplicate(true)
	return {}
