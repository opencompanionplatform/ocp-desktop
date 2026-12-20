extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const VoiceInputServiceScript = preload("res://scripts/runtime_v3/services/voice_input_service.gd")


func _initialize() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := VoiceInputServiceScript.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(service)
	service.configure(context, bus)

	service.capture_started_at_ms = 1000
	service.capture_frame_observed = false
	var pending_ok := service._microphone_startup_status(2499, 0) == "pending"
	var permission_ok := service._microphone_startup_status(2500, 0) == "permission-required"
	var frame_ready_ok := service._microphone_startup_status(2500, 1) == "ready"
	service.capture_frame_observed = true
	var observed_ready_ok := service._microphone_startup_status(4000, 0) == "ready"

	var published: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		published.append({"topic": topic, "payload": payload.duplicate(true)})
	)
	service.capture_active = false
	service.microphone_permission_required = true
	service._publish_state("permission-required", "windows-microphone-access")
	var last_state: Dictionary = {}
	for entry in published:
		if entry.get("topic") == &"voice.input_state_changed":
			last_state = entry.get("payload", {})
	var state_ok := str(last_state.get("state", "")) == "permission-required" \
		and str(last_state.get("reason", "")) == "windows-microphone-access" \
		and not bool(last_state.get("capture_active", true))

	var ok := pending_ok and permission_ok and frame_ready_ok and observed_ready_ok and state_ok
	print("[VOICE-MIC-PERMISSION] pending=", pending_ok,
		" permission=", permission_ok,
		" frame_ready=", frame_ready_ok,
		" observed_ready=", observed_ready_ok,
		" state=", state_ok,
		" ok=", ok)
	holder.queue_free()
	quit(0 if ok else 1)
