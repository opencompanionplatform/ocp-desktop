extends SceneTree

const ProviderScript = preload("res://scripts/runtime_v3/services/ollama_ai_provider_adapter.gd")

var last_payload: Dictionary = {}
var last_response_payload: Dictionary = {}


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var provider := ProviderScript.new()
	holder.add_child(provider)
	provider.models_discovered.connect(func(payload: Dictionary) -> void:
		last_payload = payload.duplicate(true))
	provider.response_completed.connect(func(payload: Dictionary) -> void:
		last_response_payload = payload.duplicate(true))

	provider.model = "chat-model"
	var raw_models: Array = [{"name": provider.VOICE_MODEL_ID}]
	for index in range(20):
		raw_models.append({"name": "model-%02d" % index})
	raw_models.insert(1, {"name": "model-00"})
	raw_models.insert(2, {"name": "bad\nmodel"})
	raw_models.insert(3, {"name": ""})
	provider._on_models_discovered(
		HTTPRequest.RESULT_SUCCESS,
		200,
		PackedStringArray(),
		JSON.stringify({"models": raw_models}).to_utf8_buffer()
	)
	var models: Array = last_payload.get("models", [])
	var success_ok: bool = bool(last_payload.get("ok", false)) \
		and str(last_payload.get("provider_id", "")) == "ollama" \
		and str(last_payload.get("voice_model", "")) == provider.VOICE_MODEL_ID \
		and bool(last_payload.get("voice_model_installed", false)) \
		and models.size() == 16 \
		and models[0] == provider.VOICE_MODEL_ID \
		and models[1] == "model-00" \
		and not models.has("bad\nmodel") \
		and models.count("model-00") == 1
	var routing_ok := provider._effective_model({"source": "voice-asr"}) == provider.VOICE_MODEL_ID \
		and provider._effective_model({"source": "chat"}) == "chat-model"
	last_response_payload.clear()
	provider._active_message_id = "voice-model-contract"
	provider._active_payload = {"source": "voice-asr"}
	provider._stream_started_ms = Time.get_ticks_msec()
	provider._process_ndjson_line(JSON.stringify({"message": {"content": "ok"}, "done": true}))
	var response_model_ok := str(last_response_payload.get("model", "")) == provider.VOICE_MODEL_ID

	last_payload.clear()
	provider._on_models_discovered(
		HTTPRequest.RESULT_SUCCESS,
		200,
		PackedStringArray(),
		JSON.stringify({"models": [{"name": "gemma3:4b"}]}).to_utf8_buffer()
	)
	var missing_voice_model_ok: bool = bool(last_payload.get("ok", false)) \
		and not bool(last_payload.get("voice_model_installed", true)) \
		and str(last_payload.get("voice_model", "")) == provider.VOICE_MODEL_ID

	last_payload.clear()
	provider._on_models_discovered(
		HTTPRequest.RESULT_SUCCESS,
		200,
		PackedStringArray(),
		JSON.stringify({"models": {"unexpected": true}}).to_utf8_buffer()
	)
	var invalid_shape_ok: bool = not bool(last_payload.get("ok", true)) \
		and last_payload.get("models", []) == [] \
		and not bool(last_payload.get("voice_model_installed", true))

	var ok := success_ok and routing_ok and response_model_ok and missing_voice_model_ok and invalid_shape_ok
	print("[OLLAMA-DISCOVERY] bounded=", success_ok, " voice_routing=", routing_ok, " response_model=", response_model_ok, " missing_voice_model=", missing_voice_model_ok, " invalid_shape=", invalid_shape_ok, " ok=", ok)
	holder.queue_free()
	await process_frame
	quit(0 if ok else 1)
