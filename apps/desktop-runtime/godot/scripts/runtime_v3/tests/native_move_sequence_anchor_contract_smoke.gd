extends SceneTree

const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")

func _initialize() -> void:
	call_deferred("_run")

func _read_command(path: String) -> Dictionary:
	var value: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	return value if value is Dictionary else {}

func _anchor_matches(value: Variant, x: float, y: float) -> bool:
	return value is Array and (value as Array).size() == 2 \
		and absf(float(value[0]) - x) < 0.001 and absf(float(value[1]) - y) < 0.001

func _run() -> void:
	var lifecycle = LifecycleScript.new()
	get_root().add_child(lifecycle)
	var context = ContextScript.new()
	get_root().add_child(context)
	context.update_runtime_config({"native_presentation_enabled": true})
	lifecycle.context = context
	var path := ProjectSettings.globalize_path("user://qa-native-move-sequence-contract.json")
	lifecycle.attached = true
	lifecycle.command_path = path
	lifecycle.host_token = "qa-token"
	lifecycle.pending_native_anchor = Vector2(0.5, 0.26)
	var base := {
		"desktopFeet": Vector2(128.0, 12.0), "movementState": "hanging",
		"surfaceKind": "monitor_edge", "attachmentState": "attached",
		"sequence": 100, "updateKind": "continuous"
	}
	lifecycle._on_presentation_state(base)
	var first := _read_command(path)
	var first_ok: bool = int(first.get("sequence", -1)) == 100 \
		and int(first.get("move_epoch", 0)) == 1 \
		and _anchor_matches(first.get("normalized_anchor", []), 0.5, 0.26) \
		and first.get("status", "") == "move-request"
	var newer := base.duplicate(true)
	newer["sequence"] = 103
	newer["desktopFeet"] = Vector2(155.0, 12.0)
	lifecycle._on_presentation_state(newer)
	var latest := _read_command(path)
	var latest_ok: bool = int(latest.get("sequence", -1)) == 103
	var old := base.duplicate(true)
	old["sequence"] = 101
	old["desktopFeet"] = Vector2(600.0, 20.0)
	lifecycle._on_presentation_state(old)
	lifecycle._on_presentation_state(newer)
	var after_stale := _read_command(path)
	var stale_rejected: bool = int(after_stale.get("sequence", -1)) == 103 \
		and after_stale.get("desktop_feet", []) == [155.0, 12.0] \
		and (lifecycle.latest_presentation_state.get("desktopFeet", Vector2.ZERO) as Vector2).is_equal_approx(Vector2(155.0, 12.0))
	var restore := lifecycle._restore_request_payload()
	var restore_ok: bool = restore.get("desktop_feet", []) == [155.0, 12.0] \
		and _anchor_matches(restore.get("normalized_anchor", []), 0.5, 0.26)
	lifecycle._on_native_anchor_changed({"normalized_anchor": Vector2(0.5, 0.91)})
	var after_anchor := _read_command(path)
	var no_ui_shift: bool = int(after_anchor.get("sequence", -1)) == 103
	var move := newer.duplicate(true)
	move["sequence"] = 104
	lifecycle._on_presentation_state(move)
	var after_move := _read_command(path)
	var anchor_in_move: bool = _anchor_matches(after_move.get("normalized_anchor", []), 0.5, 0.91)
	# A physics update may precede HWND adoption. Its newest cached position
	# must be replayed exactly once after the surface is attached.
	lifecycle.attached = false
	var preattach := move.duplicate(true)
	preattach["sequence"] = 105
	preattach["desktopFeet"] = Vector2(245.0, 10.0)
	lifecycle._on_presentation_state(preattach)
	var while_detached := _read_command(path)
	var cached_only: bool = int(while_detached.get("sequence", -1)) == 104
	lifecycle.attached = true
	lifecycle.replaying_latest_canonical = true
	lifecycle._on_presentation_state(lifecycle.latest_presentation_state.duplicate(true))
	lifecycle.replaying_latest_canonical = false
	var after_replay := _read_command(path)
	var replay_once: bool = cached_only and int(after_replay.get("sequence", -1)) == 105 \
		and after_replay.get("desktop_feet", []) == [245.0, 10.0]
	lifecycle._on_character_loaded({})
	var generation_reset: bool = lifecycle.move_epoch == 2 \
		and lifecycle.last_physics_sequence == -1 \
		and lifecycle.latest_presentation_state.is_empty()
	var reset_move := base.duplicate(true)
	reset_move["sequence"] = 1
	lifecycle._on_presentation_state(reset_move)
	var after_reset := _read_command(path)
	var epoch_ok: bool = generation_reset \
		and int(after_reset.get("move_epoch", 0)) == 2 \
		and int(after_reset.get("sequence", 0)) == 1
	var ok: bool = first_ok and latest_ok and stale_rejected and restore_ok and no_ui_shift and anchor_in_move and replay_once and epoch_ok
	print("[NativeMoveSequence] first=%s latest=%s stale_rejected=%s restore=%s no_ui_shift=%s anchor_atomic=%s replay=%s epoch=%s ok=%s" % [
		first_ok, latest_ok, stale_rejected, restore_ok, no_ui_shift, anchor_in_move, replay_once, epoch_ok, ok
	])
	DirAccess.remove_absolute(path)
	lifecycle.free()
	context.free()
	quit(0 if ok else 1)
