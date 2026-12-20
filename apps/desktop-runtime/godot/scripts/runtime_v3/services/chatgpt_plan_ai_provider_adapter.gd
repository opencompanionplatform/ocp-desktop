extends "res://scripts/runtime_v3/services/ai_provider_adapter.gd"
class_name RuntimeV3ChatGPTPlanAIProviderAdapter

## ChatGPT-plan provider. OAuth/token refresh is owned outside Godot; Runtime
## sees only a credential-present bit and routes bounded text/history to Kernel.
## Kernel resolves the current OAuth access token from the OS keystore and uses
## the public Responses API with the SIWC plan-usage contract.

signal connection_tested(payload: Dictionary)

const BASE_URL := "https://api.openai.com/v1"
const DEFAULT_MODEL := "gpt-6.1-sol"

var bridge: Node
var model := DEFAULT_MODEL
var request_timeout_seconds := 45.0
var semantic_emotion_enabled := true
var _active_message_id := ""
var _active_payload: Dictionary = {}
var _probe_message_id := ""
var _last_test_ok := false
var _last_test_message := "Not tested"


func _init() -> void:
	provider_id = "chatgpt-plan"
	display_name = "ChatGPT plan"
	# The HTTP transport is SSE, but Kernel currently projects the completed
	# neutral response to Runtime as one bounded turn.
	supports_streaming = false


func configure(runtime_context: Node) -> void:
	super.configure(runtime_context)
	if is_instance_valid(context):
		model = str(context.settings.get("ai_model", DEFAULT_MODEL)).strip_edges()
		if model.is_empty():
			model = DEFAULT_MODEL
		request_timeout_seconds = clampf(float(context.settings.get("ai_timeout_seconds", 45.0)), 5.0, 300.0)
		semantic_emotion_enabled = bool(context.settings.get("ai_semantic_emotion_enabled", true))


func configure_values(values: Dictionary) -> void:
	model = str(values.get("ai_model", model)).strip_edges()
	if model.is_empty():
		model = DEFAULT_MODEL
	request_timeout_seconds = clampf(float(values.get("ai_timeout_seconds", request_timeout_seconds)), 5.0, 300.0)
	semantic_emotion_enabled = bool(values.get("ai_semantic_emotion_enabled", semantic_emotion_enabled))


func bind_bridge(target: Node) -> void:
	if bridge == target:
		return
	_disconnect_bridge()
	bridge = target
	if not is_instance_valid(bridge):
		return
	if bridge.has_signal("ai_response_received"):
		bridge.connect("ai_response_received", Callable(self, "_on_bridge_response_received"))
	if bridge.has_signal("ai_response_failed"):
		bridge.connect("ai_response_failed", Callable(self, "_on_bridge_response_failed"))


func _exit_tree() -> void:
	_disconnect_bridge()


func request(payload: Dictionary) -> void:
	var prompt := str(payload.get("prompt", "")).strip_edges()
	var message_id := str(payload.get("message_id", "")).strip_edges()
	if prompt.is_empty() or message_id.is_empty():
		_fail_request(message_id, payload, "Prompt or message id is empty")
		return
	if model.is_empty():
		_fail_request(message_id, payload, "Select a ChatGPT-plan model first")
		return
	if not _credential_present():
		_fail_request(message_id, payload, "Connect ChatGPT and enable plan usage first")
		return
	if not _active_message_id.is_empty():
		_fail_request(message_id, payload, "ChatGPT plan is already processing another request")
		return
	if not is_instance_valid(bridge) or not bridge.has_method("request_chatgpt_plan_ai"):
		_fail_request(message_id, payload, "Secure ChatGPT-plan bridge is unavailable")
		return

	_active_message_id = message_id
	_active_payload = payload.duplicate(true)
	stream_started.emit({
		"message_id": message_id,
		"request": payload,
		"provider_id": provider_id,
	})
	var history_value: Variant = payload.get("history", [])
	var history: Array = history_value if history_value is Array else []
	var accepted := bool(bridge.call(
		"request_chatgpt_plan_ai",
		message_id,
		prompt,
		JSON.stringify(history),
		str(payload.get("system_prompt", "")),
		model,
		int(request_timeout_seconds),
		semantic_emotion_enabled
	))
	if not accepted:
		_fail_active("Kernel did not accept the ChatGPT-plan request")


func cancel(message_id: String) -> void:
	if message_id == _active_message_id:
		_fail_active("Request cancelled")


func test_connection() -> void:
	if model.is_empty() or not _credential_present():
		_last_test_ok = false
		_last_test_message = "Connect ChatGPT, enable plan usage, and select a model first."
		_emit_connection_test()
		return
	if not _active_message_id.is_empty() or not _probe_message_id.is_empty():
		_last_test_ok = false
		_last_test_message = "ChatGPT plan is busy. Try again after the current turn finishes."
		_emit_connection_test()
		return
	if not is_instance_valid(bridge) or not bridge.has_method("request_chatgpt_plan_ai"):
		_last_test_ok = false
		_last_test_message = "Secure ChatGPT-plan bridge is unavailable."
		_emit_connection_test()
		return
	_probe_message_id = "chatgpt_plan_probe_%d" % Time.get_ticks_msec()
	_last_test_message = "Testing ChatGPT plan…"
	var accepted := bool(bridge.call(
		"request_chatgpt_plan_ai",
		_probe_message_id,
		"Reply with exactly OK.",
		"[]",
		"",
		model,
		mini(int(request_timeout_seconds), 20),
		false
	))
	if not accepted:
		_probe_message_id = ""
		_last_test_ok = false
		_last_test_message = "Kernel did not accept the ChatGPT-plan connection test."
		_emit_connection_test()


func status() -> Dictionary:
	var present := _credential_present()
	return {
		"provider_id": provider_id,
		"display_name": display_name,
		"supports_streaming": supports_streaming,
		"configured": not model.is_empty() and present,
		"credential_present": present,
		"reachable": _last_test_ok,
		"mode": "chatgpt-plan",
		"base_url": BASE_URL,
		"model": model,
		"status_message": _last_test_message,
	}


func _on_bridge_response_received(message_id: String, text: String, response_provider_id: String, response_model: String, semantic_emotion_json: String = "") -> void:
	if response_provider_id.strip_edges().to_lower() != provider_id:
		return
	if message_id == _probe_message_id:
		_probe_message_id = ""
		_last_test_ok = true
		_last_test_message = "Connected to ChatGPT plan · %s" % response_model
		_emit_connection_test(response_model)
		return
	if message_id != _active_message_id:
		return
	var request_payload := _active_payload.duplicate(true)
	_active_message_id = ""
	_active_payload.clear()
	stream_delta.emit({
		"message_id": message_id,
		"delta": text,
		"text": text,
		"request": request_payload,
		"provider_id": provider_id,
	})
	var semantic_emotion: Dictionary = {}
	if not semantic_emotion_json.strip_edges().is_empty():
		var parsed_semantic: Variant = JSON.parse_string(semantic_emotion_json)
		if parsed_semantic is Dictionary:
			semantic_emotion = (parsed_semantic as Dictionary).duplicate(true)
	var completed_payload := {
		"message_id": message_id,
		"text": text,
		"request": request_payload,
		"provider_id": provider_id,
		"model": response_model,
	}
	if not semantic_emotion.is_empty():
		completed_payload["semantic_emotion"] = semantic_emotion
	response_completed.emit(completed_payload)


func _on_bridge_response_failed(message_id: String, error: String, response_provider_id: String) -> void:
	if response_provider_id.strip_edges().to_lower() != provider_id:
		return
	if message_id == _probe_message_id:
		_probe_message_id = ""
		_last_test_ok = false
		_last_test_message = error
		_emit_connection_test()
		return
	if message_id == _active_message_id:
		_fail_active(error)


func _fail_request(message_id: String, payload: Dictionary, message: String) -> void:
	response_failed.emit({
		"message_id": message_id,
		"error": message,
		"request": payload,
		"provider_id": provider_id,
	})


func _fail_active(message: String) -> void:
	var message_id := _active_message_id
	var request_payload := _active_payload.duplicate(true)
	_active_message_id = ""
	_active_payload.clear()
	_fail_request(message_id, request_payload, message)


func _emit_connection_test(response_model: String = "") -> void:
	connection_tested.emit({
		"provider_id": provider_id,
		"ok": _last_test_ok,
		"message": _last_test_message,
		"model": response_model if not response_model.is_empty() else model,
	})


func _credential_present() -> bool:
	return is_instance_valid(bridge) \
		and bridge.has_method("provider_credential_present") \
		and bool(bridge.call("provider_credential_present", provider_id))


func _disconnect_bridge() -> void:
	if not is_instance_valid(bridge):
		bridge = null
		return
	if bridge.has_signal("ai_response_received") and bridge.is_connected("ai_response_received", Callable(self, "_on_bridge_response_received")):
		bridge.disconnect("ai_response_received", Callable(self, "_on_bridge_response_received"))
	if bridge.has_signal("ai_response_failed") and bridge.is_connected("ai_response_failed", Callable(self, "_on_bridge_response_failed")):
		bridge.disconnect("ai_response_failed", Callable(self, "_on_bridge_response_failed"))
	bridge = null
