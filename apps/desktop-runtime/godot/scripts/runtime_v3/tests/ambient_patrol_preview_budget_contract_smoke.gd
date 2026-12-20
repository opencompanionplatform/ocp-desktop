extends SceneTree
## Regression: an ambient looping clip must yield before an autonomous walk
## reaches Kernel, without canceling protected AI/character-action ownership.

const EventBusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const AnimationScript = preload("res://scripts/runtime_v3/controllers/animation_controller.gd")
const PatrolScript = preload("res://scripts/runtime_v3/controllers/autonomous_floor_walk_controller.gd")
const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class TestContext:
	extends Node
	signal context_changed(section: StringName)
	var character := {}
	var settings := {"offline_presence_enabled": true}
	var window := {"hidden_to_tray": false}
	var runtime_config := {}

class TestBridge:
	extends Node
	var actions: Array[String] = []
	var observed_owner_on_walk := "unknown"
	var animation_controller: Node

	func request_companion_movement(_id: String, action: String) -> bool:
		actions.append(action)
		if action.begins_with("walk"):
			observed_owner_on_walk = str(animation_controller.presentation_source)
		return true

class TestServices:
	extends Node
	var bridge_adapter: Node

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var ctx := TestContext.new()
	var bus := EventBusScript.new()
	var bridge := TestBridge.new()
	var services := TestServices.new()
	var state := Node.new()
	var animator := AnimationScript.new()
	var patrol := PatrolScript.new()
	for node in [ctx, bus, bridge, services, state, animator, patrol]:
		holder.add_child(node)
	services.bridge_adapter = bridge
	bridge.animation_controller = animator
	animator.configure(ctx, bus, services, state)
	patrol.configure(ctx, bus, services, state)
	animator.start()
	patrol.start()
	patrol.set_process(false)
	bus.publish(&"character.presentation_state", {
		"companionId": "default", "movementState": "stationary",
		"surfaceKind": "desktop_floor"
	})
	animator.presentation_lock = true
	animator.presentation_source = "offline-presence"
	animator.presentation_animation = &"think"
	var started := patrol._start_walk()
	var released := started and not animator.presentation_lock \
		and bridge.observed_owner_on_walk == ""
	# Yield events are strictly scoped to ambient playback and can never
	# bypass an AI or uninterruptible character action.
	animator.presentation_lock = true
	animator.presentation_source = "character-action"
	animator.presentation_animation = &"charge_power"
	bus.publish(&"animation.presentation_yield_requested", {"owner": "autonomous-patrol"})
	var protected_action := animator.presentation_lock and animator.presentation_source == "character-action"
	animator.presentation_source = "offline-presence"
	animator.ai_thinking = true
	bus.publish(&"animation.presentation_yield_requested", {"owner": "autonomous-patrol"})
	var protected_ai := animator.presentation_lock and animator.ai_thinking
	animator.ai_thinking = false
	bus.publish(&"animation.presentation_yield_requested", {"owner": "untrusted"})
	var bad_owner_rejected := animator.presentation_lock
	var preview_budget_ok := is_equal_approx(AdapterScript.preview_output_fps(24.0, 60), 6.0) \
		and is_equal_approx(AdapterScript.preview_output_fps(24.0, 30), 12.0) \
		and is_equal_approx(AdapterScript.preview_output_fps(4.0, 60), 4.0)
	var ok: bool = released and protected_action and protected_ai and bad_owner_rejected and preview_budget_ok
	print("[AmbientPatrolPreviewBudget] yielded=%s action_protected=%s ai_protected=%s owner_rejected=%s preview_budget=%s ok=%s" % [
		released, protected_action, protected_ai, bad_owner_rejected, preview_budget_ok, ok
	])
	patrol.stop()
	animator.stop()
	holder.free()
	quit(0 if ok else 1)
