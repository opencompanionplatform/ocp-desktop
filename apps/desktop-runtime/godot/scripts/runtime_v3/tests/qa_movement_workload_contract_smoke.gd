extends SceneTree

const Workload = preload("res://scripts/runtime_v3/core/qa_movement_workload.gd")
const Floor = preload("res://scripts/runtime_v3/controllers/autonomous_floor_walk_controller.gd")
const Presence = preload("res://scripts/runtime_v3/controllers/offline_presence_controller.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

class FakeContext:
	extends Node
	signal context_changed(section: StringName)
	var settings := {"offline_presence_enabled": true}
	var runtime_config := {}
	var window := {"hidden_to_tray": false}
	var character := {}

class FakeBridge:
	extends Node
	var requests: Array[String] = []
	func request_companion_movement(_id: String, action: String) -> bool:
		requests.append(action)
		return true

class FakeServices:
	extends Node
	var bridge_adapter: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var names := ["OCP_QA_MOVEMENT_WORKLOAD", "OCP_QA_PERF_LOG", "OCP_NATIVE_HOST_EMBED", "OCP_MOVEMENT_TRANSPORT", "OCP_QA_ASYNC_SNAPSHOT_IO", "OCP_SNAPSHOT_PRODUCER_LEASE"]
	var prior := {}
	for name in names:
		prior[name] = OS.get_environment(name)
		OS.set_environment(name, "")
	OS.set_environment(names[0], "deterministic-v1")
	var flag_alone_rejected := not Workload.enabled()
	for name in [names[1], names[2], names[4], names[5]]:
		OS.set_environment(name, "1")
	OS.set_environment(names[3], "udp")
	var exact_profile := Workload.enabled()
	OS.set_environment(names[3], "file")
	var file_rejected := not Workload.enabled()
	OS.set_environment(names[3], "udp")
	var holder := Node.new()
	root.add_child(holder)
	var context := FakeContext.new()
	var bus := Bus.new()
	var bridge := FakeBridge.new()
	var services := FakeServices.new()
	var floor := Floor.new()
	var presence := Presence.new()
	var machine := Node.new()
	for node in [context, bus, bridge, services, floor, presence, machine]:
		holder.add_child(node)
	services.bridge_adapter = bridge
	floor.configure(context, bus, services, machine)
	presence.configure(context, bus, services, machine)
	floor.start()
	presence.start()
	floor.set_process(false)
	presence.set_process(false)
	var profiles_ok := floor.qa_movement_workload and presence.qa_movement_workload \
		and floor._behavior_profile(0) == Workload.profile(0) \
		and floor._behavior_profile(1) == Workload.profile(1) \
		and floor._behavior_profile(2) == Workload.profile(0) \
		and floor.rest_interval_seconds == 3.0 and not floor.autonomous_teleport_enabled
	floor.last_surface_kind = "desktop_floor"
	floor.last_movement_state = "stationary"
	floor.hover_menu_active = true
	var hover_protected := not floor._start_next_action()
	# Suppressing the native companion invalidates the hidden hover session,
	# even if the file-backed hover-leave event was missed.
	bus.publish(&"companion.presentation_suppressed_changed", {"suppressed": true})
	var hide_released := not floor.hover_menu_active and not floor._start_next_action()
	bus.publish(&"character.hover_entered", {"source": "native-host"})
	var hidden_hover_ignored := not floor.hover_menu_active
	bus.publish(&"companion.presentation_suppressed_changed", {"suppressed": false})
	var restored := not floor.presentation_suppressed and not floor.hover_menu_active
	floor.dragging = true
	var drag_protected := not floor._start_next_action()
	floor.dragging = false
	context.settings["offline_presence_enabled"] = false
	var disabled_protected := not floor._start_next_action()
	context.settings["offline_presence_enabled"] = true
	floor.chat_focus_active = true
	var chat_protected := not floor._start_next_action()
	floor.chat_focus_active = false
	var started := floor._start_next_action() and bridge.requests == ["walk-left"] and floor.walk_start_ack_pending
	floor._on_physics_moved({"companionId":"default","movementState":"walking","surfaceKind":"desktop_floor","velocity":Vector2(-1.0,0.0)})
	var canonical := not floor.walk_start_ack_pending
	presence._process(300.0)
	var ambient_suppressed := not presence.sleeping and not presence.sitting and presence.stationary_seconds == 0.0
	floor.stop()
	presence.stop()
	holder.free()
	for name in names:
		OS.set_environment(name, str(prior[name]))
	var ok := flag_alone_rejected and exact_profile and file_rejected and profiles_ok and hover_protected and hide_released and hidden_hover_ignored and restored and drag_protected and disabled_protected and chat_protected and started and canonical and ambient_suppressed
	print("[QaMovementWorkload] exact=", exact_profile, " isolated=", flag_alone_rejected and file_rejected, " profile=", profiles_ok, " user_guards=", hover_protected and drag_protected and disabled_protected and chat_protected, " hide_restore=", hide_released and hidden_hover_ignored and restored, " canonical=", canonical, " ambient=", ambient_suppressed, " ok=", ok)
	quit(0 if ok else 1)
