extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Writer = preload("res://scripts/runtime_v3/services/qa_snapshot_disk_writer.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var folder := ProjectSettings.globalize_path("user://qa_preview_exit_%d" % Time.get_ticks_usec())
	var made := DirAccess.make_dir_recursive_absolute(folder) == OK
	var adapter := Adapter.new()
	root.add_child(adapter)
	adapter.preview_load_thread = Thread.new()
	adapter.preview_load_animation = "idle"
	var worker_started := adapter.preview_load_thread.start(func() -> Dictionary:
		OS.delay_msec(80)
		return {"ok": true})
	var writer := Writer.new()
	var writer_started := made and writer.start(folder)
	if writer_started:
		adapter.qa_snapshot_disk_writer = writer
		writer.submit(JSON.stringify({"status": "connected", "sequence": 1}))
	var before: int = adapter.preview_generation
	root.remove_child(adapter)
	var joined := worker_started == OK and adapter.preview_load_thread == null
	var writer_joined := writer_started and adapter.qa_snapshot_disk_writer == null and not writer.submit("{}")
	var invalidated: bool = adapter.stopping and adapter.preview_generation > before
	# Explicit cleanup on RED prevents the fixture itself from leaking workers.
	if adapter.preview_load_thread != null:
		adapter._join_preview_load_thread()
	if adapter.qa_snapshot_disk_writer != null:
		writer.stop()
		adapter.qa_snapshot_disk_writer = null
	adapter.free()
	var state_path := folder.path_join("state.json")
	if FileAccess.file_exists(state_path):
		DirAccess.remove_absolute(state_path)
	DirAccess.remove_absolute(folder)
	print("[PreviewExitWorker] worker_joined=%s writer_joined=%s generation_invalidated=%s" % [joined, writer_joined, invalidated])
	quit(0 if joined and writer_joined and invalidated else 1)
