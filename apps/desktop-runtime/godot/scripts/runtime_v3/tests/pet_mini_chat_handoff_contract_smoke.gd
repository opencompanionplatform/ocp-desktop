extends SceneTree

const NativeHostLifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const LauncherScript = preload("res://scripts/runtime_v3/services/desktop_shell_launcher.gd")


class FakeContext:
	extends Node
	var runtime_config: Dictionary = {"native_presentation_enabled": false}
	var settings: Dictionary = {}
	var character: Dictionary = {"presentation_scale": 1.0}


func _initialize() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := FakeContext.new()
	var bus := EventBusScript.new()
	var lifecycle = NativeHostLifecycleScript.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(lifecycle)
	lifecycle.context = context
	lifecycle.event_bus = bus

	var events: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)})
	)
	lifecycle._handle_native_menu_item("chat")
	var chat_events := events.filter(func(entry: Dictionary) -> bool:
		return entry.get("topic") == &"chat_window.open_requested")
	var pet_routes_existing_chat := chat_events.size() == 1 \
		and str(chat_events[0].get("payload", {}).get("source", "")) == "native-menu-chat"
	var no_new_chat_turn := not events.any(func(entry: Dictionary) -> bool:
		return entry.get("topic") in [&"ai.prompt_requested", &"chat.response_started"])

	var launcher = LauncherScript.new()
	var token := "b".repeat(64)
	var adapter_arguments := PackedStringArray([
		"--ocp-bridge-dir=C:/Users/example/OCP Runtime/session",
		"--ocp-bridge-token=%s" % token,
	])
	var first := launcher.build_launch_arguments(
		&"chat",
		"C:/OCP/apps/desktop-shell",
		true,
		adapter_arguments,
		false
	)
	var second := launcher.build_launch_arguments(
		&"chat",
		"C:/OCP/apps/desktop-shell",
		true,
		adapter_arguments,
		false
	)
	var bridge_continuity := first == second \
		and first.size() == 5 \
		and first[1] == "--ocp-open=chat" \
		and first[2] == "--ocp-source=hover-menu" \
		and first[3] == adapter_arguments[0] \
		and first[4] == adapter_arguments[1]

	var ok := pet_routes_existing_chat and no_new_chat_turn and bridge_continuity
	print("[PET-MINI-CHAT] route=", pet_routes_existing_chat,
		" no_new_turn=", no_new_chat_turn,
		" bridge_continuity=", bridge_continuity,
		" ok=", ok)
	if launcher is Object and is_instance_valid(launcher):
		launcher.free()
	holder.queue_free()
	quit(0 if ok else 1)
