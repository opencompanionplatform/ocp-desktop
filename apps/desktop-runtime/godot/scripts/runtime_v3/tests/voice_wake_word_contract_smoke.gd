extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const VoiceInputServiceScript = preload("res://scripts/runtime_v3/services/voice_input_service.gd")


class FakeWakeBridge:
	extends Node

	var detect_next := false
	var vad_reset_count := 0
	var wake_reset_count := 0
	var wake_disable_count := 0

	func voice_vad_reset() -> void:
		vad_reset_count += 1

	func voice_vad_set_echo_guard(_enabled: bool) -> void:
		pass

	func voice_vad_process_pcm16(_pcm: PackedByteArray) -> int:
		return 0

	func request_asr_start(_session_id: String, _language_codes: PackedStringArray) -> bool:
		return true

	func request_asr_audio(_session_id: String, _pcm: PackedByteArray, _sample_rate: int) -> bool:
		return true

	func request_asr_end(_session_id: String) -> bool:
		return true

	func voice_wake_word_configure(_model_dir: String) -> bool:
		return true

	func voice_wake_word_process_pcm16(_pcm: PackedByteArray) -> String:
		if detect_next:
			detect_next = false
			return JSON.stringify({"ok": true, "detected": true, "keyword": "Hey OCP", "startTimeSeconds": 0.1})
		return JSON.stringify({"ok": true, "detected": false})

	func voice_wake_word_reset() -> void:
		wake_reset_count += 1

	func voice_wake_word_disable() -> void:
		wake_disable_count += 1

	func voice_wake_word_status_json() -> String:
		return JSON.stringify({"available": true, "backend": "sherpa-onnx-offline", "error": ""})


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := VoiceInputServiceScript.new()
	var bridge := FakeWakeBridge.new()
	for node in [context, bus, service, bridge]:
		holder.add_child(node)
	service.configure(context, bus)
	service.bind_bridge(bridge)

	# Privacy-safe migration/default: wake word is opt-in and never inferred.
	context.update_settings({"language": "en"})
	var default_off := not service._wake_word_requested()
	context.update_settings({"voice_wake_word_enabled": true})
	var explicit_on := service._wake_word_requested()
	var local_model_default := service._wake_word_model_dir().ends_with("models/wake-word")
	var bridge_contract := service._bridge_supports_wake_word()

	var events: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)}))

	# Exercise the local KWS gate directly without opening a physical microphone.
	service.capture_active = true
	service.wake_word_active = true
	bridge.detect_next = true
	service._process_wake_word_frame(PackedByteArray([1, 0, 2, 0]))
	var detection := _last_payload(events, &"voice.wake_word_detected")
	var detection_ok := service.wake_word_armed \
		and service.wake_word_armed_until_ms > Time.get_ticks_msec() \
		and str(detection.get("keyword", "")) == "Hey OCP" \
		and str(detection.get("backend", "")) == "sherpa-onnx-offline" \
		and not bool(detection.get("network_used", true)) \
		and int(detection.get("arm_window_ms", 0)) == service.WAKE_WORD_ARM_WINDOW_MS \
		and bridge.vad_reset_count == 1 \
		and bridge.wake_reset_count == 1

	service._return_to_wake_word_mode("contract-smoke")
	var state := _last_payload(events, &"voice.input_state_changed")
	var rearm_ok := not service.wake_word_armed \
		and int(service.wake_word_armed_until_ms) == 0 \
		and str(state.get("state", "")) == "waiting-wake-word" \
		and str(state.get("reason", "")) == "contract-smoke" \
		and bool(state.get("capture_active", false))

	var ok := default_off and explicit_on and local_model_default and bridge_contract and detection_ok and rearm_ok
	print("[WAKE-WORD] default_off=", default_off, " explicit_on=", explicit_on, " local_model=", local_model_default, " bridge=", bridge_contract, " detection=", detection_ok, " rearm=", rearm_ok, " ok=", ok)
	service.capture_active = false
	service.wake_word_active = false
	holder.free()
	await process_frame
	quit(0 if ok else 1)


func _last_payload(events: Array[Dictionary], topic: StringName) -> Dictionary:
	for index in range(events.size() - 1, -1, -1):
		var entry: Dictionary = events[index]
		if entry.get("topic") == topic:
			return entry.get("payload", {})
	return {}
