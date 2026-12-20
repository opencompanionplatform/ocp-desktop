extends SceneTree

# S1.1M Native Agent user-consent and CloudSession refresh/logout barrier.
# The Fake Native receives ONLY direct method calls; no token may leave on Bus.
const ServiceScript = preload("res://scripts/runtime_v3/services/cloud_session_service.gd")

class FakeBus:
	extends Node
	var events: Array[Dictionary] = []
	func publish(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})

class FakeAgentNative:
	extends Node
	var started: int = 0
	var revoked: int = 0
	var last_generation: int = 0
	var last_token: String = ""
	var statuses: Array[String] = []
	var preview_calls := 0
	var preview_result := ""
	func agent_activate_cloud_proof(token: String, generation: int) -> bool:
		if token.is_empty() or generation < 1:
			return false
		started += 1
		last_generation = generation
		last_token = token
		statuses.append("pending")
		return true
	func agent_preview_meeting_notes(token: String, generation: int, protected_notes: String, request_key: String, account_binding: String, use_local_model: bool) -> bool:
		if token != last_token or generation != last_generation or protected_notes.is_empty() or request_key.length() != 36 or account_binding.length() != 64:
			return false
		preview_calls += 1
		preview_result = "{\"ok\":true,\"payload\":{\"notes\":{\"summary\":[\"test\"]}}}"
		return true
	func agent_take_meeting_notes_result() -> String:
		var previous := preview_result
		preview_result = ""
		return previous
	func agent_revoke_cloud_proof() -> bool:
		revoked += 1
		last_token = ""
		preview_result = ""
		statuses.append("revoked")
		return true
	func agent_cloud_proof_state() -> String:
		return "pending"

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var bus := FakeBus.new()
	var service := ServiceScript.new()
	var native := FakeAgentNative.new()
	for child in [bus, service, native]:
		holder.add_child(child)
	service.configure(holder, bus)
	service.bind_agent_bridge(native)
	var before_login: Dictionary = service.request_agent_access()
	var no_auto_at_login := native.started == 0
	var a: Dictionary = service.establish("secret-cloud-account-a", "a")
	no_auto_at_login = no_auto_at_login and native.started == 0
	var account_binding := ("ocp-agent-notes/1|a|").sha256_text()
	var denied_before_consent: Dictionary = service.request_agent_meeting_notes_protected("U3VtbWFyeTpzZWNyZXQ=", "", account_binding)
	var consent: Dictionary = service.request_agent_access()
	var allowed := bool(consent.get("ok", false)) and native.started == 1 		and native.last_token == "secret-cloud-account-a" and native.last_generation == 1
	var wrong_account_notes: Dictionary = service.request_agent_meeting_notes_protected("U3VtbWFyeTpzZWNyZXQ=", "", ("ocp-agent-notes/1|b|").sha256_text())
	var task_request: Dictionary = service.request_agent_meeting_notes_protected("U3VtbWFyeTpzZWNyZXQ=", "", account_binding)
	var task_reply := service.take_agent_meeting_notes_result()
	var task_replay := service.take_agent_meeting_notes_result()
	var preview_valid := not bool(wrong_account_notes.get("ok", false)) and str(wrong_account_notes.get("status", "")) == "account-changed" and not bool(denied_before_consent.get("ok", false)) and bool(task_request.get("ok", false)) and native.preview_calls == 1 and task_reply.contains("test") and task_replay.is_empty()
	var replay: Dictionary = service.request_agent_access()
	var replay_denied := not bool(replay.get("ok", false)) and native.started == 1
	service.disable_agent_access()
	var manual_off := service.agent_access_status() == "disabled" and native.revoked == 2 and not bool(service.request_agent_meeting_notes_protected("U3VtbWFyeTp0ZXN0", "", account_binding).get("ok", false))
	var retry: Dictionary = service.request_agent_access()
	var retry_ok := bool(retry.get("ok", false)) and native.started == 2
	var rotated: Dictionary = service.establish("secret-cloud-account-rotated", "a")
	var rotation_ok := bool(rotated.get("ok", false)) and native.started == 2 		and native.last_token.is_empty() and service.agent_access_status() == "disabled"
	var switch_result: Dictionary = service.establish("secret-cloud-account-b", "b")
	var switch_ok := bool(switch_result.get("ok", false)) and native.started == 2
	service.clear()
	var logout_ok := not service.is_signed_in() and native.last_token.is_empty() 		and service.agent_access_status() == "disabled"
	var no_leak := not JSON.stringify(bus.events).contains("secret-local-note") and not JSON.stringify(bus.events).contains("secret-cloud-account-a") 		and not JSON.stringify(bus.events).contains("secret-cloud-account-rotated") 		and not JSON.stringify(bus.events).contains("secret-cloud-account-b")
	var pass_all := str(before_login.get("status", "")) == "signed-out" 		and bool(a.get("ok", false)) and no_auto_at_login and allowed and replay_denied 		and preview_valid and manual_off and retry_ok and rotation_ok and switch_ok and logout_ok and no_leak
	print("[S11M NativeConsent] no_auto=%s consent=%s replay_denied=%s manual_off=%s rotation=%s switch=%s logout=%s no_event_token=%s" % [
		str(no_auto_at_login).to_lower(), str(allowed).to_lower(), str(replay_denied).to_lower(),
		str(manual_off).to_lower(), str(rotation_ok).to_lower(), str(switch_ok).to_lower(),
		str(logout_ok).to_lower(), str(no_leak).to_lower(),
	])
	holder.queue_free()
	await process_frame
	quit(0 if pass_all else 1)
