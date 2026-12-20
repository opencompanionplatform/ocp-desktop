extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var adapter = Adapter.new()
	var context = Context.new()
	var bus = Bus.new()
	root.add_child(context)
	root.add_child(bus)
	root.add_child(adapter)
	adapter.context = context
	adapter.event_bus = bus
	adapter.chat_session_id = "preparation-session"
	var effects: Array[String] = []
	bus.event_published.connect(func(topic: StringName, _payload: Dictionary): effects.append(str(topic)))
	var id := "019a1234-5678-7abc-8def-0123456789ab"
	var payload := {"source": "proactive-companion-v1", "suggestionId": id, "draftText": "เตรียม Meeting Notes", "autoSubmit": false}
	var ok: bool = adapter.stage_preparation(payload)
	ok = ok and adapter.chat_preparation_draft.get("text") == payload.draftText and adapter.chat_messages.is_empty()
	var stale: Dictionary = adapter._consume_preparation({"type": "chat.preparation.consume", "preparationId": id, "sessionId": "stale"})
	ok = ok and stale.status == "failed" and not adapter.chat_preparation_draft.is_empty()
	var accepted: Dictionary = adapter._consume_preparation({"type": "chat.preparation.consume", "preparationId": id, "sessionId": "preparation-session"})
	ok = ok and accepted.status == "succeeded" and adapter.chat_preparation_draft.is_empty()
	ok = ok and adapter._consume_preparation({"type": "chat.preparation.consume", "preparationId": id, "sessionId": "preparation-session"}).status == "failed"
	for invalid in [{"autoSubmit": true}, {"suggestionId": "bad"}, {"source": "watcher"}, {"draftText": "x".repeat(4001)}]:
		var bad: Dictionary = payload.duplicate(true)
		bad.merge(invalid, true)
		ok = ok and not adapter.stage_preparation(bad)
	ok = ok and adapter.stage_preparation(payload)
	adapter._on_account_projection_changed({"status": "signed-out"})
	ok = ok and adapter.chat_preparation_draft.is_empty() and effects.is_empty()
	print("[SPRINT3] preparation_stage_consume_replay_isolation no_effects=%s ok=%s" % [effects.is_empty(), ok])
	quit(0 if ok else 1)
