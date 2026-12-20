extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const VoiceInputServiceScript = preload("res://scripts/runtime_v3/services/voice_input_service.gd")

var events: Array[Dictionary] = []


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := VoiceInputServiceScript.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(service)
	service.configure(context, bus)
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})
	)

	service.capture_active = true
	service.input_mode = "dictation"
	service.transcript_parts["dictation-1"] = ["สวัสดีครับ"]
	service._complete_transcript("dictation-1")
	var dictation_final := _last_payload(&"voice.transcript_final")
	var dictation_ok: bool = str(dictation_final.get("text", "")) == "สวัสดีครับ" \
		and str(dictation_final.get("mode", "")) == "dictation" \
		and _topic_count(&"ai.prompt_requested") == 0
	var state := _last_payload(&"voice.input_state_changed")
	var state_ok: bool = str(state.get("state", "")) == "stopped" \
		and str(state.get("reason", "")) == "dictation-complete" \
		and not bool(state.get("capture_active", true)) \
		and str(state.get("mode", "")) == "dictation"

	service.input_mode = "voice"
	service.transcript_parts["voice-1"] = ["ส่งข้อความนี้"]
	service._complete_transcript("voice-1")
	# Voice finals intentionally wait for the 500 ms stitch/grace window so a
	# provider-split continuation is committed as one logical utterance. Advance
	# that deadline deterministically instead of sleeping in the contract test.
	service.pending_voice_commit_deadline_ms = Time.get_ticks_msec() - 1
	service._tick_pending_voice_commit()
	var prompt := _last_payload(&"ai.prompt_requested")
	var voice_ok: bool = _topic_count(&"ai.prompt_requested") == 1 and str(prompt.get("prompt", "")) == "ส่งข้อความนี้"

	# StopDictation must keep the cloud ASR Final timeout alive after the mic
	# closes, otherwise a stalled Gemini session blocks the next recording.
	service.input_mode = "dictation"
	service.capture_active = true
	service.pending_asr_final_session_id = "dictation-timeout"
	service.pending_asr_final_started_at_ms = 1
	service.asr_session_modes["dictation-timeout"] = "dictation"
	service._stop_capture("user-stop", false)
	var stopped_but_ticking: bool = service.is_processing() and not service.capture_active
	service._tick_pending_asr_final_timeout(service.ASR_FINAL_TIMEOUT_MS + 2)
	var timeout_state := _last_payload(&"voice.input_state_changed")
	var dictation_timeout_ok: bool = stopped_but_ticking \
		and service.pending_asr_final_session_id.is_empty() \
		and str(timeout_state.get("state", "")) == "error" \
		and _topic_count(&"voice.asr_timeout") == 1
	# A silent Hover Voice timeout after Stop must not advertise "listening".
	service.input_mode = "voice"
	service.pending_asr_final_session_id = "voice-noise"
	service.pending_asr_final_started_at_ms = 1
	service.asr_session_modes["voice-noise"] = "voice"
	service._tick_pending_asr_final_timeout(service.ASR_FINAL_TIMEOUT_MS + 2)
	var silent_stop_ok: bool = str(_last_payload(&"voice.input_state_changed").get("state", "")) == "stopped"

	var ok := dictation_ok and state_ok and voice_ok and dictation_timeout_ok and silent_stop_ok
	print("[VOICE-DICTATION] dictation=", dictation_ok, " state=", state_ok, " voice=", voice_ok,
		" stopped_timeout=", dictation_timeout_ok, " silent_stop=", silent_stop_ok, " ok=", ok)
	holder.free()
	quit(0 if ok else 1)


func _topic_count(topic: StringName) -> int:
	var count := 0
	for entry in events:
		if entry.get("topic") == topic:
			count += 1
	return count


func _last_payload(topic: StringName) -> Dictionary:
	for index in range(events.size() - 1, -1, -1):
		var entry: Dictionary = events[index]
		if entry.get("topic") == topic:
			return entry.get("payload", {})
	return {}
