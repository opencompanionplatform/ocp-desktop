extends SceneTree
const Cloud = preload("res://scripts/runtime_v3/services/cloud_session_service.gd")
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
class Services:
	extends Node
	var cloud_session_service: Node
class Bridge:
	extends Node
	var starts := 0
	var submits := 0
	var state := "verified-cloud-only"
	var output := ""
	var last_request := ""
	func agent_scheduler_start(_token: String, _generation: int, _id: String) -> bool:
		starts += 1
		return true
	func agent_scheduler_submit(_generation: int, _id: String, _request: String) -> bool:
		submits += 1
		last_request = _request
		return true
	func agent_scheduler_take_result(_generation: int) -> String:
		var result := output
		output = ""
		return result
	func agent_cloud_proof_state() -> String:
		return state
	func agent_revoke_cloud_proof() -> bool:
		output = ""
		return true
func _initialize() -> void:
	call_deferred("_run")
func _run() -> void:
	var cloud := Cloud.new()
	var bridge := Bridge.new()
	get_root().add_child(cloud)
	get_root().add_child(bridge)
	cloud.bind_agent_bridge(bridge)
	cloud.establish("fixture-token-not-real-123456789", "fixture-account", "fixture-device")
	var generation := cloud.agent_authorization_generation()
	var binding := "ocp-scheduler/1|fixture-account|fixture-device".sha256_text()
	var enable := {"schema":"ocp.agent-scheduler-command/1","type":"scheduler-enable"}
	# Renderer commands arrive through JSON files, not a typed Dictionary.
	var read: Dictionary = JSON.parse_string('{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-list","afterJobId":null,"limit":32}')
	var ok := bridge.starts == 0 and bridge.submits == 0
	ok = ok and not cloud.request_scheduler(read, "id", binding, generation).get("ok", true)
	ok = ok and not cloud.request_scheduler(enable, "id", binding, generation - 1).get("ok", true)
	ok = ok and not cloud.request_scheduler(enable, "id", "wrong", generation).get("ok", true)
	ok = ok and cloud.request_scheduler(enable, "id", binding, generation).get("ok", false)
	ok = ok and cloud.request_scheduler(read, "next-id", binding, generation).get("ok", false)
	var integer_wire_ok := bridge.last_request.contains('"limit":32,') or bridge.last_request.contains('"limit":32}')
	print("SPRINT4_GODOT_NORMALIZED_LIST_WIRE=" + bridge.last_request)
	ok = ok and integer_wire_ok
	for bad_limit in [0, 33, 1.5, "32", true, null, INF, NAN]:
		var bad_read := read.duplicate(true)
		bad_read["limit"] = bad_limit
		var previous_submits := bridge.submits
		var denied: bool = not cloud.request_scheduler(bad_read, "bad-limit", binding, generation).get("ok", true)
		ok = denied and bridge.submits == previous_submits and ok
	var revision: Dictionary = JSON.parse_string('{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-control","jobId":"0199e9d1-2f19-7ef2-b566-b47711cac46e","command":"pause","expectedRevision":"18446744073709551615","idempotencyKey":"fixture-revision"}')
	var revision_ok: bool = cloud.request_scheduler(revision, "revision-id", binding, generation).get("ok", false) and bridge.last_request.contains('"expectedRevision":"18446744073709551615"')
	ok = revision_ok and ok
	ok = ok and not cloud.request_agent_access().get("ok", true)
	cloud.establish("fixture-token-rotated-not-real-12345", "fixture-account", "fixture-device")
	ok = ok and not cloud.request_scheduler(read, "late-id", binding, generation).get("ok", true)
	ok = ok and cloud.take_scheduler_result().is_empty() and bridge.starts == 1 and bridge.submits == 2
	ok = ok and not JSON.stringify(cloud.scheduler_context()).contains("fixture-token")
	var services := Services.new()
	services.cloud_session_service = cloud
	get_root().add_child(services)
	var adapter := Adapter.new()
	get_root().add_child(adapter)
	adapter.services = services
	generation = cloud.agent_authorization_generation()
	var request_id := "8d9c416a-cfcf-41a3-ae63-52923809b1b5"
	var command := {"type":"agent.scheduler.dispatch", "request":enable, "requestId":request_id, "accountBinding":binding, "sessionGeneration":generation}
	var started: Dictionary = adapter._start_scheduler(command, "outer-enable")
	ok = ok and started.get("status", "") == "accepted"
	bridge.output = JSON.stringify({"requestId":"wrong", "generation":generation,"status":"ok","reply":{"schema":"ocp.agent-scheduler-reply/1","kind":"session","enabled":true}})
	adapter._poll_scheduler()
	ok = ok and adapter.command_results.back().get("status", "") == "failed"
	command["request"] = read
	started = adapter._start_scheduler(command, "outer-read")
	ok = ok and started.get("status", "") == "accepted"
	bridge.output = JSON.stringify({"requestId":request_id, "generation":generation,"status":"ok","reply":{"schema":"ocp.agent-scheduler-reply/1","kind":"page","observedAt":"2026-10-16T00:00:00Z","hostHealth":"ready","jobs":[],"nextCursor":null}})
	adapter._poll_scheduler()
	ok = ok and adapter.command_results.back().get("status", "") == "succeeded" and adapter.pending_scheduler.is_empty()
	print("SPRINT4_GODOT_COMMAND_RESULT_JSON=" + JSON.stringify(adapter.command_results.back()))
	cloud.establish("fixture-third-token-not-real-123456", "fixture-account", "fixture-device")
	ok = ok and adapter.command_results.is_empty()
	cloud.clear()
	ok = ok and cloud.scheduler_context().get("status", "") == "disabled"
	print("[S4 Scheduler session] inert_binding_generation_no_inherited_consent=%s" % str(ok))
	cloud.queue_free()
	bridge.queue_free()
	adapter.queue_free()
	services.queue_free()
	await process_frame
	quit(0 if ok else 1)
