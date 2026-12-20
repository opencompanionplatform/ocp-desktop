extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const TTSServiceScript = preload("res://scripts/runtime_v3/services/tts_service.gd")

class FakeBridge:
	extends Node
	signal speech_started(companion_id: String, speech_id: String, text: String)
	signal speech_requested(companion_id: String, speech_id: String, text: String, subtitle: bool, audio_path: String)
	signal speech_finished(speech_id: String, companion_id: String, outcome: String)
	var reports: Array[Dictionary] = []

	func request_tts(_message_id: String, _chunk_index: int, text: String, _voice: String, _provider_id: String, _model_id: String, _final_chunk: bool) -> bool:
		call_deferred("_complete_without_audio", text)
		return true

	func _complete_without_audio(text: String) -> void:
		speech_started.emit("default", "speech-contract", text)
		speech_requested.emit("default", "speech-contract", text, false, "")

	func report_speech_finished(speech_id: String, companion_id: String, outcome: String) -> void:
		reports.append({"speech_id": speech_id, "companion_id": companion_id, "outcome": outcome})
		speech_finished.emit(speech_id, companion_id, outcome)

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := TTSServiceScript.new()
	var bridge := FakeBridge.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(service)
	holder.add_child(bridge)
	var failed_payloads: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary):
		if topic == &"tts.failed":
			failed_payloads.append(payload.duplicate(true))
	)
	service.configure(context, bus)
	service.start()
	service.bind_bridge(bridge)

	bus.publish(&"tts.requested", {
		"message_id": "message-contract",
		"chunk_index": 0,
		"text": "hello",
		"final": true,
	})
	await process_frame
	await process_frame

	var zero_stream := AudioStreamWAV.new()
	zero_stream.format = AudioStreamWAV.FORMAT_16_BITS
	zero_stream.mix_rate = 16000
	zero_stream.stereo = false
	zero_stream.data = PackedByteArray()
	var valid_stream := AudioStreamWAV.new()
	valid_stream.format = AudioStreamWAV.FORMAT_16_BITS
	valid_stream.mix_rate = 16000
	valid_stream.stereo = false
	var valid_pcm := PackedByteArray()
	valid_pcm.resize(3200)
	valid_stream.data = valid_pcm
	var zero_duration_rejected := not service._is_playable_whole_clip_stream(zero_stream)
	var valid_duration_accepted := service._is_playable_whole_clip_stream(valid_stream)

	var before_credential_failure := failed_payloads.size()
	service._playback = {
		"speech_id": "credential-rejected",
		"message_id": "msg-credential-rejected",
		"route_reason": "",
		"final": true,
	}
	service._route_reasons["credential-rejected"] = "provider-credential-required"
	service._on_bridge_speech_finished("credential-rejected", "default", "tts-unavailable")
	var credential_reason_preserved := failed_payloads.size() == before_credential_failure + 1 \
		and str(failed_payloads[-1].get("reason_code", "")) == "provider-credential-required"

	var before_default_failure := failed_payloads.size()
	service._playback = {
		"speech_id": "unknown-failure",
		"message_id": "msg-unknown-failure",
		"route_reason": "",
		"final": true,
	}
	service._on_bridge_speech_finished("unknown-failure", "default", "tts-unavailable")
	var default_reason_preserved := failed_payloads.size() == before_default_failure + 1 \
		and str(failed_payloads[-1].get("reason_code", "")) == "tts-unavailable"

	var ok: bool = credential_reason_preserved and default_reason_preserved \
		and bridge.reports.size() == 1 \
		and bridge.reports[0].get("speech_id") == "speech-contract" \
		and bridge.reports[0].get("outcome") == "tts-unavailable" \
		and zero_duration_rejected \
		and valid_duration_accepted
	print("[TTS-PLAYBACK-CONTRACT] reports=", bridge.reports.size(), " outcome=", bridge.reports[0].get("outcome", "") if bridge.reports.size() > 0 else "", " zero_duration_rejected=", zero_duration_rejected, " valid_duration_accepted=", valid_duration_accepted, " credential_reason_preserved=", credential_reason_preserved, " default_reason_preserved=", default_reason_preserved, " ok=", ok)
	service.stop()
	holder.free()
	quit(0 if ok else 1)
