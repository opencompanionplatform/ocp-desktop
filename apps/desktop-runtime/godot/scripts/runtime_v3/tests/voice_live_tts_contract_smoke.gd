extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const TTSServiceScript = preload("res://scripts/runtime_v3/services/tts_service.gd")

var events: Array[Dictionary] = []


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := EventBusScript.new()
	var service := TTSServiceScript.new()
	for node in [context, bus, service]:
		holder.add_child(node)
	bus.event_published.connect(func(topic: StringName, payload: Dictionary):
		events.append({"topic": topic, "payload": payload.duplicate(true)}))
	service.configure(context, bus)
	service.start()

	var speech_id := "live-session-turn-1"
	# Keep a synthetic playback slot occupied so the live request is queued rather
	# than opening a real AudioStreamGenerator on Godot's Dummy device. Generator
	# PCM behavior is already covered by tts_stream_pcm_gain_contract_smoke.gd;
	# this contract proves the new Live→TTS correlation path without device leaks.
	service._playback = {"speech_id": "blocker", "streaming": true}
	service._on_live_audio_started({
		"turn_id": speech_id,
		"speech_id": speech_id,
		"sample_rate": 24000,
	})
	var queued_ok := service._live_speech_ids.has(speech_id) \
		and service._ready.size() == 1 \
		and str(service._ready[0].get("speech_id", "")) == speech_id \
		and bool(service._ready[0].get("streaming", false))

	# Promote the queued request without starting a device player, then verify PCM
	# is retained until the real generator becomes available.
	service._playback = service._ready.pop_front()
	var pcm := PackedByteArray([1, 0, 2, 0, 3, 0, 4, 0])
	service._on_live_audio_chunk({"speech_id": speech_id, "audio": pcm})
	var chunk_ok := service._stream_pending_chunks.has(speech_id) \
		and (service._stream_pending_chunks[speech_id] as Array).size() == 1

	service._on_live_audio_finished({"speech_id": speech_id, "outcome": "finished"})
	var finish_queued_ok := service._stream_pending_finish.has(speech_id)
	service._report_speech_finished(speech_id, "default", "finished")
	var finished_ok := not service._live_speech_ids.has(speech_id) \
		and service._playback.is_empty() \
		and _topic_count(&"tts.finished") == 1 \
		and _topic_count(&"tts.failed") == 0

	var cancel_id := "live-session-turn-cancel"
	service._playback = {"speech_id": "blocker-2", "streaming": true}
	service._on_live_audio_started({"turn_id": cancel_id, "speech_id": cancel_id, "sample_rate": 24000})
	service._playback = service._ready.pop_front()
	service._on_tts_cancel_requested({"speech_id": cancel_id, "reason": "voice-barge-in"})
	var cancel_ok := not service._live_speech_ids.has(cancel_id) \
		and not service._cancelled_speech_ids.has(cancel_id) \
		and service._playback.is_empty() \
		and _topic_count(&"tts.interrupted") == 1

	# Reproduce the RC3 failure: an already-completed Live reply is queued
	# behind an older stream, so its ownership and PCM must remain intact
	# until the queued slot actually becomes playable.
	service._playback = {"speech_id": "blocking-non-live", "streaming": true}
	var pending_id := "queued-live-session-turn-1"
	service._on_live_audio_started({"session_id": "queued-live-session", "speech_id": pending_id, "turn_id": pending_id, "sample_rate": 24000})
	service._on_live_audio_chunk({"speech_id": pending_id, "audio": pcm})
	service._on_live_audio_finished({"speech_id": pending_id, "outcome": "finished"})
	service._process(0.0)
	var queued_finish_retained_ok := service._stream_pending_finish.has(pending_id) \
		and service._live_speech_ids.has(pending_id) \
		and service._ready.size() == 1 \
		and str(service._ready[0].get("speech_id", "")) == pending_id
	service._on_live_session_ended({"session_id": "queued-live-session"})
	var session_closed_cleans_ready_ok := not service._live_speech_ids.has(pending_id) \
		and not service._live_speech_sessions.has(pending_id) \
		and service._ready.is_empty() \
		and not service._stream_pending_finish.has(pending_id)
	# A new provider session may start while a previous Live stream occupies
	# _playback without ever receiving a terminal event. Clear the old slot.
	service._playback = {"speech_id": "old-live-stream", "streaming": true}
	service._live_speech_ids["old-live-stream"] = true
	service._live_speech_sessions["old-live-stream"] = "expired-live-session"
	service._cancel_live_sessions_except("replacement-session")
	var stale_session_cleared_ok := service._playback.is_empty() \
		and not service._live_speech_ids.has("old-live-stream") \
		and not service._live_speech_sessions.has("old-live-stream")
	# Arrival of the next provider session itself must cancel pending audio
	# belonging to the prior provider, without touching ordinary Chat TTS.
	service._playback = {"speech_id": "normal-tts-blocker", "streaming": true}
	service._ready.append({"speech_id": "old-queued", "streaming": true})
	service._live_speech_ids["old-queued"] = true
	service._live_speech_sessions["old-queued"] = "previous-session"
	service._on_live_audio_started({"session_id": "replacement-session", "speech_id": "new-queued", "turn_id": "new-queued", "sample_rate": 24000})
	var session_replacement_ok: bool = service._ready.size() == 1 \
		and str(service._ready[0].get("speech_id", "")) == "new-queued" \
		and not service._live_speech_ids.has("old-queued") \
		and service._live_speech_sessions.get("new-queued", "") == "replacement-session" \
		and str(service._playback.get("speech_id", "")) == "normal-tts-blocker"
	service._on_live_session_ended({"session_id": "replacement-session"})
	service._playback.clear()
	var ok: bool = queued_ok and chunk_ok and finish_queued_ok and finished_ok and cancel_ok \
		and queued_finish_retained_ok and session_closed_cleans_ready_ok \
		and stale_session_cleared_ok and session_replacement_ok
	print("[VOICE-LIVE-TTS] queued=", queued_ok, " chunk=", chunk_ok, " finish_queued=", finish_queued_ok, " finished=", finished_ok, " cancel=", cancel_ok, " queued_finish_retained=", queued_finish_retained_ok, " session_closed_cleans_ready=", session_closed_cleans_ready_ok, " stale_session_cleared=", stale_session_cleared_ok, " session_replacement=", session_replacement_ok, " ok=", ok)

	service.stop()
	holder.free()
	quit(0 if ok else 1)


func _topic_count(topic: StringName) -> int:
	var count := 0
	for entry in events:
		if entry.get("topic") == topic:
			count += 1
	return count
