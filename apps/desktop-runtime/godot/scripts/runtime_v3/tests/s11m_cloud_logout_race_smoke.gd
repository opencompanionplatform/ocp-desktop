extends SceneTree

# Sprint 1.1M security regression: stale successful Cloud responses may not
# re-login a user, persist refresh tokens or reissue grants after logout.
const AuthScript = preload("res://scripts/runtime_v3/services/cloud_auth_service.gd")
const SessionScript = preload("res://scripts/runtime_v3/services/cloud_session_service.gd")

class FakeBus:
	extends Node
	var events: Array[Dictionary] = []
	func publish(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})

class FakeBridge:
	extends Node
	var stored: int = 0
	var deleted: int = 0
	func store_cloud_refresh_token(_token: String) -> Dictionary:
		stored += 1
		return {"ok": true}
	func delete_cloud_refresh_token() -> Dictionary:
		deleted += 1
		return {"ok": true}

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var container := Node.new()
	get_root().add_child(container)
	var auth := AuthScript.new()
	var session := SessionScript.new()
	var bus := FakeBus.new()
	var bridge := FakeBridge.new()
	for item in [auth, session, bus, bridge]:
		container.add_child(item)
	session.configure(container, bus)
	auth.configure(container, bus)
	auth.bind_session(session)
	auth.bind_bridge(bridge)
	var revoked: Array[int] = []
	session.agent_authorization_invalidated.connect(func(generation: int) -> void:
		revoked.append(generation)
	)
	var seeded := session.establish("account-a-sensitive", "user-a")
	auth._operation = "refresh"
	auth._issued_handoff_grant = "private-old-grant"
	auth.sign_out()
	var signed_out_ok: bool = not session.is_signed_in() and bridge.deleted == 1 \
		and auth._operation.is_empty() and auth._issued_handoff_grant.is_empty() \
		and session.agent_authorization_generation() == 2 and revoked == [1, 2]
	# A late HTTP 200 is valid JSON but MUST NOT recreate the logged-out user.
	var successful_response := JSON.stringify({
		"accessToken": "late-access-must-never-be-used",
		"refreshToken": "late-refresh-must-never-be-stored",
		"expiresIn": 3600,
		"user": {"userId": "user-a", "email": "user@example.com"}
	}).to_utf8_buffer()
	auth._on_request_completed(HTTPRequest.RESULT_SUCCESS, 200, PackedStringArray(), successful_response)
	var stale_login_denied: bool = not session.is_signed_in() and bridge.stored == 0 \
		and session.agent_authorization_generation() == 2
	auth._operation = "issue-handoff"
	auth.sign_out()
	auth._on_request_completed(
		HTTPRequest.RESULT_SUCCESS, 200, PackedStringArray(),
		JSON.stringify({"handoff": {"grant": "H".repeat(64)}}).to_utf8_buffer()
	)
	var stale_grant_denied: bool = auth.take_issued_desktop_handoff().is_empty() \
		and not JSON.stringify(bus.events).contains("H".repeat(64))
	var no_secret_in_events: bool = not JSON.stringify(bus.events).contains("account-a-sensitive") \
		and not JSON.stringify(bus.events).contains("late-access-must-never-be-used") \
		and not JSON.stringify(bus.events).contains("late-refresh-must-never-be-stored")
	var ok: bool = bool(seeded.get("ok", false)) and signed_out_ok \
		and stale_login_denied and stale_grant_denied and no_secret_in_events
	print("[S11M LogoutRace] signed_out=%s late_login_denied=%s stale_grant_denied=%s no_secret_leak=%s" % [
		str(signed_out_ok).to_lower(), str(stale_login_denied).to_lower(),
		str(stale_grant_denied).to_lower(), str(no_secret_in_events).to_lower(),
	])
	container.queue_free()
	await process_frame
	quit(0 if ok else 1)
