extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const VoiceInputServiceScript = preload("res://scripts/runtime_v3/services/voice_input_service.gd")


class FakeBridge:
	extends Node
	signal asr_ready(session_id: String, provider_id: String, model_id: String, sample_rate: int)
	signal asr_interim(session_id: String, text: String)
	signal asr_final(session_id: String, text: String)
	signal asr_turn_complete(session_id: String)
	signal asr_interrupted(session_id: String)
	signal asr_error(session_id: String, reason_code: String)
	signal asr_closed(session_id: String)

	var vad_codes: Array[int] = [0, 1, 2, 3]
	var starts: Array[Dictionary] = []
	var audio: Array[Dictionary] = []
	var ends: Array[String] = []
	var echo_guard_changes: Array[bool] = []
	var noise_floor_changes: Array[float] = []
	var reset_count := 0

	func voice_vad_reset() -> void:
		reset_count += 1

	func voice_vad_set_echo_guard(enabled: bool) -> void:
		echo_guard_changes.append(enabled)

	func voice_vad_set_noise_floor(noise_floor: float) -> bool:
		noise_floor_changes.append(noise_floor)
		return true

	func voice_vad_process_pcm16(_pcm: PackedByteArray) -> int:
		if vad_codes.is_empty():
			return 0
		return vad_codes.pop_front()

	func request_asr_start(session_id: String, language_codes: PackedStringArray) -> bool:
		starts.append({"session_id": session_id, "languages": Array(language_codes)})
		return true

	func request_asr_audio(session_id: String, pcm: PackedByteArray, sample_rate: int) -> bool:
		audio.append({"session_id": session_id, "bytes": pcm.size(), "sample_rate": sample_rate})
		return true

	func request_asr_end(session_id: String) -> bool:
		ends.append(session_id)
		return true


var events: Array[Dictionary] = []


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := VoiceInputServiceScript.new()
	var bridge := FakeBridge.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(service)
	holder.add_child(bridge)
	context.update_settings({"language": "th"})
	bus.event_published.connect(func(topic: StringName, payload: Dictionary):
		events.append({"topic": topic, "payload": payload.duplicate(true)}))
	service.configure(context, bus)
	service.start()
	service.bind_bridge(bridge)
	bus.publish(&"tts.started", {"message_id": "msg-echo"})
	bus.publish(&"tts.finished", {"message_id": "msg-echo"})
	var tail_remaining_ms := service.post_tts_echo_guard_until_ms - Time.get_ticks_msec()
	var post_tts_tail_ok := service._post_tts_echo_tail_active() \
		and tail_remaining_ms >= 500 \
		and tail_remaining_ms <= 550
	# The microphone pipeline below is not an echo-tail test. Expire the guarded
	# room-decay window deterministically so VAD/ASR assertions exercise the
	# normal listening path without a real 550 ms sleep.
	service.post_tts_echo_guard_until_ms = Time.get_ticks_msec() - 1
	service._tick_post_tts_echo_tail()

	# Physical RC8 showed that a live Qualcomm microphone can sit well above the
	# fixed VAD floor. Runtime must calibrate the current room/device before it
	# declares listening so ambient noise does not create one endless ASR turn.
	service.capture_active = true
	service.microphone_rms = 0.0
	for _index in range(service.MICROPHONE_ZERO_SIGNAL_FRAMES):
		service._collect_microphone_calibration_sample()
	var zero_signal_ok: bool = not service.microphone_calibrated \
		and service.current_input_state == "no-signal" \
		and service.current_input_reason == "microphone-zero-signal" \
		and _topic_count(&"voice.microphone_no_signal") == 1

	service.microphone_rms = 0.018
	var calibration_ready := false
	for _index in range(service.MICROPHONE_CALIBRATION_FRAMES):
		calibration_ready = service._collect_microphone_calibration_sample()
	var calibration_ok: bool = calibration_ready \
		and not service.microphone_zero_signal_reported \
		and service.microphone_calibrated \
		and absf(service.microphone_noise_floor - 0.018) < 0.0001 \
		and not bridge.noise_floor_changes.is_empty() \
		and absf(bridge.noise_floor_changes.back() - 0.018) < 0.0001
	service.capture_active = false

	var pcm := PackedByteArray([0, 0, 1, 0, 2, 0, 1, 0])
	service._handle_pcm16_frame(pcm) # silence -> pre-roll only
	service._handle_pcm16_frame(pcm) # speech start -> ASR start + pre-roll flush
	service._handle_pcm16_frame(pcm) # active -> audio
	service._handle_pcm16_frame(pcm) # speech end -> tail + ASR end

	var session_id := str(bridge.starts[0].get("session_id", "")) if not bridge.starts.is_empty() else ""
	# Final transcription is asynchronous. A second VAD speech-start before the
	# provider Final must not open another Gemini ASR session and starve the first.
	bridge.vad_codes = [1, 2, 3]
	service._handle_pcm16_frame(pcm)
	service._handle_pcm16_frame(pcm)
	service._handle_pcm16_frame(pcm)
	var single_flight_ok := bridge.starts.size() == 1 \
		and service.pending_asr_final_session_id == session_id \
		and service.current_input_state == "transcribing"
	bridge.asr_ready.emit(session_id, "gemini-live", "gemini-3.5-transcribe-live", 16000)
	bridge.asr_interim.emit(session_id, "สวัส")
	bridge.asr_final.emit(session_id, "สวัสดีครับ")
	# Gemini Live Transcription may omit turnComplete after the finalized input
	# transcription. Final must therefore complete the utterance on its own.
	bridge.asr_final.emit(session_id, "สวัสดีครับ")
	bridge.asr_turn_complete.emit(session_id)
	# Voice Final is now stitched through the 500 ms logical-utterance grace
	# window. Advance it deterministically so this smoke asserts the committed
	# prompt rather than relying on wall-clock sleep.
	service.pending_voice_commit_deadline_ms = Time.get_ticks_msec() - 1
	service._tick_pending_voice_commit()

	var start_ok: bool = bridge.starts.size() == 1 \
		and not session_id.is_empty() \
		and bridge.starts[0].get("languages", []) == ["th-TH", "en-US"]
	var audio_ok := bridge.audio.size() == 4 \
		and bridge.audio.all(func(entry: Dictionary) -> bool:
			return str(entry.get("session_id", "")) == session_id \
				and int(entry.get("sample_rate", 0)) == 16000 \
				and int(entry.get("bytes", 0)) == pcm.size())
	var end_ok := bridge.ends == [session_id] and service.active_session_id.is_empty()
	var speech_started := _topic_payload(&"voice.user_speech_started")
	var pre_roll_ok := int(speech_started.get("pre_roll_frames", 0)) == 4 \
		and int(speech_started.get("pre_roll_ms", 0)) == 80
	var barge_in_ok := _topic_count(&"voice.user_speech_started") == 1
	var interim_ok: bool = _topic_payload(&"voice.transcript_interim").get("text", "") == "สวัส"
	var final_ok: bool = _topic_payload(&"voice.transcript_final").get("text", "") == "สวัสดีครับ" \
		and service.pending_asr_final_session_id.is_empty()
	var prompt := _topic_payload(&"ai.prompt_requested")
	var prompt_ok := _topic_count(&"ai.prompt_requested") == 1 \
		and str(prompt.get("prompt", "")) == "สวัสดีครับ" \
		and str(prompt.get("source", "")) == "voice-asr" \
		and str(prompt.get("voice_session_id", "")) == session_id \
		and not prompt.has("capability") \
		and not prompt.has("granted_capabilities") \
		and not prompt.has("tool") \
		and not prompt.has("tools")
	var ready_ok: bool = _topic_payload(&"voice.asr_ready").get("model_id", "") == "gemini-3.5-transcribe-live"
	var input_latency := _topic_payload(&"voice.input_latency_measured")
	var input_latency_ok := str(input_latency.get("mode", "")) == "streaming-asr" \
		and str(input_latency.get("milestone", "")) == "first-transcript" \
		and int(input_latency.get("pre_roll_ms", 0)) == 80 \
		and int(input_latency.get("first_transcript_ms", -1)) >= 0
	var echo_guard_ok := bridge.echo_guard_changes == [false, true, false]
	# A provider may send callbacks after the 10s final timeout has erased
	# its session ownership. They must not be interpreted as the new voice turn.
	var prompts_before_stale := _topic_count(&"ai.prompt_requested")
	var reset_before_stale := bridge.reset_count
	service.active_session_id = "new-voice-turn"
	service.asr_session_modes["new-voice-turn"] = "voice"
	bridge.asr_ready.emit("expired-voice-turn", "gemini-live", "gemini-3.5-transcribe-live", 16000)
	bridge.asr_interim.emit("expired-voice-turn", "old interim")
	bridge.asr_final.emit("expired-voice-turn", "old final must not be submitted")
	bridge.asr_turn_complete.emit("expired-voice-turn")
	bridge.asr_error.emit("expired-voice-turn", "late-network-error")
	bridge.asr_closed.emit("expired-voice-turn")
	service._tick_pending_voice_commit()
	var stale_callback_ok := _topic_count(&"ai.prompt_requested") == prompts_before_stale \
		and service.pending_voice_commit_text.is_empty() \
		and service.active_session_id == "new-voice-turn" \
		and bridge.reset_count == reset_before_stale \
		and service.asr_session_modes.has("new-voice-turn")
	service.active_session_id = ""
	service.asr_session_modes.erase("new-voice-turn")
	var ok: bool = post_tts_tail_ok and zero_signal_ok and calibration_ok and start_ok and audio_ok and end_ok and single_flight_ok and pre_roll_ok and barge_in_ok and interim_ok and final_ok and prompt_ok and ready_ok and input_latency_ok and echo_guard_ok and stale_callback_ok
	print("[VOICE-INPUT] post_tts_tail=", post_tts_tail_ok, " zero_signal=", zero_signal_ok, " calibration=", calibration_ok, " start=", start_ok, " audio=", audio_ok, " end=", end_ok, " single_flight=", single_flight_ok, " pre_roll=", pre_roll_ok, " pre_roll_ms=", speech_started.get("pre_roll_ms", 0), " barge_in=", barge_in_ok, " interim=", interim_ok, " final=", final_ok, " prompt=", prompt_ok, " ready=", ready_ok, " input_latency=", input_latency_ok, " echo_guard=", echo_guard_ok, " stale_callback=", stale_callback_ok, " ok=", ok)
	service.stop()
	holder.free()
	quit(0 if ok else 1)


func _topic_count(topic: StringName) -> int:
	var count := 0
	for entry in events:
		if entry.get("topic") == topic:
			count += 1
	return count


func _topic_payload(topic: StringName) -> Dictionary:
	for entry in events:
		if entry.get("topic") == topic:
			return entry.get("payload", {})
	return {}
