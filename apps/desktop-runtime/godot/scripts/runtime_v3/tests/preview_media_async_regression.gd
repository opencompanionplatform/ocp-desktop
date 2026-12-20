extends SceneTree
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Writer = preload("res://scripts/runtime_v3/services/preview_media_disk_writer.gd")
func _initialize() -> void:
	call_deferred("_run")
func _run() -> void:
	var dir := ProjectSettings.globalize_path("user://preview-media-async-%d" % Time.get_ticks_usec())
	DirAccess.make_dir_recursive_absolute(dir)
	var adapter := Adapter.new()
	root.add_child(adapter)
	adapter.session_directory = dir
	var writer := Writer.new()
	if not writer.start(dir):
		adapter.free()
		quit(1)
		return
	adapter.preview_media_writer = writer
	var thumbs := {}
	for index in range(7):
		thumbs["clip_%d" % index] = "A".repeat(65536)
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.qa"
	adapter.preview_state["version"] = "1.0.0"
	adapter.preview_state["selectedAnimation"] = "idle"
	adapter.preview_state["clipThumbnailPngBase64"] = thumbs
	adapter.preview_state["framePngBase64"] = "A".repeat(262144)
	adapter.preview_state["frameWidth"] = 512
	adapter.preview_state["frameHeight"] = 512
	var begin := Time.get_ticks_usec()
	for i in range(240):
		adapter._write_preview_media()
	var submit_ms := float(Time.get_ticks_usec()-begin)/240000.0
	var pending_ok: bool = int(writer.status().get("pending")) <= 1
	var deadline := Time.get_ticks_msec() + 3000
	while int(writer.status().get("published_revision")) < 240 and Time.get_ticks_msec() < deadline:
		await process_frame
	var file_path := dir.path_join("preview-media.json")
	var first: Variant = JSON.parse_string(FileAccess.get_file_as_string(file_path))
	var payload_ok: bool = first is Dictionary and int(first.get("revision")) == 240 and str(first.get("framePngBase64")).length() == 262144 and first.get("clipThumbnailPngBase64").size() == 7
	adapter._close_preview()
	var epoch_ok: bool = adapter._preview_state_without_media().get("mediaGeneration") == 1
	adapter._stop_preview_media_writer(true)
	var last: Variant = JSON.parse_string(FileAccess.get_file_as_string(file_path))
	var terminal_ok: bool = last is Dictionary and int(last.get("generation")) == 1 and int(last.get("revision")) == 241 and last.get("framePngBase64") == "" and last.get("clipThumbnailPngBase64").is_empty()
	var status: Dictionary = writer.status()
	var joined: bool = adapter.preview_media_writer == null and int(status.get("failures")) == 0 and int(status.get("published_revision")) == 241
	var coalesced: bool = int(status.get("coalesced")) > 0
	print("[PreviewMediaAsync] bounded=%s payload=%s epoch=%s terminal=%s joined=%s coalesced=%s submit_ms=%.3f status=%s" % [pending_ok,payload_ok,epoch_ok,terminal_ok,joined,coalesced,submit_ms,status])
	adapter.free()
	DirAccess.remove_absolute(file_path)
	DirAccess.remove_absolute(dir)
	quit(0 if pending_ok and payload_ok and epoch_ok and terminal_ok and joined and coalesced else 1)
