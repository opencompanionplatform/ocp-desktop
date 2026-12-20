extends SceneTree

const NativeHostLifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")


class FakeContext:
	extends Node
	var runtime_config: Dictionary = {
		"native_presentation_enabled": true,
	}
	var settings: Dictionary = {}
	var character: Dictionary = {
		"presentation_scale": 1.0,
	}


func _initialize() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := FakeContext.new()
	var bus := EventBusScript.new()
	var lifecycle = NativeHostLifecycleScript.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(lifecycle)
	lifecycle.context = context
	lifecycle.event_bus = bus
	lifecycle.host_token = "native-pet-mini-voice-contract"
	var command_path := ProjectSettings.globalize_path("user://native-pet-mini-voice-contract.json")
	lifecycle.ui_command_path = command_path
	DirAccess.remove_absolute(command_path)

	var topics: Array[StringName] = []
	bus.event_published.connect(func(topic: StringName, _payload: Dictionary) -> void:
		topics.append(topic)
	)

	lifecycle._handle_native_menu_item("voice-toggle")
	var start_requested := topics.has(&"voice.input_start_requested")

	lifecycle._on_voice_input_state_changed({
		"state": "listening",
		"capture_active": true,
		"mode": "voice",
	})
	var payload: Dictionary = {}
	var file := FileAccess.open(command_path, FileAccess.READ)
	if file != null:
		var parsed: Variant = JSON.parse_string(file.get_as_text())
		file.close()
		if parsed is Dictionary:
			payload = parsed
	payload = _voice_command(payload)
	var ack_ok := str(payload.get("status", "")) == "voice-state" \
		and bool(payload.get("capture_active", false)) \
		and str(payload.get("input_mode", "")) == "voice" \
		and str(payload.get("state", "")) == "listening"

	lifecycle._on_voice_transcript_interim({"mode": "voice", "text": "สวัสดี ทดสอบ"})
	var interim_payload := _read_payload(command_path)
	var interim_caption_ok := str(interim_payload.get("transcript", "")) == "สวัสดี ทดสอบ" \
		and not bool(interim_payload.get("transcript_final", true)) \
		and int(interim_payload.get("transcript_sequence", 0)) > 0
	var interim_sequence := int(interim_payload.get("transcript_sequence", 0))
	lifecycle._on_voice_transcript_final({"mode": "voice", "text": "สวัสดี ทดสอบไมโครโฟน 1 2 3"})
	var final_payload := _read_payload(command_path)
	var final_caption_ok := str(final_payload.get("transcript", "")) == "สวัสดี ทดสอบไมโครโฟน 1 2 3" \
		and bool(final_payload.get("transcript_final", false)) \
		and int(final_payload.get("transcript_sequence", 0)) > interim_sequence
	var final_sequence := int(final_payload.get("transcript_sequence", 0))
	lifecycle._on_voice_user_speech_started({"session_id": "next-utterance"})
	var next_utterance_payload := _read_payload(command_path)
	var next_utterance_clears_caption := str(next_utterance_payload.get("transcript", "")) == "" \
		and not bool(next_utterance_payload.get("transcript_final", true)) \
		and int(next_utterance_payload.get("transcript_sequence", 0)) > final_sequence

	topics.clear()
	lifecycle._handle_native_menu_item("voice-toggle")
	var stop_requested := topics.has(&"voice.input_stop_requested")

	lifecycle._on_voice_input_state_changed({
		"state": "off",
		"capture_active": false,
	})
	var stop_payload: Dictionary = {}
	file = FileAccess.open(command_path, FileAccess.READ)
	if file != null:
		var parsed_stop: Variant = JSON.parse_string(file.get_as_text())
		file.close()
		if parsed_stop is Dictionary:
			stop_payload = parsed_stop
	stop_payload = _voice_command(stop_payload)
	var stop_ack_ok := str(stop_payload.get("status", "")) == "voice-state" \
		and not bool(stop_payload.get("capture_active", true)) \
		and str(stop_payload.get("state", "")) == "off"

	# Chat composer dictation can own the microphone without owning Hover Voice.
	# Pressing the Hover Voice action must request a mode switch to full Voice,
	# not mistakenly stop the dictation session and leave the user with no TTS.
	lifecycle._on_voice_input_state_changed({
		"state": "speaking",
		"capture_active": true,
		"mode": "dictation",
	})
	topics.clear()
	lifecycle._handle_native_menu_item("voice-toggle")
	var dictation_switch_requested := topics.has(&"voice.input_start_requested") \
		and not topics.has(&"voice.input_stop_requested")

	lifecycle._on_voice_input_state_changed({
		"state": "permission-required",
		"capture_active": false,
		"mode": "voice",
	})
	var permission_payload: Dictionary = {}
	file = FileAccess.open(command_path, FileAccess.READ)
	if file != null:
		var parsed_permission: Variant = JSON.parse_string(file.get_as_text())
		file.close()
		if parsed_permission is Dictionary:
			permission_payload = parsed_permission
	permission_payload = _voice_command(permission_payload)
	var permission_state_ok := str(permission_payload.get("status", "")) == "voice-state" \
		and str(permission_payload.get("state", "")) == "permission-required" \
		and not bool(permission_payload.get("capture_active", true))

	topics.clear()
	lifecycle._handle_native_menu_item("voice-permission-settings")
	var permission_route_ok := topics.has(&"voice.microphone_settings_requested")

	lifecycle._on_voice_input_state_changed({"state": "listening", "capture_active": true, "mode": "voice"})
	lifecycle._on_ai_thinking_started({})
	# Mic meter/listening updates continue while the LLM is thinking. They must
	# not visually demote the Hover state back to Listening.
	lifecycle._on_voice_input_state_changed({"state": "listening", "capture_active": true, "mode": "voice"})
	var thinking_ok := _read_presentation_state(command_path) == "thinking"
	lifecycle._on_tts_started({})
	var companion_speaking_ok := _read_presentation_state(command_path) == "companion-speaking"
	lifecycle._on_voice_live_interrupted({"local": true})
	var barge_in_ok := _read_presentation_state(command_path) == "barge-in"
	lifecycle._on_tts_terminal({})
	var restored_listening_ok := _read_presentation_state(command_path) == "listening"
	lifecycle._on_voice_user_speech_started({})
	var user_speaking_ok := _read_presentation_state(command_path) == "user-speaking"

	# A Cloud transport failure must retain its reason; the native caption and
	# menu must not mislabel it as a microphone hardware/permission failure.
	lifecycle._on_voice_input_state_changed({
		"state": "degraded", "reason": "live-voice-connect-failed",
		"capture_active": true, "mode": "voice",
	})
	var cloud_failure := _read_payload(command_path)
	var cloud_reason_ok := str(cloud_failure.get("reason", "")) == "live-voice-connect-failed" \
		and str(cloud_failure.get("presentation_state", "")) == "error"
	lifecycle._on_voice_input_state_changed({
		"state": "permission-required", "reason": "microphone-permission-required",
		"capture_active": false, "mode": "voice",
	})
	var microphone_failure := _read_payload(command_path)
	var microphone_reason_ok := str(microphone_failure.get("reason", "")) == "microphone-permission-required" \
		and str(microphone_failure.get("presentation_state", "")) == "permission-required"

	var lifecycle_ok := thinking_ok and companion_speaking_ok and barge_in_ok and restored_listening_ok and user_speaking_ok \
		and cloud_reason_ok and microphone_reason_ok
	var ok := start_requested and ack_ok and interim_caption_ok and final_caption_ok \
		and next_utterance_clears_caption \
		and stop_requested and stop_ack_ok and dictation_switch_requested \
		and permission_state_ok and permission_route_ok and lifecycle_ok
	print("[PET-MINI-VOICE] start=", start_requested,
		" runtime_ack=", ack_ok,
		" interim_caption=", interim_caption_ok,
		" final_caption=", final_caption_ok,
		" next_utterance_clears_caption=", next_utterance_clears_caption,
		" stop=", stop_requested,
		" stop_ack=", stop_ack_ok,
		" dictation_switch=", dictation_switch_requested,
		" permission_state=", permission_state_ok,
		" permission_route=", permission_route_ok,
		" lifecycle=", lifecycle_ok,
		" ok=", ok)
	DirAccess.remove_absolute(command_path)
	holder.queue_free()
	quit(0 if ok else 1)


func _read_payload(command_path: String) -> Dictionary:
	var file := FileAccess.open(command_path, FileAccess.READ)
	if file == null:
		return {}
	var parsed: Variant = JSON.parse_string(file.get_as_text())
	file.close()
	return _voice_command(parsed as Dictionary) if parsed is Dictionary else {}


func _voice_command(snapshot: Dictionary) -> Dictionary:
	for command in snapshot.get("commands", []):
		if command is Dictionary and str(command.get("status", "")) == "voice-state":
			return command
	return snapshot if str(snapshot.get("status", "")) == "voice-state" else {}


func _read_presentation_state(command_path: String) -> String:
	return str(_read_payload(command_path).get("presentation_state", ""))
