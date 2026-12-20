extends SceneTree

# Sprint 2 Gate5 regression: an account switch while a mock email review is
# pending must synchronously invalidate the old command result. Even if the
# native bridge exposes a late stale success after revoke, the adapter must
# not consume or surface it under the replacement Cloud account.
const SessionScript = preload("res://scripts/runtime_v3/services/cloud_session_service.gd")
const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeBridge:
	extends Node
	var revoke_count := 0
	var preview_count := 0
	var late_result := ""
	func agent_activate_cloud_proof(_token: String, _generation: int) -> bool:
		return true
	func agent_revoke_cloud_proof() -> bool:
		revoke_count += 1
		# Simulate a worker that races a local success exactly as revoke occurs.
		late_result = JSON.stringify({
			"schema": "ocp.sprint2.native-mock-email-qa/1",
			"status": "succeeded-offline",
			"simulationOnly": true,
			"externalDelivery": false,
			"kernelTaskViaSec040": true,
			"qaAudit": null,
		})
		return true
	func agent_preview_mock_email(_token: String, _generation: int, _request_key: String) -> bool:
		preview_count += 1
		return true
	func agent_take_mock_email_result() -> String:
		var out := late_result
		late_result = ""
		return out
	func agent_cloud_proof_state() -> String:
		return "verified-cloud-only"

class FakeServices:
	extends Node
	var cloud_session_service: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var host := Node.new()
	get_root().add_child(host)
	var bridge := FakeBridge.new()
	var session := SessionScript.new()
	var services := FakeServices.new()
	var adapter := AdapterScript.new()
	for node in [bridge, session, services, adapter]:
		host.add_child(node)
	session.bind_agent_bridge(bridge)
	services.cloud_session_service = session
	adapter.services = services

	var seeded: Dictionary = session.establish("account-a-token-123456", "user-a")
	var consent: Dictionary = session.request_agent_access()
	var request_id := "61745f50-361b-42d8-a975-58b934a4193f"
	var started: Dictionary = adapter._start_agent_mock_email({"type": "agent.email-mock.propose"}, request_id)
	var pending_ok: bool = bool(seeded.get("ok", false)) and bool(consent.get("ok", false)) 		and str(started.get("status", "")) == "accepted" 		and not adapter.pending_agent_mock_email.is_empty() and bridge.preview_count == 1

	var switched: Dictionary = session.establish("account-b-token-123456", "user-b")
	var invalidated: bool = adapter.pending_agent_mock_email.is_empty()
	var entry: Dictionary = {}
	for item in adapter.command_results:
		if str(item.get("id", "")) == request_id and str(item.get("type", "")) == "agent.email-mock.propose":
			entry = item
			break
	var failed_correctly: bool = str(entry.get("status", "")) == "failed" 		and str(entry.get("errorCode", "")) == "session-invalidated"

	# Polling after the switch must be inert because pending state was cleared.
	adapter._poll_agent_mock_email()
	var entry_after: Dictionary = {}
	for item in adapter.command_results:
		if str(item.get("id", "")) == request_id and str(item.get("type", "")) == "agent.email-mock.propose":
			entry_after = item
			break
	var stale_success_dropped: bool = str(entry_after.get("status", "")) == "failed" 		and str(entry_after.get("errorCode", "")) == "session-invalidated"
	var replacement_ok: bool = bool(switched.get("ok", false)) and str(session.snapshot().get("user_id", "")) == "user-b"
	var revoke_barrier: bool = bridge.revoke_count >= 2

	print("[Sprint2 MockSwitch] pending=%s invalidated=%s stale_dropped=%s replacement=%s revoke_barrier=%s" % [
		str(pending_ok).to_lower(), str(failed_correctly and invalidated).to_lower(),
		str(stale_success_dropped).to_lower(), str(replacement_ok).to_lower(), str(revoke_barrier).to_lower()
	])
	host.queue_free()
	await process_frame
	quit(0 if pending_ok and invalidated and failed_correctly and stale_success_dropped and replacement_ok and revoke_barrier else 1)
