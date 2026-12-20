extends SceneTree

const TTSServiceScript = preload("res://scripts/runtime_v3/services/tts_service.gd")


class FakeBus extends Node:
	func publish(_topic: StringName, _payload: Dictionary) -> void:
		pass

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
	var quiet := _pcm([128, -128, 96, -96])
	var quiet_result := service.normalize_stream_pcm_for_playback(quiet)
	var loud := _pcm([16384, -16384])
	var loud_result := service.normalize_stream_pcm_for_playback(loud)
	var silence := _pcm([0, 0])
	var silence_result := service.normalize_stream_pcm_for_playback(silence)
	# PCM that arrives before the continuous generator is initialized must be
	# retained intact and drained when playback starts; never drop early cloud
	# deltas while the active speech slot is changing.
	var speech_id := "stream-routing-contract"
	service._on_bridge_speech_audio_chunk(speech_id, quiet)
	var pending: Array = service._stream_pending_chunks.get(speech_id, [])
	var quiet_ok: bool = float(quiet_result.get("source_peak", 0.0)) > 0.0 \
		and is_equal_approx(float(quiet_result.get("gain", 0.0)), 1.0) \
		and quiet_result.get("audio", PackedByteArray()) == quiet \
		and is_equal_approx(float(quiet_result.get("output_peak", 0.0)), float(quiet_result.get("source_peak", -1.0)))
	var loud_ok: bool = is_equal_approx(float(loud_result.get("gain", 0.0)), 1.0) \
		and loud_result.get("audio", PackedByteArray()) == loud \
		and is_equal_approx(float(loud_result.get("output_peak", 0.0)), 0.5)
	var silence_ok: bool = is_equal_approx(float(silence_result.get("gain", 0.0)), 1.0) \
		and is_equal_approx(float(silence_result.get("output_peak", 1.0)), 0.0)
	var routing_ok: bool = pending.size() == 1 \
		and pending[0] is PackedByteArray \
		and (pending[0] as PackedByteArray) == quiet
	# The gain regression does not create a real AudioStreamGenerator here:
	# Godot's headless Dummy driver retains its playback object until engine exit.
	# Generator lifecycle is covered by the TTS service contracts; this contract
	# owns the distortion invariant: provider PCM stays untouched and mixer gain
	# stays at unity (0 dB).
	var output_gain_ok: bool = is_equal_approx(float(service.STREAM_OUTPUT_GAIN_DB), 0.0)
	# Production regression: low-level Gemini speech gets bounded speech-scoped
	# amplification, while loud speech is never amplified and has no clipping.
	var quiet_gain_first: float = service._bounded_stream_output_gain("quiet-speech", 0.005)
	var quiet_gain_second: float = service._bounded_stream_output_gain("quiet-speech", 0.005)
	var quiet_boost_ok := quiet_gain_first > 1.0 and quiet_gain_second > quiet_gain_first \
		and quiet_gain_second <= service.STREAM_MAX_OUTPUT_GAIN \
		and 0.005 * quiet_gain_second <= service.STREAM_TARGET_OUTPUT_PEAK + 0.00001
	var loud_gain: float = service._bounded_stream_output_gain("quiet-speech", 0.5)
	var loud_safe_ok := is_equal_approx(loud_gain, 1.0) \
		and is_equal_approx(service._bounded_stream_output_gain("loud-speech", 0.5), 1.0)
	var silence_gain_ok := is_equal_approx(service._bounded_stream_output_gain("silence", 0.0), 1.0)
	var endpoint_fallback_ok := service._output_device_missing("USB Speaker", PackedStringArray(["Default", "Speakers"])) \
		and not service._output_device_missing("Default", PackedStringArray(["Default"])) \
		and not service._output_device_missing("Speakers", PackedStringArray(["Default", "Speakers"]))
	var windows_wav_ok := true
	if OS.get_name() == "Windows":
		var windows_speech_id := "windows-wasapi-wav-contract"
		service._start_stream_playback({"speech_id": windows_speech_id, "sample_rate": 24000})
		var wav_pcm := PackedByteArray()
		wav_pcm.resize(38400) # 800ms PCM16, enough to satisfy initial 720ms cushion
		service._push_stream_audio(windows_speech_id, wav_pcm)
		windows_wav_ok = service._stream_wav_buffers.has(windows_speech_id) \
			and not service._stream_playbacks.has(windows_speech_id) \
			and service._players.has(windows_speech_id)
		# No terminal stream event means the persistent mixer must not be
		# destroyed just because a single segment's expected end elapsed.
		var persistent_player: AudioStreamPlayer = service._players[windows_speech_id]
		service._stream_wav_segment_deadlines[windows_speech_id] = Time.get_ticks_msec() - 1
		service._process(0.0)
		windows_wav_ok = windows_wav_ok \
			and service._players.get(windows_speech_id) == persistent_player \
			and service._stream_wav_playbacks.has(windows_speech_id)
		service._cleanup_speech_state(windows_speech_id)
	var prefetch_finish_ok := true
	if OS.get_name() == "Windows":
		var prefetch_id := "windows-prefetched-finish"
		var prefetch_pcm := PackedByteArray()
		prefetch_pcm.resize(24000) # 500ms of signed 16-bit PCM
		service._on_bridge_speech_audio_chunk(prefetch_id, prefetch_pcm)
		service._on_bridge_speech_stream_finished(prefetch_id, "default", "finished")
		service._process(0.0)
		prefetch_finish_ok = service._stream_pending_finish.has(prefetch_id)
		service._start_stream_playback({"speech_id": prefetch_id, "sample_rate": 24000})
		prefetch_finish_ok = prefetch_finish_ok \
			and bool(service._stream_wav_finished.get(prefetch_id, false)) \
			and not service._stream_pending_finish.has(prefetch_id) \
			and service._players.has(prefetch_id)
		service._cleanup_speech_state(prefetch_id)
	var ok: bool = quiet_ok and loud_ok and silence_ok and routing_ok and output_gain_ok and endpoint_fallback_ok and quiet_boost_ok and loud_safe_ok and silence_gain_ok and windows_wav_ok and prefetch_finish_ok
	print("[TTS-STREAM-GAIN] adaptive_boost=", quiet_boost_ok, " loud_safe=", loud_safe_ok, " silence_safe=", silence_gain_ok, " endpoint_fallback=", endpoint_fallback_ok, " windows_wav=", windows_wav_ok, " prefetch_finish=", prefetch_finish_ok, " ok=", ok)
	service.stop()
	# The Dummy audio driver retires WAV playback objects asynchronously.
	# Give its mixer a short shutdown window before SceneTree quits so this
	# test reports actual audio-resource leaks, not a race with engine exit.
	await create_timer(0.25).timeout
	service.queue_free()
	bus.queue_free()
	await create_timer(0.25).timeout
	quit(0 if ok else 1)


func _pcm(samples: Array[int]) -> PackedByteArray:
	var result := PackedByteArray()
	result.resize(samples.size() * 2)
	for index in range(samples.size()):
		result.encode_s16(index * 2, samples[index])
	return result
