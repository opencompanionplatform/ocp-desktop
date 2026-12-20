extends "res://scripts/runtime_v3/controllers/runtime_controller.gd"
class_name RuntimeV3ProactiveOfferController

## Sprint 3 presentation boundary.
## Receives only Kernel-vetted metadata suggestions. It never invokes an LLM,
## Skill, MCP tool, Action Proposal executor, or external effect.

const SOURCE := "proactive-companion-v1"
const OFFER_DURATION_SECONDS := 9.0

var pending_suggestion: Dictionary = {}


func start() -> void:
	event_bus.subscribe(&"proactive.suggestion_received", Callable(self, "_on_suggestion_received"))
	event_bus.subscribe(&"proactive.offer.accept_requested", Callable(self, "_on_accept_requested"))
	event_bus.subscribe(&"proactive.offer.accept_latest_requested", Callable(self, "_on_accept_latest_requested"))
	event_bus.subscribe(&"proactive.offer.dismiss_requested", Callable(self, "_on_dismiss_requested"))


func stop() -> void:
	event_bus.unsubscribe(&"proactive.suggestion_received", Callable(self, "_on_suggestion_received"))
	event_bus.unsubscribe(&"proactive.offer.accept_requested", Callable(self, "_on_accept_requested"))
	event_bus.unsubscribe(&"proactive.offer.accept_latest_requested", Callable(self, "_on_accept_latest_requested"))
	event_bus.unsubscribe(&"proactive.offer.dismiss_requested", Callable(self, "_on_dismiss_requested"))
	pending_suggestion = {}


func _on_suggestion_received(payload: Dictionary) -> void:
	if not _eligible(payload):
		return
	pending_suggestion = {
		"suggestionId": str(payload.get("suggestionId", "")),
		"skillId": str(payload.get("skillId", "")),
		"actionId": str(payload.get("actionId", "")),
	}
	event_bus.publish(&"bubble.requested", {
		"text": _offer_text(),
		"duration": OFFER_DURATION_SECONDS,
		"durationMs": int(OFFER_DURATION_SECONDS * 1000.0),
		"source": SOURCE,
		"suggestionId": pending_suggestion["suggestionId"],
		"skillId": pending_suggestion["skillId"],
		"actionId": pending_suggestion["actionId"],
	})
	event_bus.publish(&"proactive.offer.shown", pending_suggestion.duplicate(true))


func _on_accept_requested(payload: Dictionary) -> void:
	if pending_suggestion.is_empty():
		return
	if str(payload.get("suggestionId", "")) != str(pending_suggestion.get("suggestionId", "")):
		return
	_accept_pending("bubble")


func _on_accept_latest_requested(payload: Dictionary) -> void:
	if str(payload.get("source", "")) != "native-menu" or pending_suggestion.is_empty():
		return
	_accept_pending("native-menu")


func _accept_pending(source: String) -> void:
	var accepted := pending_suggestion.duplicate(true)
	pending_suggestion = {}
	accepted["source"] = source
	# Acceptance remains an intent. It opens a user-driven preparation surface
	# but never submits text, invokes a model, or executes an Action.
	event_bus.publish(&"proactive.offer.accepted", accepted)
	event_bus.publish(&"chat_window.open_requested", {
		"source": "proactive-companion-v1",
		"suggestionId": accepted.get("suggestionId", ""),
		"draftText": _meeting_notes_draft(),
		"autoSubmit": false,
	})


func _on_dismiss_requested(payload: Dictionary) -> void:
	if pending_suggestion.is_empty():
		return
	var requested_id := str(payload.get("suggestionId", ""))
	if not requested_id.is_empty() and requested_id != str(pending_suggestion.get("suggestionId", "")):
		return
	var dismissed := pending_suggestion.duplicate(true)
	pending_suggestion = {}
	event_bus.publish(&"proactive.offer.dismissed", dismissed)


func _eligible(payload: Dictionary) -> bool:
	if not is_instance_valid(context) or not bool(context.settings.get("proactive_companion_enabled", false)):
		return false
	if not bool(payload.get("requiresUserChoice", false)):
		return false
	var skill_id := str(payload.get("skillId", "")).strip_edges()
	var action_id := str(payload.get("actionId", "")).strip_edges()
	var suggestion_id := str(payload.get("suggestionId", "")).strip_edges()
	if suggestion_id.is_empty() or skill_id != "meeting-notes" or action_id != "prepare":
		return false
	var allowed_value: Variant = context.settings.get("proactive_allowed_skill_ids", [])
	if not allowed_value is Array:
		return false
	return skill_id in (allowed_value as Array)


func _meeting_notes_draft() -> String:
	var locale := str(context.settings.get("language", "en")).to_lower()
	if locale.begins_with("th"):
		return "ฉันต้องการเตรียม Meeting Notes สำหรับการประชุมนี้ กรุณาขอข้อความโน้ตหรือ transcript จากฉันก่อน และอย่าส่งหรือสั่งงานใด ๆ อัตโนมัติ"
	return "I want to prepare Meeting Notes for this meeting. Ask me for the notes or transcript first, and do not send or execute anything automatically."


func _offer_text() -> String:
	var locale := str(context.settings.get("language", "en")).to_lower()
	if locale.begins_with("th"):
		return "ดูเหมือนกำลังมีการประชุม ให้เตรียม Meeting Notes ไหม? เปิดเมนูตัวละครเพื่อรับข้อเสนอ"
	return "It looks like a meeting is active. Prepare Meeting Notes? Open the companion menu to accept."
