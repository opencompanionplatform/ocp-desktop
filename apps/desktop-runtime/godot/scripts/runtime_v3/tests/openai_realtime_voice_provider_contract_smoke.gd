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
	signal live_voice_ready(session_id: String, model_id: String, input_sample_rate: int, output_sample_rate: int)
	signal live_voice_input_transcript(session_id: String, text: String)
	signal live_voice_output_transcript(session_id: String, text: String)
	signal live_voice_audio_chunk(session_id: String, audio: PackedByteArray, sample_rate: int)
	signal live_voice_turn_complete(session_id: String)
	signal live_voice_interrupted(session_id: String)
	signal live_voice_error(session_id: String, reason_code: String)
	signal live_voice_closed(session_id: String)

	var starts: Array[Dictionary] = []
	var closes: Array[String] = []

	func request_live_voice_start_with_provider(session_id: String, instruction: String, provider_id: String) -> bool:
		starts.append({"session_id": session_id, "instruction": instruction, "provider_id": provider_id})
		return true

	func request_live_voice_activity_start(_session_id: String) -> bool:
		return true

	func request_live_voice_audio(_session_id: String, _pcm: PackedByteArray, _sample_rate: int) -> bool:
		return true

	func request_live_voice_activity_end(_session_id: String) -> bool:
		return true

	func request_live_voice_close(session_id: String) -> bool:
		closes.append(session_id)
		return true

	func voice_vad_reset() -> void:
		pass

	func voice_vad_set_echo_guard(_enabled: bool) -> void:
		pass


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
	context.update_settings({
		"language": "en",
		"chat_voice_mode": "live-voice",
		"live_voice_provider_id": "openai-realtime",
	})
	service.configure(context, bus)
	service.start()
	service.bind_bridge(bridge)
	service.capture_active = true
	service._start_live_session()

	var selected_ok: bool = bridge.starts.size() == 1 \
		and str(bridge.starts[0].get("provider_id", "")) == "openai-realtime" \
		and not str(bridge.starts[0].get("session_id", "")).is_empty() \
		and not str(bridge.starts[0].get("instruction", "")).is_empty()
	var secret_boundary_ok := false
	if not bridge.starts.is_empty():
		secret_boundary_ok = not bridge.starts[0].has("credential") \
			and not bridge.starts[0].has("api_key") \
			and not bridge.starts[0].has("access_token")

	context.update_settings({"live_voice_provider_id": "invalid-provider"})
	var default_ok: bool = service._live_voice_provider_id() == "gemini-live"
	var ok: bool = selected_ok and secret_boundary_ok and default_ok
	print("[OPENAI-REALTIME-VOICE] selected=", selected_ok, " secret_boundary=", secret_boundary_ok, " invalid_defaults_gemini=", default_ok, " ok=", ok)

	service.capture_active = false
	service.stop()
	holder.free()
	quit(0 if ok else 1)
