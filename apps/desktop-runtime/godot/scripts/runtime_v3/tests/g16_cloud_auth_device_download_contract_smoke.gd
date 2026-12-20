extends SceneTree

const AuthScript = preload("res://scripts/runtime_v3/services/cloud_auth_service.gd")
const DeviceScript = preload("res://scripts/runtime_v3/services/cloud_device_service.gd")
const DownloadScript = preload("res://scripts/runtime_v3/services/cloud_download_service.gd")


class FakeBus:
	extends Node
	var events: Array[Dictionary] = []

	func publish(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})


class FakeRestoreBridge:
	extends Node
	var load_calls := 0

	func load_cloud_refresh_token() -> Dictionary:
		load_calls += 1
		return {"ok": false, "error": "Cloud refresh token unavailable"}


class FakeRestoreSession:
	extends Node

	func is_signed_in() -> bool:
		return false


class FakeDeviceSession:
	extends Node
	var clear_calls := 0
	var signed_in := true

	func clear() -> void:
		clear_calls += 1
		signed_in = false

	func is_signed_in() -> bool:
		return signed_in

	func access_token() -> String:
		return "access-token"

	func device_id() -> String:
		return "018f9f25-6a5d-7f31-8d5f-b3904c3b6b99"


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var auth_projection := AuthScript.project_auth_payload({
		"accessToken": "access-secret",
		"refreshToken": "refresh-secret",
		"expiresIn": 3600,
		"user": {
			"userId": "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10",
			"email": "USER@example.com",
		},
	})
	var auth_ok: bool = bool(auth_projection.get("ok", false)) \
		and str((auth_projection.get("auth", {}) as Dictionary).get("user", {}).get("email", "")) == "user@example.com" \
		and not bool(AuthScript.project_auth_payload({"accessToken": "x"}).get("ok", true)) \
		and AuthScript.is_valid_cloud_api_url("https://api.ocp.example") \
		and not AuthScript.is_valid_cloud_api_url("http://api.ocp.example")

	var transport_error_codes_ok: bool = AuthScript.classify_transport_failure(HTTPRequest.RESULT_CANT_RESOLVE, 0) == "cloud-dns-failed" \
		and AuthScript.classify_transport_failure(HTTPRequest.RESULT_CANT_CONNECT, 0) == "cloud-network-unreachable" \
		and AuthScript.classify_transport_failure(HTTPRequest.RESULT_TLS_HANDSHAKE_ERROR, 0) == "cloud-tls-failed" \
		and AuthScript.classify_transport_failure(HTTPRequest.RESULT_TIMEOUT, 0) == "cloud-timeout" \
		and AuthScript.classify_transport_failure(HTTPRequest.RESULT_SUCCESS, 407) == "cloud-proxy-auth-required" \
		and AuthScript.classify_transport_failure(HTTPRequest.RESULT_SUCCESS, 401) == "authentication-failed"
	auth_ok = auth_ok and transport_error_codes_ok

	var bus := FakeBus.new()
	var auth_service := AuthScript.new()
	get_root().add_child(bus)
	get_root().add_child(auth_service)
	auth_service.configure(null, bus)
	auth_service._operation = "issue-handoff"
	var one_time_grant := "H".repeat(64)
	auth_service._on_request_completed(
		HTTPRequest.RESULT_SUCCESS,
		200,
		PackedStringArray(),
		JSON.stringify({"handoff": {"grant": one_time_grant}}).to_utf8_buffer()
	)
	var restore_service := AuthScript.new()
	var restore_session := FakeRestoreSession.new()
	var restore_bridge := FakeRestoreBridge.new()
	get_root().add_child(restore_service)
	get_root().add_child(restore_session)
	get_root().add_child(restore_bridge)
	restore_service.configure(null, bus)
	restore_service.start()
	var restore_before_bind: bool = restore_bridge.load_calls == 0
	restore_service.bind_session(restore_session)
	var restore_after_session_only: bool = restore_bridge.load_calls == 0
	restore_service.bind_bridge(restore_bridge)
	var restore_after_all_dependencies: bool = restore_bridge.load_calls == 1
	restore_service._try_restore_session()
	var restore_idempotent: bool = restore_bridge.load_calls == 1
	var startup_restore_order_ok: bool = restore_before_bind 		and restore_after_session_only 		and restore_after_all_dependencies 		and restore_idempotent

	var handoff_events := bus.events.filter(func(entry: Dictionary) -> bool:
		return entry.get("topic", &"") == &"cloud.auth.handoff_issued"
	)
	var handoff_secret_ok: bool = handoff_events.size() == 1 		and str((handoff_events[0].get("payload", {}) as Dictionary).get("status", "")) == "succeeded" 		and not (handoff_events[0].get("payload", {}) as Dictionary).has("grant") 		and auth_service.take_issued_desktop_handoff() == one_time_grant 		and auth_service.take_issued_desktop_handoff().is_empty()

	var device_projection := DeviceScript.project_device_payload({
		"deviceId": "018f9f25-6a5d-7f31-8d5f-b3904c3b6b12",
		"installationId": "018f9f25-6a5d-7f31-8d5f-b3904c3b6b13",
		"platform": "windows",
		"runtimeVersion": "0.1.0",
		"lastSeenAt": "2026-08-26T08:00:00Z",
		"revokedAt": null,
	})
	var device_guard := DeviceScript.new()
	var device_session := FakeDeviceSession.new()
	get_root().add_child(device_guard)
	get_root().add_child(device_session)
	device_guard.configure(null, bus)
	device_guard.bind_session(device_session)
	device_guard._on_request_completed(
		HTTPRequest.RESULT_SUCCESS,
		401,
		PackedStringArray(),
		PackedByteArray()
	)
	var device_error_events := bus.events.filter(func(entry: Dictionary) -> bool:
		return entry.get("topic", &"") == &"cloud.device.updated" \
			and str((entry.get("payload", {}) as Dictionary).get("status", "")) == "error"
	)
	var device_auth_ownership_ok: bool = device_session.clear_calls == 0 \
		and device_session.is_signed_in() \
		and device_error_events.size() >= 1 \
		and int((device_error_events[-1].get("payload", {}) as Dictionary).get("responseCode", 0)) == 401

	var device_ok: bool = bool(device_projection.get("ok", false)) \
		and device_auth_ownership_ok \
		and not bool(DeviceScript.project_device_payload({
			"deviceId": "device",
			"installationId": "installation",
			"platform": "linux",
			"runtimeVersion": "0.1.0",
			"lastSeenAt": "2026-08-26T08:00:00Z",
			"revokedAt": null,
		}).get("ok", true))

	var authorization := DownloadScript.project_authorization_payload({
		"packageId": "character.sabai",
		"version": "1.2.0",
		"download": {
			"url": "https://bucket.example/character.ocp?token=short-lived",
			"expiresAt": "2026-08-26T08:02:00Z",
		},
		"integrity": {
			"sha256": "a".repeat(64),
			"signature": "base64:signature",
			"signatureKeyId": "ed25519:ocp-first-party-1",
		},
		"trust": {"domain": "marketplace-release", "bundle": "{}"},
	})
	var malformed_trust := DownloadScript.project_authorization_payload({
		"packageId": "character.sabai",
		"version": "1.2.0",
		"download": {"url": "https://bucket.example/character.ocp", "expiresAt": "2026-08-26T08:02:00Z"},
		"integrity": {"sha256": "a".repeat(64), "signature": "sig", "signatureKeyId": "ed25519:ocp-first-party-1"},
		"trust": {"domain": "local-beta", "bundle": "{}"},
	})
	var download_ok: bool = bool(authorization.get("ok", false)) \
		and DownloadScript.DEFAULT_TIMEOUT_SECONDS == 0.0 \
		and DownloadScript.DOWNLOAD_STALL_TIMEOUT_SECONDS >= 60.0 \
		and DownloadScript.MAX_DOWNLOAD_SECONDS >= 900.0 \
		and DownloadScript.DOWNLOAD_CHUNK_SIZE_BYTES >= 512 * 1024 \
		and not bool(malformed_trust.get("ok", true)) \
		and DownloadScript.is_valid_package_id("character.sabai") \
		and not DownloadScript.is_valid_package_id("../sabai") \
		and DownloadScript.is_valid_version("1.2.0") \
		and not DownloadScript.is_valid_version("1.2") \
		and not bool(DownloadScript.project_authorization_payload({
			"packageId": "character.sabai",
			"version": "1.2.0",
			"download": {"url": "http://unsafe.example/file", "expiresAt": "x"},
			"integrity": {"sha256": "a".repeat(64), "signature": "sig", "signatureKeyId": "ed25519:ocp-first-party-1"},
		}).get("ok", true))

	var ok := auth_ok and handoff_secret_ok and startup_restore_order_ok and device_ok and download_ok
	print("[G16.8] auth=%s handoff_secret=%s startup_restore=%s device=%s download=%s" % [
		str(auth_ok).to_lower(),
		str(handoff_secret_ok).to_lower(),
		str(startup_restore_order_ok).to_lower(),
		str(device_ok).to_lower(),
		str(download_ok).to_lower(),
	])
	quit(0 if ok else 1)
