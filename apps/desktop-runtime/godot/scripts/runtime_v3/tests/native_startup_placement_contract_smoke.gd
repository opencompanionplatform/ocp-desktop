extends SceneTree

const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")

class FakeBridge extends Node:
	func attach_render_surface(_id: String, _token: String) -> bool:
		return true
	func set_render_client_size(_width: int, _height: int) -> bool:
		return true

func _initialize() -> void:
	call_deferred("_run")

func _spawn() -> Dictionary:
	return {
		"companionId": "default", "bodyId": 1, "sequence": 1,
		"desktopFeet": Vector2(640, 752), "updateKind": "spawn",
		"movementState": "stationary", "attachmentState": "grounded",
		"surfaceKind": "desktop_floor",
	}

func _new_lifecycle(context: Node, bridge: Node, path: String) -> Node:
	var lifecycle = LifecycleScript.new()
	get_root().add_child(lifecycle)
	lifecycle.context = context
	lifecycle.bridge = bridge
	lifecycle.command_path = path
	lifecycle.host_token = "startup-placement-test-token"
	return lifecycle

func _run() -> void:
	var context = ContextScript.new()
	get_root().add_child(context)
	context.update_runtime_config({"native_presentation_enabled": true})
	var bridge := FakeBridge.new()
	get_root().add_child(bridge)
	var path := OS.get_temp_dir().path_join("ocp-native-startup-placement-%d.json" % OS.get_process_id())
	var lifecycle = _new_lifecycle(context, bridge, path)
	# Actual cold start ordering: Kernel spawn -> character.loaded -> HWND attach.
	lifecycle._on_presentation_state(_spawn())
	lifecycle._on_character_loaded({"ok": true})
	var cached: bool = lifecycle.latest_presentation_state.get("desktopFeet", Vector2.ZERO) == Vector2(640, 752)
	var before_attach := not FileAccess.file_exists(path)
	lifecycle._on_embedded()
	var parsed: Variant = JSON.parse_string(FileAccess.get_file_as_string(path)) if FileAccess.file_exists(path) else {}
	var move: Dictionary = parsed if parsed is Dictionary else {}
	var first: bool = cached and before_attach and move.get("status") == "move-request" \
		and move.get("desktop_feet") == [640.0, 752.0] and int(move.get("sequence", -1)) == 1 \
		and int(move.get("move_epoch", -1)) == 2 and move.get("physics_committed") == false
	# Character replacement still increments epoch and invalidates old feet.
	lifecycle._on_character_loaded({"ok": true})
	var swap: bool = lifecycle.latest_presentation_state.is_empty() and lifecycle.last_physics_sequence == -1 and lifecycle.move_epoch == 3
	lifecycle.free()
	DirAccess.remove_absolute(path)
	# A first load with no spawn must not invent one or preserve a later swap.
	lifecycle = _new_lifecycle(context, bridge, path)
	lifecycle._on_character_loaded({"ok": true})
	lifecycle._on_presentation_state(_spawn())
	lifecycle._on_character_loaded({"ok": true})
	var late_swap: bool = lifecycle.latest_presentation_state.is_empty()
	lifecycle.free()
	# Non-spawn state must never become an initial placement replay.
	lifecycle = _new_lifecycle(context, bridge, path)
	var continuous := _spawn()
	continuous["updateKind"] = "continuous"
	lifecycle._on_presentation_state(continuous)
	lifecycle._on_character_loaded({"ok": true})
	var nonspawn: bool = lifecycle.latest_presentation_state.is_empty()
	lifecycle.free()
	bridge.free()
	context.free()
	var ok := first and swap and late_swap and nonspawn
	print("[NativeStartupPlacement] first_spawn_replayed=%s swap_reset=%s late_swap_reset=%s nonspawn_reset=%s ok=%s" % [first, swap, late_swap, nonspawn, ok])
	quit(0 if ok else 1)
