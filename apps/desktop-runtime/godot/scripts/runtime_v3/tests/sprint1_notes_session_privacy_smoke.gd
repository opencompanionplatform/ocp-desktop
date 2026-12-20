extends SceneTree

# Sprint 1 private Agent Meeting Notes UI/session race regression.
# All Cloud credentials are disposable fixtures; no real store/network access.
const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeCloud:
	extends Node
	signal agent_authorization_invalidated(generation: int)
	var generation := 3
	var approved := true
	var started := 0
	func request_agent_meeting_notes_protected(protected_notes: String, request_key: String = "", account_binding: String = "", use_local_model: bool = false) -> Dictionary:
		if not approved or protected_notes.is_empty() or request_key.length() != 36 or account_binding.length() != 64:
			return {"ok": false, "status": "agent-consent-required"}
		started += 1
		return {"ok": true, "status": "pending"}
	func agent_authorization_generation() -> int:
		return generation
	func take_agent_meeting_notes_result() -> String:
		return ""
	func agent_access_status() -> String:
		return "verified-cloud-only" if approved else "disabled"
	func invalidate() -> void:
		approved = false
		generation += 1
		agent_authorization_invalidated.emit(generation)

class FakeServices:
	extends Node
	var cloud_session_service: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var host := Node.new()
	get_root().add_child(host)
	var session := FakeCloud.new()
	var services := FakeServices.new()
	var adapter := AdapterScript.new()
	host.add_child(session)
	host.add_child(services)
	host.add_child(adapter)
	services.cloud_session_service = session
	adapter.services = services
	var request: Dictionary = adapter._start_agent_notes_preview(
		{"type": "agent.meeting-notes.prepare-protected", "protectedNotes": "YWJjZGVmMTIzNDU2Nzg5MA==", "accountBinding": ("ocp-agent-notes/1|a|").sha256_text()}, "018f9f25-6a5d-7f31-8d5f-b3904c3b6b10"
	)
	var started_ok := str(request.get("status", "")) == "accepted" and session.started == 1
	var private_state := not JSON.stringify(adapter.pending_agent_notes_preview).contains("private note")
	var dialog := AcceptDialog.new()
	dialog.title = "Private preview mock"
	dialog.dialog_text = "private note"
	host.add_child(dialog)
	adapter.agent_notes_preview_dialog = dialog
	session.invalidate()
	var cancelled := adapter.pending_agent_notes_preview.is_empty()
	var no_stale_window := not dialog.visible and adapter.agent_notes_preview_dialog == null
	var last_status: Dictionary = adapter.command_results.back() if not adapter.command_results.is_empty() else {}
	var failed_correctly := str(last_status.get("status", "")) == "failed" and str(last_status.get("errorCode", "")) == "session-invalidated"
	var no_note_in_results := not JSON.stringify(adapter.command_results).contains("private note")
	# An old completed result cannot be rendered as new account data.
	var invalid_result := not adapter._present_agent_notes_locally({"notes": {"schema": "forged"}})
	print("[S1 Notes Privacy] started=%s private=%s cancelled=%s window_closed=%s reason=%s no_leak=%s invalid_dropped=%s" % [
		str(started_ok), str(private_state), str(cancelled), str(no_stale_window),
		str(failed_correctly), str(no_note_in_results), str(invalid_result),
	])
	host.queue_free()
	await process_frame
	quit(0 if started_ok and private_state and cancelled and no_stale_window and failed_correctly and no_note_in_results and invalid_result else 1)
