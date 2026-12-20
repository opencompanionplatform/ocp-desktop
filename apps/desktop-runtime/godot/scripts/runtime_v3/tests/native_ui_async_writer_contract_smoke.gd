extends SceneTree

const Writer = preload("res://scripts/runtime_v3/services/native_ui_disk_writer.gd")
const Lifecycle = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var folder := ProjectSettings.globalize_path("user://native-ui-worker-%d" % Time.get_ticks_usec())
	DirAccess.make_dir_recursive_absolute(folder)
	var path := folder.path_join("ui.json")
	var context := Context.new()
	root.add_child(context)
	context.update_runtime_config({"native_presentation_enabled": true})
	var lifecycle := Lifecycle.new()
	root.add_child(lifecycle)
	lifecycle.context = context
	lifecycle.set_process(false)
	lifecycle.host_token = "qa-fixture-token"
	lifecycle.ui_command_path = path
	var armed := lifecycle._start_ui_writer()
	if not armed:
		push_error("UI worker fixture start failed")
		quit(1)
		return
	var a := Rect2(0.1, 0.1, 0.5, 0.6)
	var b := Rect2(0.2, 0.2, 0.5, 0.6)
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": a})
	var first := lifecycle.ui_writer_revision
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": a})
	var dedup := lifecycle.ui_writer_revision == first
	lifecycle._send_presentation_geometry_state(1.0)
	lifecycle._write_native_visibility_request(false)
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": b})
	lifecycle._write_ui_command({"status":"voice-state", "token":lifecycle.host_token, "capture_active":false})
	# Burst latest-value changes while worker can be busy. No owner wait.
	for i in range(64):
		lifecycle._write_ui_command({"status":"theme-request", "token":lifecycle.host_token, "theme":"solid" if i < 63 else "glass"})
	lifecycle._write_native_visibility_request(true)
	var wanted := lifecycle.ui_writer_revision
	var writer: RefCounted = lifecycle.ui_disk_writer
	lifecycle._stop_ui_writer()
	var status: Dictionary = writer.status()
	var document: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	var by_status := {}
	var ordered := true
	var previous := -1
	if document is Dictionary:
		for command in document.get("commands", []):
			var sequence := int(command.get("sequence", 0))
			ordered = ordered and sequence > previous
			previous = sequence
			by_status[str(command.get("status", ""))] = command
	var preserved := by_status.has("hitbox-request") and by_status.has("presentation-geometry-state") and by_status.has("voice-state") and by_status.has("visibility-request") and by_status.has("theme-request")
	var latest := false
	if preserved:
		var hit: Array = by_status["hitbox-request"]["normalized_hitbox"]
		latest = is_equal_approx(float(hit[0]), b.position.x) and bool(by_status["visibility-request"]["visible"]) and by_status["theme-request"]["theme"] == "glass"
	var drain := int(status.get("published", -1)) == wanted and int(status.get("errors", -1)) == 0
	lifecycle._on_native_hitbox_changed({"normalized_hitbox": a})
	var closed: bool = lifecycle.ui_writer_revision == wanted and not writer.submit("{}", wanted + 1)
	lifecycle.free()
	context.free()
	# Worker failure is explicit and can be recovered by a newer complete snapshot.
	var retry_dir := folder.path_join("missing")
	var retry_path := retry_dir.path_join("ui.json")
	var retry := Writer.new()
	var failure := retry.start(retry_path) and retry.submit("{\"value\":1}", 1)
	var deadline := Time.get_ticks_msec() + 4000
	while int(retry.status().get("completed", 0)) < 1 and Time.get_ticks_msec() < deadline:
		await process_frame
	failure = failure and int(retry.status().get("errors", 0)) == 1 and int(retry.status().get("published", -1)) == 0
	DirAccess.make_dir_recursive_absolute(retry_dir)
	var recovery := retry.submit("{\"value\":2}", 2)
	retry.stop()
	recovery = recovery and int(retry.status().get("published", 0)) == 2 and FileAccess.get_file_as_string(retry_path) == "{\"value\":2}"
	DirAccess.remove_absolute(retry_path)
	DirAccess.remove_absolute(retry_dir)
	DirAccess.remove_absolute(path)
	DirAccess.remove_absolute(folder)
	var ok := armed and dedup and ordered and preserved and latest and drain and closed and failure and recovery
	print("[NativeUiAsyncWriter] dedup=", dedup, " ordered=", ordered, " states=", preserved, " latest=", latest, " drain=", drain, " closed=", closed, " failure=", failure, " recovery=", recovery, " coalesced=", status.get("coalesced", 0), " ok=", ok)
	quit(0 if ok else 1)
