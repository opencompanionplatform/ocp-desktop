extends Node
class_name RuntimeV3SDK
## Stable façade for plugins, AppShell and future agent integrations.

var context: Node
var event_bus: Node
var services: Node
var _action_last_play_ms: Dictionary = {}


func configure(runtime_context: Node, bus: Node, runtime_services: Node) -> void:
	context = runtime_context
	event_bus = bus
	services = runtime_services


func play_animation(name: StringName) -> void:
	event_bus.publish(&"animation.requested", {"name": name})


func play_action(name: StringName) -> bool:
	if not is_instance_valid(context):
		return false
	var entry_value: Variant = context.package.get("entry", {})
	if not (entry_value is Dictionary):
		return false
	var actions_value: Variant = entry_value.get("actions", {})
	if not (actions_value is Dictionary):
		return false
	var action_value: Variant = actions_value.get(str(name), {})
	if not (action_value is Dictionary):
		return false
	var animation := StringName(str(action_value.get("animation", "")))
	if animation == &"":
		return false
	var action_key: String = str(name)
	var cooldown_ms: int = maxi(0, int(action_value.get("cooldownMs", 0)))
	var now_ms: int = Time.get_ticks_msec()
	var previous_ms: int = int(_action_last_play_ms.get(action_key, -cooldown_ms - 1))
	if cooldown_ms > 0 and now_ms - previous_ms < cooldown_ms:
		return false
	_action_last_play_ms[action_key] = now_ms
	event_bus.publish(&"animation.requested", {
		"name": animation,
		"source": "character-action",
		"action": action_key,
		"priority": str(action_value.get("priority", "presentation")),
		"interruptible": bool(action_value.get("interruptible", true)),
	})
	return true


func show_bubble(text: String, duration: float = 4.0) -> void:
	event_bus.publish(&"bubble.requested", {"text": text, "duration": duration})


## Opt-in 0.5E adapter for the neutral ocp.presentation/1 data contract.
## No presenter process/LLM runs here. All UI ownership and user settings
## remain with the existing bubble controller / NativeHostLifecycle.
func show_semantic_presentation(presentation: Dictionary) -> bool:
	if not is_instance_valid(context) or not is_instance_valid(event_bus):
		return false
	if str(presentation.get("schema", "")) != "ocp.presentation/1":
		return false
	var target_id: String = str(presentation.get("characterId", "")).strip_edges()
	var active_id: String = str(context.character.get("id", "")).strip_edges()
	if target_id.is_empty() or active_id.is_empty() or target_id != active_id:
		return false
	var text_value: Variant = presentation.get("text", null)
	if not (text_value is String):
		return false
	var content: String = str(text_value).strip_edges()
	if content.is_empty() or content.length() > 320 or content.contains("<") or content.contains(">"):
		return false
	var duration_value: Variant = presentation.get("durationMs", null)
	if not (duration_value is int or duration_value is float):
		return false
	var raw_ms: float = float(duration_value)
	if not is_finite(raw_ms) or raw_ms < 1000.0 or raw_ms > 10000.0 or raw_ms != floorf(raw_ms):
		return false
	var duration_ms: int = int(raw_ms)
	var locale: String = str(presentation.get("locale", "")).strip_edges()
	if locale not in ["th", "en"]:
		return false
	event_bus.publish(&"bubble.requested", {
		"text": content,
		"duration": float(duration_ms) / 1000.0,
		"durationMs": duration_ms,
		"source": "semantic-presenter",
		"characterId": target_id,
		"locale": locale,
	})
	return true


func show_notification(text: String, duration: float = 3.0) -> void:
	event_bus.publish(&"notification.requested", {"text": text, "duration": duration})


func open_quick_panel() -> void:
	event_bus.publish(&"quick_panel.open_requested", {})


func open_character_picker() -> void:
	event_bus.publish(&"character_picker.open_requested", {})


func hide_to_tray() -> void:
	event_bus.publish(&"window.hide_to_tray_requested", {})


func restore_window() -> void:
	event_bus.publish(&"window.restore_requested", {})


func ask_ai(prompt: String) -> void:
	event_bus.publish(&"ai.prompt_requested", {"prompt": prompt})


func write_memory(key: String, value: Variant) -> void:
	event_bus.publish(&"memory.write_requested", {"key": key, "value": value})


func runtime_snapshot() -> Dictionary:
	return context.snapshot()
