extends "res://scripts/runtime_v3/services/runtime_service.gd"
class_name RuntimeV3CloudAuthService

const CloudHttpTransportScript = preload("res://scripts/runtime_v3/services/cloud_http_transport.gd")

## Provider-neutral hosted Cloud authentication client.
## Desktop only knows OCP Cloud API. Refresh tokens are persisted only through
## the native OS-keystore bridge; access tokens remain in CloudSession memory.

const DEFAULT_TIMEOUT_SECONDS := 20.0
const AUTH_HANDOFF_PATTERN := "^[A-Za-z0-9_-]{32,256}$"

var _session: Node
var _bridge: Node
var _request: HTTPRequest
var _operation := ""
var _issued_handoff_grant := ""
var _restore_started := false


func bind_session(target: Node) -> void:
	_session = target
	_try_restore_session()


func bind_bridge(target: Node) -> void:
	_bridge = target
	_try_restore_session()


func start() -> void:
	_restore_started = false
	_request = HTTPRequest.new()
	CloudHttpTransportScript.configure_https_proxy(_request)
	_request.name = "CloudAuthHttpRequest"
	_request.timeout = DEFAULT_TIMEOUT_SECONDS
	add_child(_request)
	_request.request_completed.connect(_on_request_completed)
	call_deferred("_try_restore_session")


func stop() -> void:
	if is_instance_valid(_request) and _request.request_completed.is_connected(_on_request_completed):
		_request.request_completed.disconnect(_on_request_completed)
	_operation = ""
	_issued_handoff_grant = ""
	_restore_started = false


func sign_in_with_password(email: String, password: String) -> Dictionary:
	var canonical_email := email.strip_edges().to_lower()
	if canonical_email.is_empty() or not canonical_email.contains("@") or password.length() < 6:
		return {"ok": false, "status": "invalid-credentials"}
	return _begin_auth_request("password", "/v1/auth/password", {
		"email": canonical_email,
		"password": password,
	})


func redeem_handoff(grant: String) -> Dictionary:
	var canonical_grant := grant.strip_edges()
	var pattern := RegEx.new()
	if pattern.compile(AUTH_HANDOFF_PATTERN) != OK or pattern.search(canonical_grant) == null:
		return {"ok": false, "status": "invalid-handoff"}
	return _begin_auth_request("handoff", "/v1/auth/desktop-handoff/redeem", {"grant": canonical_grant})


func issue_desktop_handoff() -> Dictionary:
	_issued_handoff_grant = ""
	if is_busy():
		return {"ok": false, "status": "busy"}
	if not is_instance_valid(_session) or not _session.has_method("is_signed_in") or not bool(_session.call("is_signed_in")):
		return {"ok": false, "status": "signed-out"}
	if not _session.has_method("access_token"):
		return {"ok": false, "status": "session-unavailable"}
	var access_token := str(_session.call("access_token")).strip_edges()
	if access_token.is_empty():
		return {"ok": false, "status": "session-unavailable"}
	var base_url := _cloud_api_base_url()
	if not is_valid_cloud_api_url(base_url) or not is_instance_valid(_request):
		return {"ok": false, "status": "not-configured"}
	_operation = "issue-handoff"
	print("[CloudAuth] operation=issue-handoff status=request-started")
	var error := _request.request(
		base_url.rstrip("/") + "/v1/auth/desktop-handoff",
		PackedStringArray([
			"Accept: application/json",
			"Authorization: Bearer %s" % access_token,
		]),
		HTTPClient.METHOD_POST
	)
	if error != OK:
		_operation = ""
		print("[CloudAuth] operation=issue-handoff status=request-failed error=%d" % error)
		if is_instance_valid(event_bus):
			event_bus.publish(&"cloud.auth.handoff_issued", {"status": "failed", "errorCode": "request-failed"})
		return {"ok": false, "status": "request-failed"}
	return {"ok": true, "status": "loading"}


func take_issued_desktop_handoff() -> String:
	var grant := _issued_handoff_grant
	_issued_handoff_grant = ""
	return grant


func _try_restore_session() -> void:
	if _restore_started 	or not is_instance_valid(_request) 	or not is_instance_valid(_session) 	or not is_instance_valid(_bridge) 	or not _bridge.has_method("load_cloud_refresh_token"):
		return
	_restore_started = true
	var result := restore_session()
	# A synchronous transport-start failure is retryable on the next explicit
	# bind/start cycle. Missing secure credentials are a valid signed-out state.
	if not bool(result.get("ok", false)) and str(result.get("status", "")) == "request-failed":
		_restore_started = false


func restore_session() -> Dictionary:
	if not is_instance_valid(_bridge) or not _bridge.has_method("load_cloud_refresh_token"):
		return {"ok": false, "status": "secure-store-unavailable"}
	var secret: Variant = _bridge.call("load_cloud_refresh_token")
	if not (secret is Dictionary) or not bool((secret as Dictionary).get("ok", false)):
		return {"ok": true, "status": "signed-out"}
	var refresh_token := str((secret as Dictionary).get("refresh_token", ""))
	if refresh_token.is_empty():
		return {"ok": true, "status": "signed-out"}
	return _begin_auth_request("refresh", "/v1/auth/refresh", {
		"refreshToken": refresh_token,
	})


func sign_out() -> void:
	# A pending refresh/password/handoff reply must not silently re-authenticate
	# after logout. Invalidate it before cancelling the HTTPRequest.
	_operation = ""
	_issued_handoff_grant = ""
	_restore_started = true
	if is_instance_valid(_request):
		_request.cancel_request()
	if is_instance_valid(_bridge) and _bridge.has_method("delete_cloud_refresh_token"):
		_bridge.call("delete_cloud_refresh_token")
	if is_instance_valid(_session) and _session.has_method("clear"):
		_session.call("clear")
	_publish_state("signed-out")


func is_busy() -> bool:
	return not _operation.is_empty()


func _begin_auth_request(operation: String, path: String, body: Dictionary) -> Dictionary:
	if is_busy():
		return {"ok": false, "status": "busy"}
	var base_url := _cloud_api_base_url()
	if not is_valid_cloud_api_url(base_url):
		return {"ok": false, "status": "not-configured"}
	if not is_instance_valid(_request):
		return {"ok": false, "status": "unavailable"}
	_operation = operation
	_publish_state("signing-in" if operation in ["password", "handoff"] else "restoring")
	print("[CloudAuth] operation=%s status=request-started" % operation)
	var error := _request.request(
		base_url.rstrip("/") + path,
		PackedStringArray(["Accept: application/json", "Content-Type: application/json"]),
		HTTPClient.METHOD_POST,
		JSON.stringify(body)
	)
	if error != OK:
		_operation = ""
		print("[CloudAuth] operation=%s status=request-failed error=%d" % [operation, error])
		_publish_state("error", {"errorCode": "cloud-request-start-failed"})
		return {"ok": false, "status": "request-failed"}
	return {"ok": true, "status": "loading"}


func _on_request_completed(
	result: int,
	response_code: int,
	_headers: PackedStringArray,
	body: PackedByteArray
) -> void:
	var operation := _operation
	_operation = ""
	if operation.is_empty():
		# Late callback after logout/cancel/stop: never consume returned tokens.
		return
	print("[CloudAuth] operation=%s status=response result=%d http=%d" % [operation, result, response_code])
	if operation == "issue-handoff":
		if result != HTTPRequest.RESULT_SUCCESS or response_code < 200 or response_code >= 300:
			if is_instance_valid(event_bus):
				event_bus.publish(&"cloud.auth.handoff_issued", {
					"status": "failed",
					"errorCode": "authentication-failed" if response_code in [400, 401, 403] else "request-failed",
				})
			return
		var handoff_payload: Variant = JSON.parse_string(body.get_string_from_utf8())
		var grant := ""
		if handoff_payload is Dictionary:
			var handoff_value: Variant = (handoff_payload as Dictionary).get("handoff", {})
			if handoff_value is Dictionary:
				grant = str((handoff_value as Dictionary).get("grant", "")).strip_edges()
		var handoff_pattern := RegEx.new()
		if handoff_pattern.compile(AUTH_HANDOFF_PATTERN) != OK or handoff_pattern.search(grant) == null:
			if is_instance_valid(event_bus):
				event_bus.publish(&"cloud.auth.handoff_issued", {"status": "failed", "errorCode": "invalid-response"})
			return
		_issued_handoff_grant = grant
		if is_instance_valid(event_bus):
			# Never place the one-time grant on the shared Runtime event bus:
			# EventTracer/subscribers may observe payloads. The trusted Desktop
			# adapter retrieves and clears it directly through
			# take_issued_desktop_handoff().
			event_bus.publish(&"cloud.auth.handoff_issued", {"status": "succeeded"})
		return
	if result != HTTPRequest.RESULT_SUCCESS or response_code < 200 or response_code >= 300:
		if operation == "refresh" and response_code in [400, 401, 403]:
			if is_instance_valid(_bridge) and _bridge.has_method("delete_cloud_refresh_token"):
				_bridge.call("delete_cloud_refresh_token")
			if is_instance_valid(_session) and _session.has_method("clear"):
				_session.call("clear")
		_publish_state(
			"authentication-failed" if response_code in [400, 401, 403] else "error",
			{"errorCode": classify_transport_failure(result, response_code)}
		)
		return
	var parsed: Variant = JSON.parse_string(body.get_string_from_utf8())
	var projected := project_auth_payload(parsed)
	if not bool(projected.get("ok", false)):
		_publish_state("error")
		return
	var auth := projected.get("auth", {}) as Dictionary
	var refresh_token := str(auth.get("refreshToken", ""))
	var stored := false
	if is_instance_valid(_bridge) and _bridge.has_method("store_cloud_refresh_token"):
		var store_result: Variant = _bridge.call("store_cloud_refresh_token", refresh_token)
		stored = store_result is Dictionary and bool((store_result as Dictionary).get("ok", false))
	if not is_instance_valid(_session) or not _session.has_method("establish"):
		_publish_state("error")
		return
	var user := auth.get("user", {}) as Dictionary
	var session_result: Variant = _session.call(
		"establish",
		str(auth.get("accessToken", "")),
		str(user.get("userId", "")),
		"",
		str(user.get("email", ""))
	)
	if not (session_result is Dictionary) or not bool((session_result as Dictionary).get("ok", false)):
		_publish_state("error")
		return
	var final_status := "signed-in" if stored else "signed-in-session-only"
	print("[CloudAuth] operation=%s status=%s" % [operation, final_status])
	_publish_state(final_status, {
		"email": str((auth.get("user", {}) as Dictionary).get("email", "")),
	})


func _publish_state(status: String, extra: Dictionary = {}) -> void:
	if not is_instance_valid(event_bus):
		return
	var payload := {"status": status}
	payload.merge(extra, true)
	# No access/refresh token is ever published.
	event_bus.publish(&"cloud.auth.updated", payload)


# Stable error codes only: no URLs, tokens, proxy credentials or raw
# transport strings leave the Runtime. Both proxy-name and origin-name
# resolution failures share the same actionable user-facing diagnosis.
static func classify_transport_failure(result: int, response_code: int) -> String:
	if result == HTTPRequest.RESULT_CANT_RESOLVE:
		return "cloud-dns-failed"
	if result == HTTPRequest.RESULT_CANT_CONNECT or result == HTTPRequest.RESULT_CONNECTION_ERROR:
		return "cloud-network-unreachable"
	if result == HTTPRequest.RESULT_TLS_HANDSHAKE_ERROR:
		return "cloud-tls-failed"
	if result == HTTPRequest.RESULT_TIMEOUT:
		return "cloud-timeout"
	if response_code == 407:
		return "cloud-proxy-auth-required"
	if response_code in [400, 401, 403]:
		return "authentication-failed"
	if response_code >= 500:
		return "cloud-server-unavailable"
	return "cloud-request-failed"


func _cloud_api_base_url() -> String:
	if not is_instance_valid(context):
		return ""
	return str(context.settings.get("ocp_cloud_api_url", "")).strip_edges()


static func is_valid_cloud_api_url(value: String) -> bool:
	var url := value.strip_edges().to_lower()
	return url.begins_with("https://") or url.begins_with("http://127.0.0.1") or url.begins_with("http://localhost")


static func project_auth_payload(payload: Variant) -> Dictionary:
	if not (payload is Dictionary):
		return {"ok": false}
	var row := payload as Dictionary
	var expected := ["accessToken", "refreshToken", "expiresIn", "user"]
	if row.size() != expected.size():
		return {"ok": false}
	for key in expected:
		if not row.has(key):
			return {"ok": false}
	if not (row.get("user") is Dictionary):
		return {"ok": false}
	var user := row.get("user") as Dictionary
	if user.size() != 2 or not user.has("userId") or not user.has("email"):
		return {"ok": false}
	var access_token := str(row.get("accessToken", ""))
	var refresh_token := str(row.get("refreshToken", ""))
	var user_id := str(user.get("userId", ""))
	var email := str(user.get("email", "")).strip_edges().to_lower()
	var expires_in := int(row.get("expiresIn", 0))
	if access_token.is_empty() or refresh_token.is_empty() or user_id.is_empty() \
	or email.is_empty() or not email.contains("@") or expires_in <= 0:
		return {"ok": false}
	return {
		"ok": true,
		"auth": {
			"accessToken": access_token,
			"refreshToken": refresh_token,
			"expiresIn": expires_in,
			"user": {"userId": user_id, "email": email},
		},
	}
