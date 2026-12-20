extends SceneTree

const NativeHostLifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

class FakeBridge:
	extends Node
	var commit_calls: Array[Vector2] = []
	var movement_calls: Array[String] = []
	var commit_result := true
	var movement_result := true

	func commit_companion_position(_companion_id: String, x: float, y: float) -> bool:
		commit_calls.append(Vector2(x, y))
		return commit_result

	func request_companion_movement(_companion_id: String, action: String) -> bool:
		movement_calls.append(action)
		return movement_result

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var bus := EventBusScript.new()
	var bridge := FakeBridge.new()
	var lifecycle = NativeHostLifecycleScript.new()
	for node in [bus, bridge, lifecycle]:
		holder.add_child(node)
	lifecycle.event_bus = bus
	lifecycle.bridge = bridge

	var events: Array[Dictionary] = []
	bus.event_published.connect(func(topic: StringName, payload: Dictionary) -> void:
		events.append({"topic": topic, "payload": payload.duplicate(true)}))

	var feet := Vector2(640.0, 420.0)
	lifecycle._arm_native_drag_commit_watchdog(feet)
	lifecycle.native_drag_commit_started_ms = Time.get_ticks_msec() - lifecycle.NATIVE_DRAG_COMMIT_ACK_TIMEOUT_MS - 1
	lifecycle._check_native_drag_commit_watchdog()
	var retry_ok: bool = lifecycle.native_drag_commit_pending \
		and lifecycle.native_drag_commit_retry_count == 1 \
		and bridge.commit_calls == [feet] \
		and events.any(func(entry: Dictionary) -> bool: return entry.topic == &"character.drag_commit_retry")

	lifecycle.native_drag_commit_started_ms = Time.get_ticks_msec() - lifecycle.NATIVE_DRAG_COMMIT_ACK_TIMEOUT_MS - 1
	lifecycle._check_native_drag_commit_watchdog()
	var recovery_ok: bool = not lifecycle.native_drag_commit_pending \
		and bridge.movement_calls == ["detach"] \
		and events.any(func(entry: Dictionary) -> bool:
			return entry.topic == &"character.drag_commit_recovered" \
				and str(entry.payload.get("reason", "")) == "ack-timeout" \
				and bool(entry.payload.get("accepted", false)))

	lifecycle._arm_native_drag_commit_watchdog(feet)
	lifecycle._on_presentation_state({
		"desktopFeet": feet,
		"movementState": "airborne-falling",
		"attachmentState": "airborne",
		"surfaceKind": "desktop_air",
		"updateKind": "drag-commit",
		"sequence": 7,
	})
	var ack_ok: bool = not lifecycle.native_drag_commit_pending

	var ok: bool = retry_ok and recovery_ok and ack_ok
	print("[NATIVE-DRAG-WATCHDOG] retry=", retry_ok, " recovery=", recovery_ok, " ack=", ack_ok, " ok=", ok)
	holder.free()
	quit(0 if ok else 1)
