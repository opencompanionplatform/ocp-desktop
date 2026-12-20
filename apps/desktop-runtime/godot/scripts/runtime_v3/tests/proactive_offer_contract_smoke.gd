extends SceneTree

const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const ControllerScript = preload("res://scripts/runtime_v3/controllers/proactive_offer_controller.gd")
const NativeHostLifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")

var events: Array[Dictionary] = []


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var bus := BusScript.new()
	var context := ContextScript.new()
	var services := Node.new()
	var machine := Node.new()
	var controller := ControllerScript.new()
	var native_host = NativeHostLifecycleScript.new()
	get_root().add_child(bus)
	get_root().add_child(context)
	get_root().add_child(services)
	get_root().add_child(machine)
	get_root().add_child(controller)
	get_root().add_child(native_host)
	context.update_settings({
		"language": "th",
		"proactive_companion_enabled": true,
		"proactive_allowed_skill_ids": ["meeting-notes"],
	})
	context.update_runtime_config({"native_presentation_enabled": true})
	native_host.context = context
	native_host.event_bus = bus
	native_host.host_token = "proactive-offer-native-contract"
	var event_path := ProjectSettings.globalize_path("user://proactive-offer-native-event-contract.json")
	var bubble_path := ProjectSettings.globalize_path("user://proactive-offer-native-bubble-contract.json")
	native_host.event_path = event_path
	native_host.bubble_path = bubble_path
	DirAccess.remove_absolute(event_path)
	DirAccess.remove_absolute(bubble_path)
	native_host.start()
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})
	)
	controller.configure(context, bus, services, machine)
	controller.start()

	var suggestion_id := "019a1234-5678-7abc-8def-0123456789ab"
	bus.publish(&"proactive.suggestion_received", {
		"suggestionId": suggestion_id,
		"skillId": "meeting-notes",
		"actionId": "prepare",
		"requiresUserChoice": true,
	})
	var bubble_before_accept := _count(&"bubble.requested") == 1
	var shown_before_accept := _count(&"proactive.offer.shown") == 1
	var native_bubble := _read_payload(bubble_path)
	var bubble_duration_ok: bool = int(native_bubble.get("duration_ms", 0)) == 9000
	var bubble_source_ok: bool = str(native_bubble.get("source", "")) == "proactive-companion-v1"
	var no_model_before_accept := _count(&"ai.prompt_requested") == 0
	var no_chat_before_accept := _count(&"chat_window.open_requested") == 0

	_write_native_event(event_path, native_host.host_token, 1, "menu-click", "proactive-accept")
	native_host._process_native_event()
	var accepted_once := _count(&"proactive.offer.accepted") == 1
	var chat_opened_once := _count(&"chat_window.open_requested") == 1
	var chat_payload := _latest(&"chat_window.open_requested")
	var no_auto_submit: bool = chat_payload.get("autoSubmit", true) == false \
		and not str(chat_payload.get("draftText", "")).is_empty()
	var still_no_model := _count(&"ai.prompt_requested") == 0

	_write_native_event(event_path, native_host.host_token, 2, "menu-click", "proactive-accept")
	native_host._process_native_event()
	var replay_blocked := _count(&"proactive.offer.accepted") == 1 \
		and _count(&"chat_window.open_requested") == 1

	bus.publish(&"proactive.suggestion_received", {
		"suggestionId": "019a1234-5678-7abc-8def-0123456789ac",
		"skillId": "unknown-skill",
		"actionId": "prepare",
		"requiresUserChoice": true,
	})
	var allowlist_enforced := _count(&"bubble.requested") == 1

	var no_automated_execution := _has_no_automated_execution()
	var ok: bool = bubble_before_accept and shown_before_accept and bubble_duration_ok and bubble_source_ok \
		and no_model_before_accept and no_chat_before_accept \
		and accepted_once and chat_opened_once and no_auto_submit \
		and still_no_model and replay_blocked and allowlist_enforced \
		and no_automated_execution
	print("[SPRINT3] proactive_offer bubble=%s shown=%s duration_9s=%s source=%s no_model=%s accepted_via_primary_menu=%s chat=%s no_auto=%s replay=%s allowlist=%s no_auto_execution=%s ok=%s" % [
		bubble_before_accept, shown_before_accept, bubble_duration_ok, bubble_source_ok, no_model_before_accept, accepted_once,
		chat_opened_once, no_auto_submit, replay_blocked, allowlist_enforced,
		no_automated_execution, ok
	])
	controller.stop()
	native_host.stop()
	DirAccess.remove_absolute(event_path)
	DirAccess.remove_absolute(bubble_path)
	quit(0 if ok else 1)


func _write_native_event(path: String, token: String, sequence: int, status: String, item: String) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	if file == null:
		return
	file.store_string(JSON.stringify({
		"token": token,
		"sequence": sequence,
		"status": status,
		"item": item,
	}))
	file.close()


func _read_payload(path: String) -> Dictionary:
	var file := FileAccess.open(path, FileAccess.READ)
	if file == null:
		return {}
	var parsed: Variant = JSON.parse_string(file.get_as_text())
	file.close()
	return parsed as Dictionary if parsed is Dictionary else {}


func _has_no_automated_execution() -> bool:
	for entry in events:
		var topic := str(entry.get("topic", ""))
		if topic.begins_with("ai.") or topic.begins_with("skill.") \
			or topic.begins_with("mcp.") or topic.begins_with("agent."):
			return false
	return true


func _count(topic: StringName) -> int:
	return events.filter(func(entry: Dictionary) -> bool:
		return entry.get("topic") == topic
	).size()


func _latest(topic: StringName) -> Dictionary:
	for index in range(events.size() - 1, -1, -1):
		var entry: Dictionary = events[index]
		if entry.get("topic") == topic:
			return entry.get("payload", {})
	return {}
