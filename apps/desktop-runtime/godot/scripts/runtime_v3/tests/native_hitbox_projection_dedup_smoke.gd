extends SceneTree

const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var context := ContextScript.new()
	root.add_child(context)
	context.update_runtime_config({"native_presentation_enabled": true})
	var lifecycle := LifecycleScript.new()
	root.add_child(lifecycle)
	lifecycle.set_process(false)
	lifecycle.context = context
	lifecycle.host_token = "qa-fixture-token"
	var path := ProjectSettings.globalize_path("user://native-hitbox-dedup-%d.json" % Time.get_ticks_usec())
	lifecycle.ui_command_path = path
	var a := Rect2(0.2, 0.1, 0.6, 0.8)
	var b := Rect2(0.3, 0.2, 0.5, 0.7)
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": a})
	var first := lifecycle.last_ui_state_sequence
	var content := FileAccess.get_file_as_string(path)
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": a})
	var duplicate_ok := first > 0 and lifecycle.last_ui_state_sequence == first and FileAccess.get_file_as_string(path) == content
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": b})
	var changed := lifecycle.last_ui_state_sequence
	var change_ok := changed > first and lifecycle.pending_native_hitbox == b and FileAccess.get_file_as_string(path) != content
	lifecycle.native_visibility_generation += 1
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": b})
	var generation := lifecycle.last_ui_state_sequence
	var generation_ok := generation > changed
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": b, "force_replay": true})
	var replay := lifecycle.last_ui_state_sequence
	var replay_ok := replay > generation
	lifecycle._send_presentation_geometry_state(1.0)
	var geometry := lifecycle.last_ui_state_sequence
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": b})
	var geometry_ok := geometry > replay and lifecycle.last_ui_state_sequence > geometry
	var ok := duplicate_ok and change_ok and generation_ok and replay_ok and geometry_ok
	print("[NativeHitboxDedup] duplicate=", duplicate_ok, " changed=", change_ok, " generation=", generation_ok, " replay=", replay_ok, " geometry=", geometry_ok, " ok=", ok)
	lifecycle.free()
	context.free()
	DirAccess.remove_absolute(path)
	quit(0 if ok else 1)
