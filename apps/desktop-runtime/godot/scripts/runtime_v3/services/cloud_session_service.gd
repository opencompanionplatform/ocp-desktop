extends "res://scripts/runtime_v3/services/runtime_service.gd"
class_name RuntimeV3CloudSessionService

## In-memory authenticated Cloud session boundary.
## Access tokens are never persisted in RuntimeContext/settings or emitted in events.

## This signal carries no bearer token or account details. Trusted Native
## Agent Host must synchronously revoke its connection-scoped session on
## logout, login switch, or token rotation. A signal alone is NOT authentication.
signal agent_authorization_invalidated(generation: int)

var _generation: int = 0
var _access_token := ""
var _user_id := ""
var _device_id := ""
var _email := ""
# Agent proof is opt-in per authenticated generation; never persisted.
var _agent_bridge: Node
var _agent_user_approved := false
var _scheduler_user_approved := false


func bind_agent_bridge(native_bridge: Node) -> void:
	# Only the trusted native GDExtension receives a token directly; never
	# forward bearer content through EventBus, settings or snapshot dictionaries.
	_agent_bridge = native_bridge


func request_agent_access() -> Dictionary:
	# UI must call this after explicit user action. Login/restore/refresh cannot
	# activate it automatically. The result means pending, not Cloud verified.
	if _scheduler_user_approved:
		return {"ok": false, "status": "scheduler-session-active"}
	if not is_signed_in() or _access_token.is_empty():
		return {"ok": false, "status": "signed-out"}
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_activate_cloud_proof"):
		return {"ok": false, "status": "native-agent-disabled"}
	if _agent_user_approved:
		return {"ok": false, "status": "already-requested"}
	_agent_user_approved = true
	var started := bool(_agent_bridge.call("agent_activate_cloud_proof", _access_token, _generation))
	if not started:
		_agent_user_approved = false
		return {"ok": false, "status": "native-agent-denied"}
	return {"ok": true, "status": "pending-cloud-verification"}


func disable_agent_access() -> void:
	_agent_user_approved = false
	_scheduler_user_approved = false
	if is_instance_valid(_agent_bridge) and _agent_bridge.has_method("agent_revoke_cloud_proof"):
		_agent_bridge.call("agent_revoke_cloud_proof")


## An explicitly user-invoked preview action, not an authorization grant.
## GDScript passes the bearer ONLY to the trusted in-process Native bridge;
## the preview output is never written into global session state or EventBus.
func request_agent_meeting_notes_protected(protected_notes: String, request_key: String = "", account_binding: String = "", use_local_model: bool = false) -> Dictionary:
	if not is_signed_in() or _access_token.is_empty():
		return {"ok": false, "status": "signed-out"}
	if not _agent_user_approved:
		return {"ok": false, "status": "agent-consent-required"}
	# This constraint binds a queued encrypted command to the exact account
	# that Electron Main observed BEFORE its explicit consent. It does not
	# authenticate the account: Kernel independently verifies HTTPS /v1/me.
	var expected_binding := ("ocp-agent-notes/1|" + _user_id + "|" + _device_id).sha256_text()
	if account_binding != expected_binding:
		return {"ok": false, "status": "account-changed"}
	if protected_notes.is_empty() or protected_notes.length() > 12000 or protected_notes.contains(" "):
		return {"ok": false, "status": "invalid-notes"}
	# Shell produces a command UUID; direct trusted native test callers may
	# use a fresh disposable value. This key is NOT a session credential.
	if request_key.is_empty():
		var bytes := Crypto.new().generate_random_bytes(16)
		if bytes.size() != 16:
			return {"ok": false, "status": "randomness-unavailable"}
		request_key = "%s-%s-%s-%s-%s" % [
			bytes.hex_encode().substr(0, 8), bytes.hex_encode().substr(8, 4),
			bytes.hex_encode().substr(12, 4), bytes.hex_encode().substr(16, 4),
			bytes.hex_encode().substr(20, 12)
		]
	var uuid_re := RegEx.new()
	if uuid_re.compile("^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$") != OK or uuid_re.search(request_key) == null:
		return {"ok": false, "status": "invalid-request-key"}
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_preview_meeting_notes"):
		return {"ok": false, "status": "task-preview-disabled"}
	var started := bool(_agent_bridge.call(
		"agent_preview_meeting_notes", _access_token, _generation, protected_notes, request_key, account_binding, use_local_model
	))
	if not started:
		return {"ok": false, "status": "task-preview-denied"}
	return {"ok": true, "status": "pending"}


## S7 QA opt-in read-only delegation. Kernel verifies task ownership through
## the Cloud-verified private pipe; no account or capability is accepted here.
func request_agent_delegation(task_id: String, child_id: String, request_key: String, operation: String) -> Dictionary:
	if not is_signed_in() or not _agent_user_approved or _access_token.is_empty() or _generation <= 0:
		return {"ok": false, "status": "agent-session-unavailable"}
	var uuid_re := RegEx.new()
	if uuid_re.compile("^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$") != OK:
		return {"ok": false, "status": "invalid-id"}
	for identifier in [task_id, child_id, request_key]:
		if uuid_re.search(identifier) == null:
			return {"ok": false, "status": "invalid-id"}
	if operation not in ["create", "inspect", "get", "cancel"]:
		return {"ok": false, "status": "unsupported-delegation-operation"}
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_preview_delegation_request"):
		return {"ok": false, "status": "delegation-preview-disabled"}
	if not bool(_agent_bridge.call("agent_preview_delegation_request", _access_token, _generation, task_id, child_id, request_key, operation)):
		return {"ok": false, "status": "delegation-preview-denied"}
	return {"ok": true, "status": "pending"}


func take_agent_delegation_result() -> String:
	if not is_signed_in() or not _agent_user_approved:
		return ""
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_take_meeting_notes_result"):
		return ""
	return str(_agent_bridge.call("agent_take_meeting_notes_result"))


func take_agent_meeting_notes_result() -> String:
	if not is_signed_in() or not _agent_user_approved:
		return ""
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_take_meeting_notes_result"):
		return ""
	return str(_agent_bridge.call("agent_take_meeting_notes_result"))



## Opt-in QA mock email: only a fixed offline proposal exists in Native Rust.
## Neither the Renderer command nor Godot can select recipient/parameters.
func request_agent_mock_email(request_key: String) -> Dictionary:
	if not is_signed_in() or _access_token.is_empty():
		return {"ok": false, "status": "signed-out"}
	if not _agent_user_approved:
		return {"ok": false, "status": "agent-consent-required"}
	var uuid_re := RegEx.new()
	if uuid_re.compile("^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$") != OK or uuid_re.search(request_key) == null:
		return {"ok": false, "status": "invalid-request-key"}
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_preview_mock_email"):
		return {"ok": false, "status": "mock-preview-disabled"}
	var started := bool(_agent_bridge.call("agent_preview_mock_email", _access_token, _generation, request_key))
	if not started:
		return {"ok": false, "status": "mock-preview-denied"}
	return {"ok": true, "status": "pending"}


func take_agent_mock_email_result() -> String:
	if not is_signed_in() or not _agent_user_approved:
		return ""
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_take_mock_email_result"):
		return ""
	return str(_agent_bridge.call("agent_take_mock_email_result"))


func agent_access_status() -> String:
	if not _agent_user_approved:
		return "disabled"
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_cloud_proof_state"):
		return "disabled"
	return str(_agent_bridge.call("agent_cloud_proof_state"))


func establish(access_token: String, user_id: String, device_id: String = "", email: String = "") -> Dictionary:
	var token := access_token.strip_edges()
	var canonical_user_id := user_id.strip_edges()
	var canonical_device_id := device_id.strip_edges()
	var canonical_email := email.strip_edges().to_lower()
	if token.is_empty() or canonical_user_id.is_empty():
		return {"ok": false, "error": "Access token and user id are required"}
	# Before emitting revocation, clear the OLD bearer so a synchronous
	# signal subscriber cannot read it during logout/account rotation.
	_access_token = ""
	_user_id = ""
	_device_id = ""
	_email = ""
	_invalidate_agent_authorization()
	_access_token = token
	_user_id = canonical_user_id
	_device_id = canonical_device_id
	_email = canonical_email
	_publish_state()
	return {"ok": true, "session": snapshot()}


func stop() -> void:
	# Release in-memory Cloud credentials and revoke Agent authorization on
	# Runtime shutdown. This is best-effort reference clearing, not a promise
	# to zeroize every Godot String allocation or OS networking buffer.
	clear()


func set_device_id(device_id: String) -> bool:
	if not is_signed_in():
		return false
	var canonical := device_id.strip_edges()
	if canonical.is_empty():
		return false
	_device_id = canonical
	_publish_state()
	return true


func clear() -> void:
	# Clear bearer before notifying listeners. An invalidation callback
	# must not be able to retrieve credentials from the old session.
	_access_token = ""
	_user_id = ""
	_device_id = ""
	_email = ""
	_invalidate_agent_authorization()
	_publish_state()


func agent_authorization_generation() -> int:
	# Diagnostic epoch only: never a capability, login proof, or session secret.
	return _generation


func _invalidate_agent_authorization() -> void:
	# Revoke before the replacement Cloud token can be established. The native
	# method synchronously joins its proof worker and drops its private pipe.
	_agent_user_approved = false
	_scheduler_user_approved = false
	if is_instance_valid(_agent_bridge) and _agent_bridge.has_method("agent_revoke_cloud_proof"):
		_agent_bridge.call("agent_revoke_cloud_proof")
	_generation += 1
	agent_authorization_invalidated.emit(_generation)


# Trusted adapter metadata, outside the frozen Kernel request body. A queued
# command from before token rotation must never inherit the replacement token.
func request_scheduler(request: Dictionary, request_id: String, account_binding: String, expected_generation: int) -> Dictionary:
	if not is_signed_in() or expected_generation != _generation or account_binding != ("ocp-scheduler/1|" + _user_id + "|" + _device_id).sha256_text():
		printerr("[SchedulerQA] runtime=CONTEXT_REJECTED")
		return {"ok": false, "status": "unavailable"}
	if not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_scheduler_start") or not _agent_bridge.has_method("agent_scheduler_submit"):
		printerr("[SchedulerQA] runtime=NATIVE_BRIDGE_UNAVAILABLE")
		return {"ok": false, "status": "unavailable"}
	var started := false
	if request.get("type", "") == "scheduler-enable":
		if request.size() != 2 or request.get("schema", "") != "ocp.agent-scheduler-command/1":
			return {"ok": false, "status": "unavailable"}
		if _scheduler_user_approved and scheduler_context().get("status", "") in ["pending", "live"]:
			printerr("[SchedulerQA] runtime=START_ALREADY_ACTIVE")
			return {"ok": false, "status": "unavailable"}
		printerr("[SchedulerQA] runtime=NATIVE_START_REQUESTED")
		started = bool(_agent_bridge.call("agent_scheduler_start", _access_token, _generation, request_id))
		printerr("[SchedulerQA] runtime=NATIVE_START_ACCEPTED" if started else "[SchedulerQA] runtime=NATIVE_START_REJECTED")
		_scheduler_user_approved = started
		_agent_user_approved = false
	elif _scheduler_user_approved:
		var wire_request := _scheduler_wire_json(request)
		if wire_request.is_empty():
			return {"ok": false, "status": "unavailable"}
		started = bool(_agent_bridge.call("agent_scheduler_submit", _generation, request_id, wire_request))
	return {"ok": started, "status": "pending" if started else "unavailable"}


func _scheduler_wire_json(request: Dictionary) -> String:
	var wire := request.duplicate(true)
	if wire.get("type", "") == "scheduler-list":
		# Godot parses JSON numbers as floats and would emit 32.0. Preserve
		# the frozen integer field without accepting truncation/coercion.
		var limit: Variant = wire.get("limit", null)
		if not (limit is int or limit is float) or not is_finite(float(limit)) or float(limit) != floor(float(limit)) or float(limit) < 1 or float(limit) > 32:
			return ""
		wire["limit"] = int(limit)
	# Revisions remain canonical strings (including u64 max), never floats.
	# Native still validates every exact key, type and bound before transport.
	return JSON.stringify(wire)


func take_scheduler_result() -> String:
	if not is_signed_in() or not _scheduler_user_approved or not is_instance_valid(_agent_bridge) or not _agent_bridge.has_method("agent_scheduler_take_result"):
		return ""
	return str(_agent_bridge.call("agent_scheduler_take_result", _generation))


func scheduler_context() -> Dictionary:
	var status := "disabled"
	if _scheduler_user_approved and is_signed_in():
		var native_status := str(_agent_bridge.call("agent_cloud_proof_state")) if is_instance_valid(_agent_bridge) and _agent_bridge.has_method("agent_cloud_proof_state") else "disabled"
		status = "live" if native_status == "verified-cloud-only" else ("pending" if native_status == "pending" else "unavailable")
	return {"generation": _generation, "status": status}


func is_signed_in() -> bool:
	return not _access_token.is_empty() and not _user_id.is_empty()


func access_token() -> String:
	return _access_token


func device_id() -> String:
	return _device_id


func snapshot() -> Dictionary:
	return {
		"signed_in": is_signed_in(),
		"user_id": _user_id,
		"device_id": _device_id,
		"email": _email,
	}


func _publish_state() -> void:
	if not is_instance_valid(event_bus):
		return
	# Deliberately excludes the bearer token.
	event_bus.publish(&"cloud.session.changed", snapshot())
