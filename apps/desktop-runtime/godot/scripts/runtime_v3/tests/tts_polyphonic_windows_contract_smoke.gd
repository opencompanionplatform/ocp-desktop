extends SceneTree

# Windows PCM regression: keep one Godot AudioStreamPlayer per Live speech.
# Schedule subsequent WAV PCM pieces before the previous one drains, rather
# than creating a new player on each 480 ms segment. No real microphone/API.
const TTSServiceScript = preload("res://scripts/runtime_v3/services/tts_service.gd")


class FakeBus extends Node:
	var reports: Array[StringName] = []
	var reference_chunks: Array[PackedByteArray] = []
	var reference_sources: Array[String] = []

	func publish(topic: StringName, payload: Dictionary) -> void:
		reports.append(topic)
		if topic == &"voice.aec_reference_pcm":
			reference_chunks.append((payload.get("audio", PackedByteArray()) as PackedByteArray).duplicate())
			reference_sources.append(str(payload.get("source", "")))

	func unsubscribe(_topic: StringName, _callback: Callable) -> void:
		pass


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var service := TTSServiceScript.new()
	var bus := FakeBus.new()
	get_root().add_child(bus)
	get_root().add_child(service)
	service.event_bus = bus

	var pcm := PackedByteArray()
	var frames := int(24000.0 * float(service.STREAM_SEGMENT_MS) / 1000.0)
	pcm.resize(frames * 2 * 3) # Three adjacent 480 ms windows.
	for sample_index in range(int(pcm.size() / 2)):
		# Nonrepeating deterministic signal; a test using constant samples
		# cannot detect an incorrect duplicate/offset at WAV boundaries.
		pcm.encode_s16(sample_index * 2, (sample_index * 37) % 22000 + 1000)

	var original := pcm.slice(0, frames * 2)
	var faded: PackedByteArray = service.fade_stream_wav_segment(original, service.STREAM_WAV_OVERLAP_MS)
	var fade_ok: bool = faded.size() == original.size() \
		and int(faded.decode_s16(0)) == 0 \
		and absf(float(faded.decode_s16(faded.size() - 2))) < 100.0 \
		and int(faded.decode_s16(2400)) == int(original.decode_s16(2400)) \
		and int(original.decode_s16(0)) == 1000 # Input PCM must stay unchanged.

	# The first streaming segment must not consume the entire available audio
	# immediately. A 240 ms cushion absorbs the measured cloud jitter while
	# keeping an already-finished short utterance eligible for immediate play.
	var prebuffer_id := "polyphonic-prebuffer-start"
	service._playback = {"speech_id": prebuffer_id, "message_id": "msg-prebuffer", "streaming": true}
	service._start_stream_playback({"speech_id": prebuffer_id, "sample_rate": 24000})
	service._push_stream_audio(prebuffer_id, pcm.slice(0, frames * 2))
	var first_segment_held: bool = not service._players.has(prebuffer_id) \
		and int((service._stream_wav_state.get(prebuffer_id, {}) as Dictionary).get("segments", -1)) == 0 \
		and (service._stream_wav_queue[prebuffer_id] as Array).size() == 1
	var cushion_frames := int(24000.0 * float(service.STREAM_WAV_INITIAL_PREBUFFER_MS - service.STREAM_SEGMENT_MS) / 1000.0)
	service._push_stream_audio(prebuffer_id, pcm.slice(frames * 2, (frames + cushion_frames) * 2))
	var first_segment_prefetched: bool = service._players.has(prebuffer_id) \
		and int((service._stream_wav_state.get(prebuffer_id, {}) as Dictionary).get("segments", -1)) == 1 \
		and int((service._stream_wav_state.get(prebuffer_id, {}) as Dictionary).get("pcm_received_bytes", 0)) == (frames + cushion_frames) * 2
	service._on_tts_cancel_requested({"speech_id": prebuffer_id, "reason": "test-cleanup"})

	var short_id := "polyphonic-finished-short"
	service._playback = {"speech_id": short_id, "message_id": "msg-short", "streaming": true}
	service._start_stream_playback({"speech_id": short_id, "sample_rate": 24000})
	service._push_stream_audio(short_id, pcm.slice(0, int(24000.0 * 0.16) * 2))
	service._on_bridge_speech_stream_finished(short_id, "default", "finished")
	var short_reply_starts: bool = service._players.has(short_id) \
		and int((service._stream_wav_state.get(short_id, {}) as Dictionary).get("segments", 0)) == 1
	service._on_tts_cancel_requested({"speech_id": short_id, "reason": "test-cleanup"})

	var speech_id := "polyphonic-continuous-one"
	service._playback = {"speech_id": speech_id, "message_id": "msg-poly-one", "streaming": true}
	service._start_stream_playback({"speech_id": speech_id, "sample_rate": 24000})
	service._push_stream_audio(speech_id, pcm)
	var state: Dictionary = service._stream_wav_state.get(speech_id, {})
	var first_player := service._players.get(speech_id) as AudioStreamPlayer
	var buffered_ok: bool = is_instance_valid(first_player) \
		and first_player.stream is AudioStreamPolyphonic \
		and service._stream_wav_playbacks.has(speech_id) \
		and int(state.get("segments", 0)) == 1 \
		and (service._stream_wav_queue[speech_id] as Array).size() == 2
	var first_id := int(state.get("last_stream_id", -1))
	var overlap_bytes := int(24000.0 * 2.0 * float(service.STREAM_WAV_OVERLAP_MS) / 1000.0)
	var second_raw: PackedByteArray = (service._stream_wav_queue[speech_id] as Array)[0]
	var overlap_ok := original.slice(original.size() - overlap_bytes) == second_raw.slice(0, overlap_bytes) \
		and second_raw.slice(overlap_bytes, overlap_bytes + 60) == pcm.slice(original.size(), original.size() + 60)
	# AEC reference must be time-paced. No 480ms far-end reference is
	# delivered when the source PCM first arrives (or duplicated by LiveInput).
	var aec_not_future := bus.reference_chunks.is_empty()
	# Make the paced-reference test independent of a headless frame happening
	# to land in the same millisecond as segment creation.
	var reference_state: Dictionary = service._stream_wav_state[speech_id]
	reference_state["reference_start_ms"] = Time.get_ticks_msec() - 25
	service._stream_wav_state[speech_id] = reference_state
	await create_timer(0.05).timeout
	service._tick_stream_wav_aec_reference(speech_id)
	# The node may have already emitted one or more frame-paced AEC callbacks
	# before this explicit tick. Validate the concatenated prefix, not callback
	# count (which depends on the host's frame scheduler).
	var reference_total := PackedByteArray()
	var reference_source_ok := true
	for index in range(bus.reference_chunks.size()):
		reference_total.append_array(bus.reference_chunks[index])
		reference_source_ok = reference_source_ok and bus.reference_sources[index] == "wav-polyphonic-played"
	print("[TTS-AEC-DETAIL] chunk_count=", bus.reference_chunks.size(),
		" bytes=", reference_total.size(), " source_ok=", reference_source_ok,
		" prefix_matches=", reference_total == original.slice(0, reference_total.size()))
	var aec_paced := reference_source_ok \
		and reference_total.size() > 0 \
		and reference_total.size() < original.size() \
		and reference_total == original.slice(0, reference_total.size())

	# Fake the segment reaching its pre-roll window without waiting on audio.
	state["end_ms"] = Time.get_ticks_msec() + service.STREAM_WAV_OVERLAP_MS - 1
	service._stream_wav_state[speech_id] = state
	service._process(0.0)
	state = service._stream_wav_state.get(speech_id, {})
	var reused_ok: bool = is_instance_valid(first_player) \
		and service._players.get(speech_id) == first_player \
		and int(state.get("segments", 0)) == 2 \
		and int(state.get("last_stream_id", -1)) != first_id \
		and int(state.get("underruns", -1)) == 0 \
		and (service._stream_wav_queue[speech_id] as Array).size() == 1

	# Barge-in cancels all overlapping tracks and pending PCM before a new turn.
	service._on_tts_cancel_requested({"speech_id": speech_id, "reason": "voice-barge-in"})
	var cancel_ok: bool = not service._players.has(speech_id) \
		and not service._stream_wav_playbacks.has(speech_id) \
		and not service._stream_wav_queue.has(speech_id) \
		and not service._stream_wav_state.has(speech_id) \
		and service._playback.is_empty()
	service._on_bridge_speech_audio_chunk(speech_id, pcm)
	var stale_chunk_ignored := not service._stream_wav_queue.has(speech_id) \
		and not service._players.has(speech_id)

	# An actual starvation/resume is recorded by deadline-based telemetry.
	var next_id := "polyphonic-recover-two"
	service._playback = {"speech_id": next_id, "message_id": "msg-poly-two", "streaming": true}
	service._start_stream_playback({"speech_id": next_id, "sample_rate": 24000})
	service._push_stream_audio(next_id, pcm.slice(0, frames * 2 * 2))
	var late_state: Dictionary = service._stream_wav_state.get(next_id, {})
	late_state["end_ms"] = Time.get_ticks_msec() - 64
	service._stream_wav_state[next_id] = late_state
	service._process(0.0)
	late_state = service._stream_wav_state.get(next_id, {})
	var gap_telemetry_ok := int(late_state.get("segments", 0)) == 2 \
		and int(late_state.get("underruns", 0)) == 1 \
		and int(late_state.get("worst_gap_ms", 0)) >= 60
	service._on_tts_cancel_requested({"speech_id": next_id, "reason": "test-cleanup"})

	# Natural terminal event must be emitted after the last audible WAV drains,
	# not when cloud synthesis finishes or a stale per-segment callback fires.
	var finish_id := "polyphonic-finish-three"
	service._live_speech_ids[finish_id] = true
	service._live_speech_sessions[finish_id] = "contract-live-session"
	service._playback = {"speech_id": finish_id, "message_id": "msg-poly-three", "streaming": true}
	service._start_stream_playback({"speech_id": finish_id, "sample_rate": 24000})
	service._push_stream_audio(finish_id, pcm.slice(0, frames * 2))
	service._on_bridge_speech_stream_finished(finish_id, "default", "finished")
	# Finishing exactly on a 480ms boundary must not replay the queued WAV's
	# last 24ms merely because its first segment was waiting in prebuffer.
	var boundary_tail_once: bool = int((service._stream_wav_state.get(finish_id, {}) as Dictionary).get("segments", 0)) == 1 \
		and (service._stream_wav_queue[finish_id] as Array).is_empty()
	var not_finished_early := service._stream_wav_state.has(finish_id) \
		and service._players.has(finish_id)
	await create_timer(0.8).timeout
	service._process(0.0)
	var finish_ok := not_finished_early and not service._stream_wav_state.has(finish_id) \
		and not service._players.has(finish_id) \
		and bus.reports.has(&"tts.finished")

	var ok: bool = fade_ok and first_segment_held and first_segment_prefetched and short_reply_starts \
		and buffered_ok and overlap_ok and boundary_tail_once and aec_not_future and aec_paced \
		and reused_ok and cancel_ok and stale_chunk_ignored and gap_telemetry_ok and finish_ok
	print("[TTS-POLYPHONIC] fade=", fade_ok, " initial_held=", first_segment_held,
		" initial_prefetched=", first_segment_prefetched, " short_reply=", short_reply_starts,
		" buffered=", buffered_ok, " no_duplicate_tail=", boundary_tail_once,
		" pcm_overlap_correct=", overlap_ok, " aec_not_future=", aec_not_future,
		" aec_paced=", aec_paced, " reused_player=", reused_ok, " cancel=", cancel_ok,
		" stale_chunk_ignored=", stale_chunk_ignored, " gap_telemetry=", gap_telemetry_ok,
		" final_drain=", finish_ok, " ok=", ok)
	service.stop()
	await create_timer(0.25).timeout
	service.queue_free()
	bus.queue_free()
	await create_timer(0.25).timeout
	quit(0 if ok else 1)
