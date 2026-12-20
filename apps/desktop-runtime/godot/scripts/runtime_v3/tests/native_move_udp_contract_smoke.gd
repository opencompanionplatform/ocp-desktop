extends SceneTree
## QA-only contract: continuous native moves use localhost UDP, while
## spawn/transition/drag commit and restart remain in reliable file IPC.
const Lifecycle = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")

func _initialize() -> void:
	call_deferred("_run")

func _read_file(path: String) -> Dictionary:
	var parsed: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	return parsed if parsed is Dictionary else {}

func _run() -> void:
	var receiver := PacketPeerUDP.new()
	if receiver.bind(0, "127.0.0.1") != OK:
		push_error("localhost UDP port unavailable")
		quit(1)
		return
	var sender := PacketPeerUDP.new()
	if sender.set_dest_address("127.0.0.1", receiver.get_local_port()) != OK:
		push_error("localhost UDP destination unavailable")
		quit(1)
		return
	var lifecycle = Lifecycle.new()
	get_root().add_child(lifecycle)
	var file := ProjectSettings.globalize_path("user://qa-move-udp-control.json")
	lifecycle.host_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	lifecycle.command_path = file
	lifecycle.attached = true
	lifecycle.movement_udp_enabled = true
	lifecycle.movement_udp_sender = sender
	var sample := {
		"desktopFeet": Vector2(100, 200), "sequence": 1,
		"movementState": "stationary", "surfaceKind": "floor",
		"attachmentState": "ground", "updateKind": "spawn",
	}
	lifecycle._on_presentation_state(sample)
	var spawn := _read_file(file)
	var spawn_reliable: bool = spawn.get("status", "") == "move-request" \
		and int(spawn.get("sequence", -1)) == 1
	var walking := sample.duplicate(true)
	walking["sequence"] = 2
	walking["movementState"] = "walking"
	walking["updateKind"] = "continuous"
	lifecycle._on_presentation_state(walking)
	var transition := _read_file(file)
	var transition_reliable: bool = int(transition.get("sequence", -1)) == 2
	var next := walking.duplicate(true)
	next["sequence"] = 3
	next["desktopFeet"] = Vector2(115, 200)
	lifecycle._on_presentation_state(next)
	await create_timer(0.02).timeout
	var udp_received := false
	while receiver.get_available_packet_count() > 0:
		var value: Variant = JSON.parse_string(receiver.get_packet().get_string_from_utf8())
		if value is Dictionary and int(value.get("sequence", -1)) == 3 \
			and value.get("token", "") == lifecycle.host_token \
			and value.get("visibility_desired", false) == true:
			udp_received = true
	var file_unchanged: bool = int(_read_file(file).get("sequence", -1)) == 2
	var hang := next.duplicate(true)
	hang["sequence"] = 4
	hang["movementState"] = "hanging"
	lifecycle._on_presentation_state(hang)
	var hang_reliable: bool = int(_read_file(file).get("sequence", -1)) == 4
	var drag := hang.duplicate(true)
	drag["sequence"] = 5
	drag["updateKind"] = "drag-commit"
	lifecycle._on_presentation_state(drag)
	var drag_reliable: bool = int(_read_file(file).get("sequence", -1)) == 5
	lifecycle._on_character_loaded({})
	var restarted := sample.duplicate(true)
	restarted["sequence"] = 1
	lifecycle._on_presentation_state(restarted)
	var epoch_reliable: bool = int(_read_file(file).get("move_epoch", -1)) == 2
	# Fail temporary creation without touching the destination checkpoint.
	var before_failure := FileAccess.get_file_as_string(file)
	var temporary := file + ".runtime.tmp"
	var made_directory := DirAccess.make_dir_absolute(temporary) == OK
	var before_errors: int = lifecycle.movement_command_file_failures
	if made_directory:
		lifecycle._write_command_to_inner(file, {"sequence": 999})
	var failure_preserved: bool = made_directory and lifecycle.movement_command_file_failures == before_errors + 1 and FileAccess.get_file_as_string(file) == before_failure
	if made_directory:
		DirAccess.remove_absolute(temporary)
	print("[NativeMoveFileFailure] checkpoint_preserved=", failure_preserved)
	var ok: bool = spawn_reliable and transition_reliable and udp_received \
		and file_unchanged and hang_reliable and drag_reliable and epoch_reliable and failure_preserved
	print("[NativeMoveUDP] spawn_file=%s transition_file=%s stream_udp=%s file_unchanged=%s hang_file=%s drag_file=%s epoch_file=%s ok=%s" % [
		spawn_reliable, transition_reliable, udp_received, file_unchanged,
		hang_reliable, drag_reliable, epoch_reliable, ok,
	])
	receiver.close()
	DirAccess.remove_absolute(file)
	lifecycle.free()
	quit(0 if ok else 1)
