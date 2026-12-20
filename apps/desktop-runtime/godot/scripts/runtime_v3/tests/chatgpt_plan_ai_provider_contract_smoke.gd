extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const AdapterScript = preload("res://scripts/runtime_v3/services/chatgpt_plan_ai_provider_adapter.gd")

class FakeBridge:
	extends Node
	signal ai_response_received(message_id: String, text: String, provider_id: String, model: String, semantic_emotion_json: String)
	signal ai_response_failed(message_id: String, error: String, provider_id: String)
	var request_args: Dictionary = {}
	var credential_present := true

	func provider_credential_present(provider_id: String) -> bool:
		return credential_present and provider_id == "chatgpt-plan"

	func request_chatgpt_plan_ai(message_id: String, prompt: String, history_json: String, system_prompt: String, model: String, timeout_seconds: int, semantic_emotion_enabled: bool) -> bool:
		request_args = {
			"message_id": message_id,
			"prompt": prompt,
			"history": JSON.parse_string(history_json),
			"system_prompt": system_prompt,
			"model": model,
			"timeout_seconds": timeout_seconds,
			"semantic_emotion_enabled": semantic_emotion_enabled,
		}
		return true


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var adapter := AdapterScript.new()
	var bridge := FakeBridge.new()
	holder.add_child(context)
	holder.add_child(adapter)
	holder.add_child(bridge)
	context.update_settings({
		"ai_model": "gpt-6.1-sol",
		"ai_timeout_seconds": 45,
		"ai_semantic_emotion_enabled": true,
	})
	adapter.configure(context)
	adapter.bind_bridge(bridge)
	var started: Array[Dictionary] = []
	var completed: Array[Dictionary] = []
	adapter.stream_started.connect(func(payload: Dictionary): started.append(payload.duplicate(true)))
	adapter.response_completed.connect(func(payload: Dictionary): completed.append(payload.duplicate(true)))

	adapter.request({
		"message_id": "msg-plan-1",
		"prompt": "second question",
		"system_prompt": "be concise",
		"history": [
			{"role": "user", "text": "first question"},
			{"role": "assistant", "text": "first answer"},
		],
	})
	var request_ok: bool = bridge.request_args.get("message_id", "") == "msg-plan-1" \
		and bridge.request_args.get("model", "") == "gpt-6.1-sol" \
		and bridge.request_args.get("history", []).size() == 2 \
		and started.size() == 1
	bridge.ai_response_received.emit("msg-plan-1", "second answer", "chatgpt-plan", "gpt-6.1-sol", "")
	var response_ok: bool = completed.size() == 1 \
		and completed[0].get("text", "") == "second answer" \
		and completed[0].get("provider_id", "") == "chatgpt-plan"
	var status := adapter.status()
	var status_ok: bool = status.get("configured", false) \
		and status.get("mode", "") == "chatgpt-plan" \
		and status.get("base_url", "") == "https://api.openai.com/v1"
	var ok: bool = request_ok and response_ok and status_ok
	print("[CHATGPT-PLAN] request=", request_ok, " response=", response_ok, " status=", status_ok, " ok=", ok)
	holder.free()
	quit(0 if ok else 1)
