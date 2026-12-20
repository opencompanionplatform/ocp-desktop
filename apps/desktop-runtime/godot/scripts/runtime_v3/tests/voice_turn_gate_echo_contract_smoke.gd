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

	var vad_codes: Array[int] = []
	var starts: Array[String] = []
	var reset_count := 0
	var echo_guard := false
	var aec_metrics := {
		"referenceCorrelation": 0.0,
		"referenceRms": 0.0,
		"outputRms": 0.0,
	}

	func voice_vad_reset() -> void:
		reset_count += 1

	func voice_vad_set_echo_guard(enabled: bool) -> void:
		echo_guard = enabled

	func voice_vad_set_noise_floor(_noise_floor: float) -> bool:
		return true

	func voice_vad_process_pcm16(_pcm: PackedByteArray) -> int:
		return vad_codes.pop_front() if not vad_codes.is_empty() else 0

	func voice_aec_process_pcm16(pcm: PackedByteArray) -> PackedByteArray:
		return pcm

	func voice_aec_metrics_json() -> String:
		return JSON.stringify(aec_metrics)

	func request_asr_start(session_id: String, _language_codes: PackedStringArray) -> bool:
		starts.append(session_id)
		return true

	func request_asr_audio(_session_id: String, _pcm: PackedByteArray, _sample_rate: int) -> bool:
		return true

	func request_asr_end(_session_id: String) -> bool:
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
	for node in [context, bus, service, bridge]:
		holder.add_child(node)
	context.update_settings({"language": "th", "chat_voice_mode": "on-demand"})
	bus.event_published.connect(func(topic: StringName, payload: Dictionary):
		events.append({"topic": topic, "payload": payload.duplicate(true)}))
	service.configure(context, bus)
	service.start()
	service.bind_bridge(bridge)

	var pcm := PackedByteArray([1, 0, 2, 0, 1, 0, 2, 0])

	# Far-end TTS leakage can be much louder at the microphone than the original
	# digital PCM. Normalized AEC correlation is scale-independent, so a highly
	# correlated frame must be rejected before it can open a cloud ASR turn.
	bus.publish(&"tts.started", {"message_id": "tts-echo"})
	bridge.aec_metrics = {
		"referenceCorrelation": 0.91,
		"referenceRms": 0.012,
		"outputRms": 0.070,
	}
	bridge.vad_codes = [1]
	service._handle_pcm16_frame(pcm)
	var echo_suppressed := bridge.starts.is_empty() \
		and bridge.reset_count > 0 \
		and _topic_count(&"voice.echo_suppressed") == 1
	bus.publish(&"tts.finished", {"message_id": "tts-echo"})
	var tail_remaining_ms := service.post_tts_echo_guard_until_ms - Time.get_ticks_msec()
	var post_tts_tail_armed := tail_remaining_ms >= 500 \
		and tail_remaining_ms <= 550 \
		and bridge.echo_guard
	# The first speech-looking frame immediately after playback must still be
	# treated as room/speaker decay, even when it is not highly correlated.
	bridge.aec_metrics = {
		"referenceCorrelation": 0.0,
		"referenceRms": 0.0,
		"outputRms": 0.020,
	}
	bridge.vad_codes = [1]
	service._handle_pcm16_frame(pcm)
	var post_tts_tail_suppressed := bridge.starts.is_empty() \
		and _topic_count(&"voice.echo_suppressed") == 2
	# Expire the deterministic tail without sleeping 550 ms so the remaining
	# thinking-turn assertions exercise their own gate rather than the tail.
	service.post_tts_echo_guard_until_ms = Time.get_ticks_msec() - 1
	service._tick_post_tts_echo_tail()
	var post_tts_tail_released := not service._post_tts_echo_tail_active() \
		and not bridge.echo_guard

	# A noisy VAD start while the assistant is THINKING must not cancel/open a
	# replacement turn unless speech remains active long enough to be confirmed.
	bus.publish(&"ai.thinking_started", {"message_id": "thinking-1"})
	bridge.aec_metrics = {
		"referenceCorrelation": 0.0,
		"referenceRms": 0.0,
		"outputRms": 0.020,
	}
	bridge.vad_codes = [1, 3]
	service._handle_pcm16_frame(pcm)
	service._handle_pcm16_frame(pcm)
	var transient_rejected := bridge.starts.is_empty() \
		and _topic_count(&"voice.turn_candidate_rejected") == 1

	# Sustained user speech during THINK is a real replacement turn. The stronger
	# thinking gate requires eight continuing ~20 ms speech frames (~160 ms)
	# before normal ASR ownership starts and the new final transcript may replace
	# the old LLM turn.
	bridge.vad_codes = [1, 2, 2, 2, 2, 2, 2, 2, 2]
	for _frame in range(9):
		service._handle_pcm16_frame(pcm)
	var sustained_confirmed := bridge.starts.size() == 1 \
		and _topic_count(&"voice.turn_candidate_confirmed") == 1 \
		and not service.active_session_id.is_empty()

	var ok := echo_suppressed \
		and post_tts_tail_armed \
		and post_tts_tail_suppressed \
		and post_tts_tail_released \
		and transient_rejected \
		and sustained_confirmed
	print("[VOICE-TURN-GATE] echo_suppressed=", echo_suppressed,
		" post_tts_tail_armed=", post_tts_tail_armed,
		" post_tts_tail_suppressed=", post_tts_tail_suppressed,
		" post_tts_tail_released=", post_tts_tail_released,
		" transient_rejected=", transient_rejected,
		" sustained_confirmed=", sustained_confirmed,
		" ok=", ok)
	service.stop()
	holder.free()
	await process_frame
	quit(0 if ok else 1)


func _topic_count(topic: StringName) -> int:
	var count := 0
	for entry in events:
		if entry.get("topic") == topic:
			count += 1
	return count
