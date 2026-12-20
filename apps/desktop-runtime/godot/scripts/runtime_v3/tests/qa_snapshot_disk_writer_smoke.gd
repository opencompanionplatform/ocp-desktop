extends SceneTree
## QA-only worker contract: bounded latest snapshot, no autonomous heartbeat,
## and explicit stop waits for the final connected generation to land.
const Writer = preload("res://scripts/runtime_v3/services/qa_snapshot_disk_writer.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var folder := ProjectSettings.globalize_path("user://qa_snapshot_worker_smoke_%d" % Time.get_ticks_usec())
	var made := DirAccess.make_dir_recursive_absolute(folder) == OK
	var writer = Writer.new()
	var started := made and writer.start(folder)
	var oversized_refused := false
	var live_pump := false
	if started:
		writer.submit(JSON.stringify({"schemaVersion": 1, "status": "connected", "sequence": -10}))
		var deadline := Time.get_ticks_msec() + 4000
		while Time.get_ticks_msec() < deadline:
			writer.pump()
			if int(writer.status().get("written", 0)) > 0:
				live_pump = true
				break
			await create_timer(0.02).timeout
		oversized_refused = not writer.submit("x".repeat(Writer.MAX_QA_SNAPSHOT_BYTES + 1))
		for i in range(39):
			writer.submit(JSON.stringify({"schemaVersion": 1, "status": "connected", "sequence": i}))
		var detached := {"schemaVersion": 1, "status": "connected", "sequence": 39, "nested": {"value": "original"}}
		writer.submit_projection(detached)
		detached["sequence"] = 999
		detached["nested"]["value"] = "mutated"
		writer.stop()
	var status: Dictionary = writer.status()
	var path := folder.path_join("state.json")
	var state: Dictionary = {}
	if FileAccess.file_exists(path):
		var parsed: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
		if parsed is Dictionary:
			state = parsed
	var terminal_order_ok := int(state.get("sequence", -1)) == 39 \
		and str(state.get("status", "")) == "connected" \
		and str(state.get("nested", {}).get("value", "")) == "original"
	var no_fake_heartbeat: bool = status.get("written", 0) > 0 \
		and status.get("last_error", FAILED) == OK
	var terminal_ok := Writer.publish_state(folder, JSON.stringify({"status": "unavailable"}), 5) == OK
	await create_timer(0.05).timeout
	terminal_ok = terminal_ok and str(JSON.parse_string(FileAccess.get_file_as_string(path)).get("status", "")) == "unavailable" and not writer.submit("{}")
	var result: bool = made and started and live_pump and oversized_refused and terminal_order_ok and no_fake_heartbeat and terminal_ok
	print("[OcpQaSnapshotPipeline] live_pump=", live_pump, " terminal=", terminal_ok)
	print("[OcpQaSnapshotWriter] created=%s started=%s bounded=%s final=%s lastError=%s writes=%s coalesced=%s ok=%s" % [
		made, started, oversized_refused, terminal_order_ok,
		status.get("last_error", -1), status.get("written", 0), status.get("coalesced", 0), result
	])
	if FileAccess.file_exists(path):
		DirAccess.remove_absolute(path)
	DirAccess.remove_absolute(folder)
	quit(0 if result else 1)
