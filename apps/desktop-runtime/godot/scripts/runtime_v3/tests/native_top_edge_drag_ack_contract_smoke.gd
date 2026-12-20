extends SceneTree
## Regression: native drag-release ACK may arrive synchronously inside the
## bridge commit call, especially when dropping near the top of a monitor.
const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

class ImmediateAckBridge:
	extends Node
	var lifecycle: Node
	var calls: Array[Vector2] = []
	var detach_calls := 0
	var accept := true
	var next_sequence := 100

	func commit_companion_position(_companion_id: String, x: float, y: float) -> bool:
		var feet := Vector2(x, y)
		calls.append(feet)
		if accept:
			next_sequence += 1
			# Deliberately publish before returning from commit().
			lifecycle._on_presentation_state({
				"companionId": "default",
				"desktopFeet": feet,
				"movementState": "airborne-falling",
				"attachmentState": "airborne",
				"surfaceKind": "desktop_air",
				"updateKind": "drag-commit",
				"sequence": next_sequence,
			})
		return accept

	func request_companion_movement(_companion_id: String, action: String) -> bool:
		if action == "detach":
			detach_calls += 1
		return true

class RecordingReliableLane:
	extends RefCounted
	var messages: Array[Dictionary] = []
	func submit(payload: Dictionary, critical: bool) -> bool:
		messages.append({"payload":payload.duplicate(true),"critical":critical})
		return true

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var lifecycle = LifecycleScript.new()
	var bridge := ImmediateAckBridge.new()
	var bus := BusScript.new()
	for node in [bus, bridge, lifecycle]:
		holder.add_child(node)
	lifecycle.bridge = bridge
	lifecycle.event_bus = bus
	bridge.lifecycle = lifecycle
	lifecycle.host_token = "qa-contract-only"
	var event_path := ProjectSettings.globalize_path("user://qa-top-edge-drag-%s.json" % Time.get_ticks_usec())
	lifecycle.event_path = event_path
	var all_ok := true
	# 80%, 90%, 95% from bottom of a 1080px screen => y=216, 108, 54.
	for y in [216.0, 108.0, 54.0]:
		var file := FileAccess.open(event_path, FileAccess.WRITE)
		assert(file != null)
		file.store_string(JSON.stringify({
			"token": lifecycle.host_token,
			"sequence": bridge.next_sequence + 1000,
			"status": "drag-end",
			"desktop_feet_x": 640.0,
			"desktop_feet_y": y,
		}))
		file.close()
		lifecycle._process_native_event()
		var ok: bool = not lifecycle.native_drag_commit_pending 			and bridge.calls.back().is_equal_approx(Vector2(640, y)) 			and bridge.detach_calls == 0
		all_ok = all_ok and ok
		print("[DRAG-TOP-EDGE-QA] y=%s immediate_ack=%s" % [y, ok])
		# The next drag-end must have a new event sequence.
		bridge.next_sequence += 2000
	# Failed commit must retain actual release feet in fallback event.
	bridge.accept = false
	var recovery := {"feet": Vector2.ZERO}
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		if topic == &"character.drag_commit_recovered":
			recovery["feet"] = payload.get("desktopFeet", Vector2.ZERO)
	)
	var file := FileAccess.open(event_path, FileAccess.WRITE)
	file.store_string(JSON.stringify({
		"token": lifecycle.host_token,
		"sequence": bridge.next_sequence + 1000,
		"status": "drag-end",
		"desktop_feet_x": 640.0,
		"desktop_feet_y": 54.0,
	}))
	file.close()
	lifecycle._process_native_event()
	var rejected_ok: bool = not lifecycle.native_drag_commit_pending 		and (recovery["feet"] as Vector2).is_equal_approx(Vector2(640, 54)) 		and bridge.detach_calls == 1
	all_ok = all_ok and rejected_ok
	print("[DRAG-TOP-EDGE-QA] rejected_commit_recovery=%s ok=%s" % [rejected_ok, all_ok])
	# Exercise the actual lifecycle with a recording ACK lane. The native
	# generation is read before the bridge can synchronously publish commit.
	var lane := RecordingReliableLane.new()
	lifecycle.movement_reliable_lane = lane
	lifecycle.movement_udp_enabled = true
	lifecycle.attached = true
	lifecycle.command_path = event_path
	bridge.accept = true
	lifecycle._dispatch_native_event({"token":lifecycle.host_token,"sequence":90001,"status":"drag-begin","drag_generation":1})
	var begin_ok: bool = lifecycle.native_dragging and lifecycle.native_drag_generation == 1
	lifecycle._on_presentation_state({"companionId":"default","desktopFeet":Vector2(300,300),"sequence":bridge.next_sequence+1,"movementState":"walking","updateKind":"continuous"})
	var drag_quiet := lane.messages.is_empty()
	bridge.next_sequence += 2
	lifecycle._dispatch_native_event({"token":lifecycle.host_token,"sequence":90002,"status":"drag-end","drag_generation":2,"desktop_feet_x":640,"desktop_feet_y":54})
	var commit: Dictionary = lane.messages.back().get("payload",{}) if not lane.messages.is_empty() else {}
	var generation_ok: bool = not lifecycle.native_dragging and not lifecycle.native_drag_commit_pending and commit.get("drag_generation") == 2 and commit.get("update_kind") == "drag-commit"
	lifecycle._dispatch_native_event({"token":lifecycle.host_token,"sequence":90003,"status":"drag-begin","drag_generation":1})
	var stale_ok: bool = not lifecycle.native_dragging and lifecycle.native_drag_generation == 2
	lifecycle._arm_native_drag_commit_watchdog(Vector2(640,54))
	var before := lane.messages.size()
	lifecycle._on_presentation_state({"companionId":"default","desktopFeet":Vector2(350,350),"sequence":bridge.next_sequence+1,"movementState":"walking","updateKind":"continuous"})
	var pending_quiet: bool = lane.messages.size() == before and lifecycle.native_drag_commit_pending
	lifecycle._clear_native_drag_commit_watchdog("test-cleanup")
	lifecycle.movement_reliable_lane = null
	var reliable_ok := begin_ok and drag_quiet and generation_ok and stale_ok and pending_quiet
	print("[DRAG-GENERATION-QA] begin=%s drag_quiet=%s commit_generation=%s stale=%s pending_quiet=%s ok=%s" % [begin_ok,drag_quiet,generation_ok,stale_ok,pending_quiet,reliable_ok])
	all_ok = all_ok and reliable_ok
	DirAccess.remove_absolute(event_path)
	holder.free()
	quit(0 if all_ok else 1)
