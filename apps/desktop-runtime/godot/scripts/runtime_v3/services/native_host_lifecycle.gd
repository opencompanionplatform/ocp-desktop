extends "res://scripts/runtime_v3/services/runtime_service.gd"
class_name RuntimeV3NativeHostLifecycle
## Opt-in production adapter for one native companion host.
##
## Native owns HWND placement and top-level render-surface adoption. This service only exchanges the
## handoff/render lifecycle and never commits canonical physics positions.

const COMPANION_ID := "default"
const DEFAULT_CLIENT_SIZE := Vector2i(256, 256)
const NATIVE_DRAG_COMMIT_ACK_TIMEOUT_MS := 1500
const NATIVE_DRAG_COMMIT_MAX_RETRIES := 1
const NativeUiDiskWriter = preload("res://scripts/runtime_v3/services/native_ui_disk_writer.gd")
const NativeInputReader = preload("res://scripts/runtime_v3/services/native_input_reader.gd")
var native_input_reader: RefCounted
var native_input_batch: Dictionary = {}
var native_input_reported_pressure := false
var ui_disk_writer: RefCounted
var ui_writer_closed := false
var ui_writer_revision := 0
var ui_writer_observed_errors := 0
var ui_writer_last_retry_ms := 0
var ui_writer_last_completed := 0
var ui_writer_qa := false
var ui_writer_max_owner_ms := 0.0
var ui_writer_owner_submits := 0

var window: Window
var bridge: Node
var coordinator: Node
var handoff_path := ""
var event_path := ""
var command_path := ""
var ui_command_path := ""
# Preserve the latest value of each UI state so rapid writes do not overwrite
# each other before the native host's 50ms UI poll.
var latest_ui_state_commands: Dictionary = {}
var last_ui_state_sequence := 0
var bubble_path := ""
var host_token := ""
var started_at := 0
var ready_written := false
var attached := false
var exit_ready := false
var shutdown_requested := false
var native_dragging := false
var last_physics_sequence := -1
var move_epoch := 1
var replaying_latest_canonical := false
var last_native_event_sequence := -1
var last_bubble_sequence := 0
var latest_presentation_state: Dictionary = {}
var initial_character_load_seen := false
var pending_bubble_payload: Dictionary = {}
var pending_native_hitbox: Rect2 = Rect2()
# Only an identical accepted geometry in the same native visibility
# generation may coalesce. Worker failures invalidate this signature.
var last_hitbox_write_signature: Array = []
var pending_native_anchor: Vector2 = Vector2(0.5, 1.0)
var native_visibility_generation := 0
var native_visibility_desired := true
var chat_focus_active := false
var shell_companion_suppressed := false
var runtime_window_hidden := false
var presentation_suppressed_published := false
var shell_launch_hide_nonce := 0
var latest_voice_capture_active := false
var latest_voice_input_mode := "voice"
var latest_voice_state := "off"
var latest_voice_reason := ""
var latest_voice_presentation_state := "off"
var latest_voice_input_rms := 0.0
var latest_voice_input_peak := 0.0
var latest_voice_input_device := ""
var latest_voice_transcript := ""
var latest_voice_transcript_final := false
var latest_voice_transcript_sequence := 0
var native_drag_commit_pending := false
var native_drag_commit_feet := Vector2.ZERO
var native_drag_commit_started_ms := 0
var native_drag_commit_retry_count := 0
# Versioned localhost datagram stream for continuous movement, enabled by
# bundled production BUILD-INFO or explicit isolated QA flag.
# Critical transitions and restore remain on the existing reliable file lane.
var movement_udp_enabled := false
var movement_udp_sender: PacketPeerUDP = null
const ReliableMovementLane = preload("res://scripts/runtime_v3/services/native_movement_reliable_lane.gd")
var movement_reliable_lane: RefCounted = null
var movement_reliable_shutdown := false
var movement_reliable_failure := false
var native_drag_generation := 0
var movement_udp_last_signature := ""
var movement_udp_send_failures := 0
var movement_udp_reliable_messages := 0
var movement_udp_stream_messages := 0
var movement_command_file_failures := 0


func client_size() -> Vector2i:
	var configured := int(OS.get_environment("OCP_NATIVE_HOST_SIZE"))
	if configured <= 0 and context != null:
		var package_size: Vector2i = context.character.get("render_size", Vector2i.ZERO)
		configured = package_size.x
	if configured >= 128 and configured <= 768:
		return Vector2i(configured, configured)
	return DEFAULT_CLIENT_SIZE


func bind_window(target: Window) -> void:
	window = target


func bind_bridge(target: Node) -> void:
	bridge = target


func bind_coordinator(target: Node) -> void:
	coordinator = target


func start() -> void:
	event_bus.subscribe(&"character.presentation_state", Callable(self, "_on_presentation_state"))
	event_bus.subscribe(&"character.physics_moved", Callable(self, "_on_presentation_state"))
	event_bus.subscribe(&"bubble.requested", Callable(self, "_on_bubble_requested"))
	event_bus.subscribe(&"character.native_hitbox_changed", Callable(self, "_on_native_hitbox_changed"))
	event_bus.subscribe(&"character.native_anchor_changed", Callable(self, "_on_native_anchor_changed"))
	event_bus.subscribe(&"character.presentation_scale_applied", Callable(self, "_on_presentation_scale_applied"))
	event_bus.subscribe(&"character.loaded", Callable(self, "_on_character_loaded"))
	event_bus.subscribe(&"theme.changed", Callable(self, "_on_theme_changed"))
	event_bus.subscribe(&"character.hover_entered", Callable(self, "_on_native_hover_entered"))
	event_bus.subscribe(&"character.hover_exited", Callable(self, "_on_native_hover_exited"))
	event_bus.subscribe(&"sound.master_changed", Callable(self, "_on_master_sound_changed"))
	event_bus.subscribe(&"sound.sfx_changed", Callable(self, "_on_sfx_changed"))
	event_bus.subscribe(&"voice.input_state_changed", Callable(self, "_on_voice_input_state_changed"))
	event_bus.subscribe(&"voice.transcript_interim", Callable(self, "_on_voice_transcript_interim"))
	event_bus.subscribe(&"voice.transcript_final", Callable(self, "_on_voice_transcript_final"))
	event_bus.subscribe(&"voice.user_speech_started", Callable(self, "_on_voice_user_speech_started"))
	event_bus.subscribe(&"voice.live_audio_started", Callable(self, "_on_voice_live_audio_started"))
	event_bus.subscribe(&"voice.live_audio_finished", Callable(self, "_on_voice_live_audio_finished"))
	event_bus.subscribe(&"voice.live_interrupted", Callable(self, "_on_voice_live_interrupted"))
	event_bus.subscribe(&"ai.thinking_started", Callable(self, "_on_ai_thinking_started"))
	event_bus.subscribe(&"ai.thinking_finished", Callable(self, "_on_ai_thinking_finished"))
	event_bus.subscribe(&"tts.started", Callable(self, "_on_tts_started"))
	event_bus.subscribe(&"tts.finished", Callable(self, "_on_tts_terminal"))
	event_bus.subscribe(&"tts.failed", Callable(self, "_on_tts_terminal"))
	event_bus.subscribe(&"tts.interrupted", Callable(self, "_on_tts_terminal"))
	event_bus.subscribe(&"window.hidden_to_tray", Callable(self, "_on_window_hidden"))
	event_bus.subscribe(&"window.restored", Callable(self, "_on_window_restored"))
	event_bus.subscribe(&"system.shutting_down", Callable(self, "_on_shutdown_requested"))
	set_process(false)


func stop() -> void:
	event_bus.unsubscribe(&"character.presentation_state", Callable(self, "_on_presentation_state"))
	event_bus.unsubscribe(&"character.physics_moved", Callable(self, "_on_presentation_state"))
	event_bus.unsubscribe(&"bubble.requested", Callable(self, "_on_bubble_requested"))
	event_bus.unsubscribe(&"character.native_hitbox_changed", Callable(self, "_on_native_hitbox_changed"))
	event_bus.unsubscribe(&"character.native_anchor_changed", Callable(self, "_on_native_anchor_changed"))
	event_bus.unsubscribe(&"character.presentation_scale_applied", Callable(self, "_on_presentation_scale_applied"))
	event_bus.unsubscribe(&"character.loaded", Callable(self, "_on_character_loaded"))
	event_bus.unsubscribe(&"theme.changed", Callable(self, "_on_theme_changed"))
	event_bus.unsubscribe(&"character.hover_entered", Callable(self, "_on_native_hover_entered"))
	event_bus.unsubscribe(&"character.hover_exited", Callable(self, "_on_native_hover_exited"))
	event_bus.unsubscribe(&"sound.master_changed", Callable(self, "_on_master_sound_changed"))
	event_bus.unsubscribe(&"sound.sfx_changed", Callable(self, "_on_sfx_changed"))
	event_bus.unsubscribe(&"voice.input_state_changed", Callable(self, "_on_voice_input_state_changed"))
	event_bus.unsubscribe(&"voice.transcript_interim", Callable(self, "_on_voice_transcript_interim"))
	event_bus.unsubscribe(&"voice.transcript_final", Callable(self, "_on_voice_transcript_final"))
	event_bus.unsubscribe(&"voice.user_speech_started", Callable(self, "_on_voice_user_speech_started"))
	event_bus.unsubscribe(&"voice.live_audio_started", Callable(self, "_on_voice_live_audio_started"))
	event_bus.unsubscribe(&"voice.live_audio_finished", Callable(self, "_on_voice_live_audio_finished"))
	event_bus.unsubscribe(&"voice.live_interrupted", Callable(self, "_on_voice_live_interrupted"))
	event_bus.unsubscribe(&"ai.thinking_started", Callable(self, "_on_ai_thinking_started"))
	event_bus.unsubscribe(&"ai.thinking_finished", Callable(self, "_on_ai_thinking_finished"))
	event_bus.unsubscribe(&"tts.started", Callable(self, "_on_tts_started"))
	event_bus.unsubscribe(&"tts.finished", Callable(self, "_on_tts_terminal"))
	event_bus.unsubscribe(&"tts.failed", Callable(self, "_on_tts_terminal"))
	event_bus.unsubscribe(&"tts.interrupted", Callable(self, "_on_tts_terminal"))
	event_bus.unsubscribe(&"window.hidden_to_tray", Callable(self, "_on_window_hidden"))
	event_bus.unsubscribe(&"window.restored", Callable(self, "_on_window_restored"))
	event_bus.unsubscribe(&"system.shutting_down", Callable(self, "_on_shutdown_requested"))
	set_process(false)
	_stop_native_input_reader()
	_stop_ui_writer()
	_close_reliable_movement()
	if movement_udp_sender != null:
		movement_udp_sender.close()
		movement_udp_sender = null
	movement_udp_enabled = false


func arm() -> void:
	handoff_path = OS.get_environment("OCP_NATIVE_HOST_HANDOFF_PATH")
	event_path = OS.get_environment("OCP_NATIVE_HOST_EVENT_PATH")
	command_path = OS.get_environment("OCP_NATIVE_HOST_COMMAND_PATH")
	ui_command_path = OS.get_environment("OCP_NATIVE_HOST_UI_COMMAND_PATH")
	bubble_path = OS.get_environment("OCP_NATIVE_HOST_BUBBLE_PATH")
	host_token = OS.get_environment("OCP_NATIVE_HOST_TOKEN")
	if OS.get_environment("OCP_MOVEMENT_TRANSPORT") == "udp" or OS.get_environment("OCP_QA_MOVEMENT_UDP") == "1":
		var udp_port := int(OS.get_environment("OCP_NATIVE_MOVE_UDP_PORT"))
		if udp_port < 1024 or udp_port > 65535 or host_token.length() < 32:
			push_error("[NativeHostLifecycle] movement UDP invalid port/token: refusing startup")
			get_tree().quit(93)
			return
		movement_udp_sender = PacketPeerUDP.new()
		var udp_error := movement_udp_sender.set_dest_address("127.0.0.1", udp_port)
		if udp_error != OK:
			push_error("[NativeHostLifecycle] movement UDP setup rejected: %s" % udp_error)
			get_tree().quit(94)
			return
		movement_udp_enabled = true
		if OS.get_environment("OCP_SOURCE_QA_HARNESS") == "1" and OS.get_environment("OCP_NATIVE_MOVE_RELIABLE_V1") == "1":
			# Old packaged native receivers do not support ACK v1. The source
			# QA launcher must explicitly select a matching rebuilt host.
			if command_path.is_empty() or ui_command_path.is_empty() or command_path.to_lower() == ui_command_path.to_lower() or movement_udp_sender.bind(0,"127.0.0.1") != OK:
				push_error("[NativeMoveReliable] setup-rejected")
				get_tree().quit(97)
				return
			movement_reliable_lane = ReliableMovementLane.new()
			if not movement_reliable_lane.configure(movement_udp_sender, udp_port, host_token):
				push_error("[NativeMoveReliable] setup-rejected")
				get_tree().quit(97)
				return
			print("[NativeMoveReliable] sender=v1")
		else:
			print("[NativeHostLifecycle] UDP movement enabled localhost=true control=file")
	if handoff_path.is_empty() or host_token.is_empty() or not is_instance_valid(window):
		push_error("[NativeHostLifecycle] production native host environment is incomplete")
		return
	if not ui_command_path.is_empty():
		if ui_command_path.to_lower() == command_path.to_lower() or not _start_ui_writer():
			push_error("[NativeHostLifecycle] native UI writer startup rejected")
			get_tree().quit(95)
			return
	native_input_reader = NativeInputReader.new()
	if not native_input_reader.start(handoff_path, event_path, host_token):
		native_input_reader = null
		_stop_ui_writer()
		push_error("[NativeHostLifecycle] native input reader startup rejected")
		get_tree().quit(96)
		return
	print("[NativeInputIO] mode=async-v1")
	started_at = Time.get_ticks_msec()
	set_process(true)
	call_deferred("_write_godot_ready")
	if not pending_bubble_payload.is_empty():
		if not _semantic_bubble_matches_current_character(pending_bubble_payload):
			pending_bubble_payload = {}
		elif not chat_focus_active:
			call_deferred("_on_bubble_requested", pending_bubble_payload.duplicate(true))
		else:
			pending_bubble_payload = {}
	if pending_native_hitbox.size != Vector2.ZERO:
		call_deferred("_on_native_hitbox_changed", {"normalized_hitbox": pending_native_hitbox, "force_replay": true})
	call_deferred("_on_native_anchor_changed", {"normalized_anchor": pending_native_anchor})
	call_deferred("_on_theme_changed", {
		"name": str(context.runtime_config.get("theme_preset", "solid")),
	})
	call_deferred("_send_sound_state")
	call_deferred("_send_voice_state")


func _process(_delta: float) -> void:
	if movement_reliable_lane != null and not movement_reliable_shutdown and not movement_reliable_lane.pump(Time.get_ticks_msec()):
		_fail_reliable_movement()
	_poll_ui_writer()
	if native_input_reader != null:
		native_input_batch = native_input_reader.take()
		if not native_input_reported_pressure and int(native_input_batch.get("backpressure", 0)) > 0:
			native_input_reported_pressure = true
			push_error("[NativeInputIO] native event queue backpressure")
	var payload := _read_handoff()
	if payload.is_empty() or str(payload.get("token", "")) != host_token:
		_check_timeout()
		return
	var status := str(payload.get("status", ""))
	if status == "embedded" and not attached:
		if movement_reliable_lane != null and str(payload.get("movement_control", "")) != "ack-v1":
			push_error("[NativeMoveReliable] setup-rejected receiver-capability-missing")
			# Do not send any experimental packets to a legacy native host.
			get_tree().quit(97)
			return
		_on_embedded()
	elif status == "detached" and attached and not exit_ready:
		_on_detached()
	elif status == "host-closed" and exit_ready:
		print("[NativeHostLifecycle] host-closed physics_committed=false")
		set_process(false)
		# Do not quit the SceneTree directly here. RuntimeApp owns service/controller
		# teardown while the tree is still alive; quitting first defers cleanup to
		# _exit_tree(), after child services may already have begun destruction.
		# That ordering left preview Threads/SpriteFrames alive at process exit.
		if is_instance_valid(event_bus):
			event_bus.publish(&"system.exit_ready", {})
		else:
			get_tree().quit(0)
		return
	_process_native_event()
	_check_native_drag_commit_watchdog()
	_check_timeout()


func _write_godot_ready() -> void:
	if ready_written or not is_instance_valid(window):
		return
	var hwnd := int(DisplayServer.window_get_native_handle(
		DisplayServer.WINDOW_HANDLE,
		window.get_window_id()
	))
	if hwnd == 0:
		push_error("[NativeHostLifecycle] Godot HWND unavailable")
		get_tree().quit(81)
		return
	_write_status({
		"status": "godot-ready",
		"token": host_token,
		"godot_hwnd": hwnd,
		"companion_id": COMPANION_ID,
		"physics_committed": false,
	})
	ready_written = true
	# Do not toggle visibility on Godot's main window here. Godot 4 rejects changing
	# visibility for the main window after startup (and reports window.cpp:1017).
	# Godot remains the visible top-level transparent surface. The native adapter
	# adopts its HWND and becomes the sole placement/input authority without
	# changing the window into an opaque child.
	print("[NativeHostLifecycle] godot-ready companion=default physics_committed=false")


func _on_embedded() -> void:
	if not is_instance_valid(bridge) or not bridge.call("attach_render_surface", COMPANION_ID, host_token):
		push_error("[NativeHostLifecycle] render host attach rejected")
		get_tree().quit(82)
		return
	if coordinator != null and not coordinator.accept_attached(COMPANION_ID):
		push_error("[NativeHostLifecycle] attach acknowledgement rejected")
		get_tree().quit(83)
		return
	var render_size := client_size()
	if not bridge.call("set_render_client_size", render_size.x, render_size.y):
		push_error("[NativeHostLifecycle] render host resize rejected")
		get_tree().quit(84)
		return
	attached = true
	started_at = 0
	# An attachment is a fresh native consumer; replay the last canonical move.
	last_physics_sequence = -1
	print("[NativeHostLifecycle] surface-adopted companion=default client_size=(%d,%d) top_level=true physics_committed=false" % [render_size.x, render_size.y])
	# The first canonical physics update can arrive before the native HWND has
	# attached. Replay it now.  This first move is also the native host's reveal
	# gate, so the user never sees the temporary (0,0) Godot rectangle.
	var initial_state := _canonical_presentation_state(latest_presentation_state)
	if not initial_state.is_empty():
		print("[NativeHostLifecycle] startup-reposition canonical=true")
		replaying_latest_canonical = true
		_on_presentation_state(initial_state)
		replaying_latest_canonical = false
	else:
		print("[NativeHostLifecycle] startup-reposition canonical=false reason=no-cached-presentation")
	_write_update_health_marker("native-surface-adopted")
	# Theme selection can be loaded before the native command channel exists.
	# Replay it after the surface is embedded so restart cannot reset the native
	# hover menu to Solid while the application window keeps the saved preset.
	_on_theme_changed({
		"name": str(context.runtime_config.get("theme_preset", "solid")),
	})
	print("[NativeHostLifecycle] theme-replay after=native-surface-adopted name=%s" % str(context.runtime_config.get("theme_preset", "solid")))
	if chat_focus_active or runtime_window_hidden:
		_write_native_visibility_request(false)
	if OS.get_environment("OCP_NATIVE_SPIKE_SMOKE").strip_edges() in ["1", "true", "yes", "on"]:
		request_detach_for_shutdown()
	elif shutdown_requested:
		request_detach_for_shutdown()


func _on_shutdown_requested(_payload: Dictionary) -> void:
	if shutdown_requested or exit_ready:
		return
	shutdown_requested = true
	if attached:
		request_detach_for_shutdown()


func request_detach_for_shutdown() -> void:
	if handoff_path.is_empty() or host_token.is_empty():
		return
	# Stop movement publication before the native detach handshake.
	_close_reliable_movement()
	# Drain and join the only UI file owner before the native detach handshake.
	_stop_ui_writer()
	_write_status({
		"status": "detach-request",
		"token": host_token,
		"companion_id": COMPANION_ID,
		"physics_committed": false,
	})
	print("[NativeHostLifecycle] shutdown-requested companion=default physics_committed=false")


func _on_detached() -> void:
	if not is_instance_valid(bridge) or not bridge.call("detach_render_surface", COMPANION_ID):
		push_error("[NativeHostLifecycle] render host detach rejected")
		get_tree().quit(85)
		return
	if coordinator != null and coordinator.state_name() != "detached":
		push_error("[NativeHostLifecycle] detach acknowledgement rejected")
		get_tree().quit(86)
		return
	exit_ready = true
	print("[NativeHostLifecycle] detached companion=default physics_committed=false")
	_write_status({
		"status": "godot-exit-ready",
		"token": host_token,
		"companion_id": COMPANION_ID,
		"physics_committed": false,
	})


func _on_presentation_state(payload: Dictionary) -> void:
	var canonical := _canonical_presentation_state(payload)
	if canonical.is_empty():
		return
	# Reject an older canonical event before changing the move handoff or
	# latest restore snapshot. Both presentation topics can arrive in one tick.
	var sequence := int(canonical.get("sequence", -1))
	var update_kind := str(canonical.get("updateKind", canonical.get("update_kind", "")))
	var latest_sequence := maxi(last_physics_sequence, int(latest_presentation_state.get("sequence", -1)))
	if sequence >= 0 and sequence <= latest_sequence and not replaying_latest_canonical:
		return
	# During a native drag the old queued commands are fenced by generation.
	# After release, do not publish or cache a non-commit pose as a restore
	# checkpoint until the solver acknowledges the user's release position.
	if movement_reliable_lane != null and native_drag_commit_pending and update_kind != "drag-commit":
		return
	latest_presentation_state = canonical
	if native_drag_commit_pending and str(canonical.get("updateKind", canonical.get("update_kind", ""))) == "drag-commit":
		_clear_native_drag_commit_watchdog("canonical-ack")
	if not attached or native_dragging or command_path.is_empty():
		return
	if sequence >= 0:
		last_physics_sequence = sequence
	var feet: Vector2 = canonical.get("desktopFeet", Vector2.ZERO)
	if feet == Vector2.ZERO:
		return
	_dispatch_movement_request({
		"status": "move-request",
		"token": host_token,
		"companion_id": COMPANION_ID,
		"sequence": sequence,
		"move_epoch": move_epoch,
		"desktop_feet": [feet.x, feet.y],
		"normalized_anchor": [pending_native_anchor.x, pending_native_anchor.y],
		"update_kind": update_kind,
		"movement_state": str(canonical.get("movementState", "")),
		"attachment_state": str(canonical.get("attachmentState", "")),
		"surface_kind": str(canonical.get("surfaceKind", "")),
		"physics_committed": false,
	})


func _arm_native_drag_commit_watchdog(feet: Vector2) -> void:
	native_drag_commit_pending = true
	native_drag_commit_feet = feet
	native_drag_commit_started_ms = Time.get_ticks_msec()
	native_drag_commit_retry_count = 0


func _clear_native_drag_commit_watchdog(reason: String) -> void:
	if native_drag_commit_pending:
		print("[NativeHostLifecycle] drag-commit-watchdog cleared reason=%s retries=%d" % [reason, native_drag_commit_retry_count])
	native_drag_commit_pending = false
	native_drag_commit_feet = Vector2.ZERO
	native_drag_commit_started_ms = 0
	native_drag_commit_retry_count = 0


func _check_native_drag_commit_watchdog() -> void:
	if not native_drag_commit_pending or native_dragging:
		return
	var elapsed_ms := Time.get_ticks_msec() - native_drag_commit_started_ms
	if elapsed_ms < NATIVE_DRAG_COMMIT_ACK_TIMEOUT_MS:
		return
	if native_drag_commit_retry_count < NATIVE_DRAG_COMMIT_MAX_RETRIES \
	and is_instance_valid(bridge) \
	and bridge.has_method("commit_companion_position"):
		native_drag_commit_retry_count += 1
		native_drag_commit_started_ms = Time.get_ticks_msec()
		var retry_accepted := bool(bridge.call(
			"commit_companion_position",
			COMPANION_ID,
			native_drag_commit_feet.x,
			native_drag_commit_feet.y
		))
		if retry_accepted:
			event_bus.publish(&"character.drag_commit_retry", {
				"source": "native-host-watchdog",
				"desktopFeet": native_drag_commit_feet,
				"retry": native_drag_commit_retry_count,
			})
			print("[NativeHostLifecycle] drag-commit-watchdog retry=%d feet=%s" % [native_drag_commit_retry_count, native_drag_commit_feet])
			return
	_recover_native_drag_commit("ack-timeout")


func _recover_native_drag_commit(reason: String) -> void:
	var feet := native_drag_commit_feet
	var recovered := false
	if is_instance_valid(bridge) and bridge.has_method("request_companion_movement"):
		# Fail safe to canonical gravity instead of leaving a presentation-only
		# drag position suspended forever. The normal path never reaches this:
		# a valid drag-commit acknowledgement clears the watchdog immediately.
		recovered = bool(bridge.call("request_companion_movement", COMPANION_ID, "detach"))
	if is_instance_valid(event_bus):
		event_bus.publish(&"character.drag_commit_recovered", {
			"source": "native-host-watchdog",
			"reason": reason,
			"desktopFeet": feet,
			"fallback": "detach",
			"accepted": recovered,
		})
	print("[NativeHostLifecycle] drag-commit-watchdog recovered=%s reason=%s feet=%s" % [recovered, reason, feet])
	_clear_native_drag_commit_watchdog(reason)



func _process_native_event() -> void:
	if native_input_reader != null:
		for event in native_input_batch.get("events", []):
			_dispatch_native_event(event)
		native_input_batch = {}
		return
	# Unarmed fixture / legacy direct-call path only.
	if event_path.is_empty() or not FileAccess.file_exists(event_path):
		return
	var file := FileAccess.open(event_path, FileAccess.READ)
	if file == null:
		return
	var text := file.get_as_text()
	file.close()
	var parsed: Variant = JSON.parse_string(text)
	if parsed is Dictionary:
		_dispatch_native_event(parsed)


func _dispatch_native_event(parsed: Dictionary) -> void:
	if str(parsed.get("token", "")) != host_token:
		return
	var sequence := int(parsed.get("sequence", -1))
	if sequence >= 0 and sequence == last_native_event_sequence:
		return
	if sequence >= 0:
		last_native_event_sequence = sequence
	var status := str(parsed.get("status", ""))
	if movement_reliable_lane != null and status in ["drag-begin", "drag-probe", "drag-end"]:
		var generation := int(parsed.get("drag_generation", -1))
		if generation < native_drag_generation or generation < 1:
			# Stale input cannot reclaim native placement authority.
			return
		native_drag_generation = generation
	if status == "drag-begin":
		native_dragging = true
		event_bus.publish(&"character.drag_started", {"source": "native-host"})
		print("[NativeHostLifecycle] drag-begin source=native-host physics_committed=false")
	elif status == "drag-probe":
		# Native host events are published through a latest-value handoff file.
		# A fast first WM_MOUSEMOVE can replace `drag-begin` before Runtime's next
		# process tick. Treat the first observed probe as an implicit begin so Drag
		# Hold/predictive preload cannot be skipped merely because that edge event
		# was coalesced by the transport.
		if not native_dragging:
			native_dragging = true
			event_bus.publish(&"character.drag_started", {
				"source": "native-host",
				"recoveredFromProbe": true,
			})
			print("[NativeHostLifecycle] drag-begin recovered=drag-probe physics_committed=false")
		var probe_feet := Vector2(
			float(parsed.get("desktop_feet_x", 0.0)),
			float(parsed.get("desktop_feet_y", 0.0))
		)
		event_bus.publish(&"character.drag_probe", {
			"source": "native-host",
			"desktopFeet": probe_feet,
		})
	elif status == "startup-repositioned":
		event_bus.publish(&"character.native_surface_ready", {
			"source": "native-startup-repositioned",
		})
		print("[NativeHostLifecycle] startup-character-revealed after=native-placement-ack")
	elif status == "drag-end":
		native_dragging = false
		var feet := Vector2(float(parsed.get("desktop_feet_x", 0.0)), float(parsed.get("desktop_feet_y", 0.0)))
		event_bus.publish(&"character.drag_finished", {
			"source": "native-host",
			"desktopFeet": feet,
		})
		# Arm BEFORE the synchronous bridge call: Kernel can publish its
		# authoritative drag-commit while commit_companion_position is still
		# on the stack. Arming afterward loses that immediate ACK and may
		# falsely detach a successfully committed near-top drag later.
		_arm_native_drag_commit_watchdog(feet)
		var committed := false
		if is_instance_valid(bridge) and bridge.has_method("commit_companion_position"):
			committed = bool(bridge.call("commit_companion_position", COMPANION_ID, feet.x, feet.y))
		if not committed:
			_recover_native_drag_commit("commit-rejected")
		print("[NativeHostLifecycle] drag-end desktop_feet=%s committed=%s physics_committed=%s" % [feet, committed, committed])
	elif status == "hover-enter":
		event_bus.publish(&"character.hover_entered", {"source": "native-host"})
	elif status == "hover-leave":
		event_bus.publish(&"character.hover_exited", {"source": "native-host"})
	elif status == "menu-click":
		var menu_item := str(parsed.get("item", ""))
		print("[NativeHostLifecycle] menu-click item=%s" % menu_item)
		_handle_native_menu_item(menu_item)
	elif status == "submenu-click":
		var submenu_item := str(parsed.get("item", ""))
		if submenu_item in ["size-25", "size-50", "size-75", "size-100", "size-125"]:
			var presentation_scale: float = float({
				"size-25": 0.25,
				"size-50": 0.50,
				"size-75": 0.75,
				"size-100": 1.00,
				"size-125": 1.25,
			}.get(submenu_item, 0.0))
			event_bus.publish(&"character.presentation_scale_requested", {
				"scale": presentation_scale,
				"source": "native-size-submenu",
			})
		elif submenu_item in ["idle", "wave", "think", "sit"]:
			event_bus.publish(&"animation.requested", {"name": submenu_item, "source": "native-submenu"})
		elif submenu_item == "sound-master-toggle":
			event_bus.publish(&"sound.master_toggle_requested", {"source": "native-sound-submenu"})
		elif submenu_item == "sound-sfx-toggle":
			event_bus.publish(&"sound.sfx_toggle_requested", {"source": "native-sound-submenu"})
		elif submenu_item == "proactive-accept":
			_handle_native_menu_item(submenu_item)
		event_bus.publish(&"native_menu.submenu_item_requested", {"item": submenu_item})
	elif status == "menu-submenu":
		event_bus.publish(&"native_menu.submenu_opened", {"source": "native-host"})
	elif status == "character-select":
		var selected := str(parsed.get("item", ""))
		if selected in ["character.meowsom", "character.scifi_woman", "character.bible"]:
			event_bus.publish(&"character_picker.native_select_requested", {
				"package_id": selected,
				"source": "native-picker",
			})


func _prehide_native_for_shell_launch(source: String) -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	shell_launch_hide_nonce += 1
	var nonce := shell_launch_hide_nonce
	# Native Hover-menu actions originate inside Runtime, so hide immediately
	# here instead of waiting for Electron -> file bridge -> Runtime round-trip.
	_write_native_visibility_request(false)
	print("[NativeHostLifecycle] shell-launch-prehide source=%s" % source)
	get_tree().create_timer(2.0).timeout.connect(func() -> void:
		if nonce != shell_launch_hide_nonce:
			return
		if chat_focus_active or shell_companion_suppressed or runtime_window_hidden:
			return
		# Launcher failed or never established ownership: recover visibility.
		_write_native_visibility_request(true)
		print("[NativeHostLifecycle] shell-launch-prehide-recovered source=%s" % source)
	)


func _handle_native_menu_item(item: String) -> void:
	match item:
		"voice-toggle":
			# Hover Voice is the full conversational surface. Chat composer
			# dictation is a separate mode and must never make this button behave as
			# "Stop Voice". If dictation is active, starting Voice deliberately
			# mode-switches capture through VoiceInputService.
			if latest_voice_capture_active and latest_voice_input_mode == "voice":
				event_bus.publish(&"voice.input_stop_requested", {"source": "native-pet-mini"})
			else:
				event_bus.publish(&"voice.input_start_requested", {
					"source": "native-pet-mini",
					"mode": "voice",
				})
		"voice-permission-settings":
			# Permission recovery stays Runtime-owned. Native UI never opens an
			# arbitrary URI; it emits one allowlisted action and VoiceInputService
			# decides the platform-specific settings route.
			event_bus.publish(&"voice.microphone_settings_requested", {"source": "native-pet-mini"})
		"chat":
			_prehide_native_for_shell_launch("chat")
			# Chat is an independent native window.
			event_bus.publish(&"chat_window.open_requested", {
				"source": "native-menu-chat",
			})
		"settings", "open-ocp":
			_prehide_native_for_shell_launch("settings")
			# `open-ocp` remains accepted for compatibility with an older native
			# host, while the production Hover menu now names the action Settings.
			event_bus.publish(&"application_window.open_requested", {
				"page": "settings",
				"source": "native-menu",
			})
		"wave":
			event_bus.publish(&"animation.requested", {"name": "wave", "source": "native-menu"})
		"bubble":
			event_bus.publish(&"bubble.requested", {"text": "Runtime V3 bubble test", "source": "native-menu"})
		"proactive-accept":
			event_bus.publish(&"proactive.offer.accept_latest_requested", {"source": "native-menu"})
		"change-character":
			_prehide_native_for_shell_launch("characters")
			# Native hover UI only launches package management. The separate
			# Character Manager owns install, activation, and uninstall workflows.
			event_bus.publish(&"character_picker.open_requested", {"source": "native-menu"})
		"hide-to-tray":
			event_bus.publish(&"window.hide_to_tray_requested", {"source": "native-menu"})
		"exit":
			event_bus.publish(&"window.exit_requested", {"source": "native-menu"})


func _on_window_hidden(_payload: Dictionary) -> void:
	runtime_window_hidden = true
	# Write native visibility first. Presentation suppression can synchronously
	# release large effect atlases, so publishing it before the IPC write makes
	# the user wait for cleanup before the companion disappears.
	if bool(context.runtime_config.get("native_presentation_enabled", false)):
		_write_native_visibility_request(false)
	_publish_presentation_suppressed_state("window-hidden")


func _on_window_restored(_payload: Dictionary) -> void:
	runtime_window_hidden = false
	if chat_focus_active:
		_publish_presentation_suppressed_state("window-restored")
		return
	# Queue native restore/show before publishing unsuppression. Effect restore
	# may decode/rebuild large atlases; the native host should receive the visual
	# restore command immediately instead of waiting behind that work.
	if bool(context.runtime_config.get("native_presentation_enabled", false)):
		var visibility_generation := _next_native_visibility_generation(true)
		# Restore is one native command, not a visible-then-move sequence. The
		# native host keeps both HWNDs hidden, restores canonical placement, then
		# reveals them together. This prevents a one-frame flash at Windows'
		# temporary restore position.
		var restore_payload := _restore_request_payload()
		if not restore_payload.is_empty():
			restore_payload["visibility_generation"] = visibility_generation
			restore_payload["visibility_desired"] = true
			print("[NativeHostLifecycle] restore-request canonical=true visibility_generation=%d" % visibility_generation)
			_write_command(restore_payload)
		else:
			print("[NativeHostLifecycle] restore-request canonical=false reason=no-cached-presentation visibility_generation=%d" % visibility_generation)
			_write_ui_command({
				"status": "visibility-request",
				"token": host_token,
				"sequence": visibility_generation,
				"visible": true,
				"physics_committed": false,
			})
	_publish_presentation_suppressed_state("window-restored")


func set_chat_focus_active(active: bool) -> void:
	if chat_focus_active == active:
		return
	chat_focus_active = active
	shell_launch_hide_nonce += 1
	if active:
		pending_bubble_payload = {}
		# Hide first, then let subscribers do heavier presentation cleanup.
		if bool(context.runtime_config.get("native_presentation_enabled", false)):
			_write_native_visibility_request(false)
		_publish_presentation_suppressed_state("chat-focus")
		return
	if not runtime_window_hidden and not shell_companion_suppressed:
		# Chat never moves the native companion; closing Chat only needs to reveal
		# the already-committed native presentation. Avoid the full canonical
		# restore/reposition path here because it is materially slower and can race
		# with an in-flight AI turn or preview update.
		if bool(context.runtime_config.get("native_presentation_enabled", false)):
			_write_native_visibility_request(true)
		_publish_presentation_suppressed_state("chat-focus")
		print("[NativeHostLifecycle] chat-focus restore visibility-only=true")
	else:
		_publish_presentation_suppressed_state("chat-focus")


func set_shell_companion_suppressed(active: bool) -> void:
	if shell_companion_suppressed == active:
		return
	shell_companion_suppressed = active
	shell_launch_hide_nonce += 1
	if active:
		pending_bubble_payload = {}
		if bool(context.runtime_config.get("native_presentation_enabled", false)):
			_write_native_visibility_request(false)
		_publish_presentation_suppressed_state("character-manager")
		print("[NativeHostLifecycle] shell-safe-zone suppressed=true source=character-manager")
		return
	if not runtime_window_hidden and not chat_focus_active:
		print("[NativeHostLifecycle] shell-safe-zone suppressed=false source=character-manager")
		_on_window_restored({"source": "desktop-shell-character-manager"})
	else:
		_publish_presentation_suppressed_state("character-manager")


func _publish_presentation_suppressed_state(source: String) -> void:
	var suppressed := runtime_window_hidden or chat_focus_active or shell_companion_suppressed
	if presentation_suppressed_published == suppressed:
		return
	presentation_suppressed_published = suppressed
	if is_instance_valid(event_bus):
		event_bus.publish(&"companion.presentation_suppressed_changed", {
			"suppressed": suppressed,
			"source": source,
		})


func _write_native_visibility_request(visible: bool) -> void:
	var visibility_generation := _next_native_visibility_generation(visible)
	_write_ui_command({
		"status": "visibility-request",
		"token": host_token,
		"sequence": visibility_generation,
		"visible": visible,
		"physics_committed": false,
	})


func _next_native_visibility_generation(visible: bool) -> int:
	native_visibility_desired = visible
	native_visibility_generation = maxi(
		native_visibility_generation + 1,
		Time.get_ticks_msec()
	)
	return native_visibility_generation


func _restore_request_payload() -> Dictionary:
	var canonical := _canonical_presentation_state(latest_presentation_state)
	if canonical.is_empty():
		return {}
	var feet: Vector2 = canonical.get("desktopFeet", Vector2.ZERO)
	if feet == Vector2.ZERO:
		return {}
	return {
		"status": "restore-request",
		"token": host_token,
		"companion_id": COMPANION_ID,
		"move_epoch": move_epoch,
		"sequence": Time.get_ticks_msec(),
		"desktop_feet": [feet.x, feet.y],
		"normalized_anchor": [pending_native_anchor.x, pending_native_anchor.y],
		"movement_state": str(canonical.get("movementState", "")),
		"attachment_state": str(canonical.get("attachmentState", "")),
		"surface_kind": str(canonical.get("surfaceKind", "")),
		"physics_committed": false,
	}


func _canonical_presentation_state(payload: Dictionary) -> Dictionary:
	if payload.is_empty():
		return {}
	var normalized := payload.duplicate(true)
	var feet_value: Variant = payload.get("desktopFeet", payload.get("desktop_feet", Vector2.ZERO))
	var feet := Vector2.ZERO
	if feet_value is Vector2:
		feet = feet_value
	elif feet_value is Array and feet_value.size() >= 2:
		feet = Vector2(float(feet_value[0]), float(feet_value[1]))
	if feet == Vector2.ZERO:
		return {}
	normalized["desktopFeet"] = feet
	normalized["movementState"] = str(payload.get("movementState", payload.get("movement_state", "stationary")))
	normalized["attachmentState"] = str(payload.get("attachmentState", payload.get("attachment_state", "grounded")))
	normalized["surfaceKind"] = str(payload.get("surfaceKind", payload.get("surface_kind", "desktop_floor")))
	return normalized


func _dispatch_movement_request(payload: Dictionary) -> void:
	if not movement_udp_enabled:
		_write_command(payload)
		return
	var enriched := payload.duplicate(true)
	enriched["visibility_generation"] = native_visibility_generation
	enriched["visibility_desired"] = native_visibility_desired
	var signature := "%s|%s|%s|%s|%s" % [
		str(enriched.get("movement_state", "")),
		str(enriched.get("attachment_state", "")),
		str(enriched.get("surface_kind", "")),
		str(enriched.get("normalized_anchor", [])),
		str(enriched.get("visibility_generation", 0)),
	]
	var critical := replaying_latest_canonical \
		or str(enriched.get("update_kind", "")) != "continuous" \
		or movement_udp_last_signature != signature
	movement_udp_last_signature = signature
	if movement_reliable_lane != null:
		enriched["drag_generation"] = native_drag_generation
		if not movement_reliable_shutdown and not movement_reliable_lane.submit(enriched, critical):
			_fail_reliable_movement()
		return
	if critical:
		movement_udp_reliable_messages += 1
		_write_command_to(command_path, enriched)
		return
	if movement_udp_sender == null:
		push_error("[NativeHostLifecycle] QA UDP sender missing")
		return
	var result := movement_udp_sender.put_packet(JSON.stringify(enriched).to_utf8_buffer())
	if result == OK:
		movement_udp_stream_messages += 1
		return
	movement_udp_send_failures += 1
	# Failed packet sends must never be silently ignored; checkpoint the latest
	# canonical feet through the reliable file control lane and log the fault.
	if movement_udp_send_failures <= 3:
		push_warning("[NativeHostLifecycle] QA UDP send failed error=%s" % result)
	_write_command_to(command_path, enriched)


func _write_command(payload: Dictionary) -> void:
	# Movement/restore traffic uses a separate high-frequency command channel.
	# Carry visibility authority on that channel too so a Chat hide cannot be
	# lost while the companion is walking/climbing and the native host is busy
	# consuming move requests. The native host applies this generation before
	# processing the move itself.
	var enriched := payload.duplicate(true)
	enriched["visibility_generation"] = native_visibility_generation
	enriched["visibility_desired"] = native_visibility_desired
	if movement_reliable_lane != null:
		enriched["drag_generation"] = native_drag_generation
		if str(enriched.get("status", "")) == "restore-request":
			enriched["canonical_sequence"] = int(latest_presentation_state.get("sequence", 0))
		if not movement_reliable_shutdown and not movement_reliable_lane.submit(enriched, true):
			_fail_reliable_movement()
		return
	_write_command_to(command_path, enriched)


func _fail_reliable_movement() -> void:
	if movement_reliable_failure:
		return
	movement_reliable_failure = true
	var state: Dictionary = movement_reliable_lane.status() if movement_reliable_lane != null else {}
	push_error("[NativeMoveReliable] failure reason=%s pending=%d" % [str(state.get("error", "unknown")), int(state.get("pending", 0))])
	# No silent fallback to the old file lane: that could overtake a queued
	# restore or move. Retire the experimental session through normal detach.
	call_deferred("_shutdown_failed_reliable_movement")


func _shutdown_failed_reliable_movement() -> void:
	if not movement_reliable_shutdown and is_instance_valid(event_bus):
		event_bus.publish(&"system.shutting_down", {})


func _close_reliable_movement() -> void:
	if movement_reliable_lane == null or movement_reliable_shutdown:
		return
	movement_reliable_shutdown = true
	var state: Dictionary = movement_reliable_lane.status()
	print("[NativeMoveReliable] closed acked=%d pending=%d retries=%d rejected=%d duplicates=%d max_ack_ms=%d error=%s" % [int(state.get("acked",0)),int(state.get("pending",0)),int(state.get("retries",0)),int(state.get("rejected_acks",0)),int(state.get("duplicate_acks",0)),int(state.get("max_ack_ms",0)),str(state.get("error",""))])
	movement_reliable_lane.close()


func _write_ui_command(payload: Dictionary) -> void:
	if ui_writer_closed:
		return
	# Every UI state used to overwrite the same file. Hover replays both geometry
	# and voice during one frame, so the native poll could observe only voice.
	# A bounded latest-by-status snapshot makes each state independently visible
	# without adding filesystem reads to the 50ms native UI poll.
	var enriched := payload.duplicate(true)
	enriched["visibility_generation"] = native_visibility_generation
	enriched["visibility_desired"] = native_visibility_desired
	if ui_command_path.is_empty():
		# Preserve the legacy single-command fallback when UI IPC is not armed.
		_write_command_to(command_path, enriched)
		return
	var status := str(enriched.get("status", ""))
	if status.is_empty():
		return
	# Different updates in one millisecond must still have distinct sequences.
	last_ui_state_sequence = maxi(last_ui_state_sequence + 1, int(enriched.get("sequence", 0)))
	enriched["sequence"] = last_ui_state_sequence
	latest_ui_state_commands[status] = enriched
	_submit_ui_snapshot()


func _start_ui_writer() -> bool:
	if ui_writer_closed or ui_disk_writer != null:
		return false
	ui_disk_writer = NativeUiDiskWriter.new()
	if not ui_disk_writer.start(ui_command_path):
		ui_disk_writer = null
		return false
	ui_writer_qa = OS.get_environment("OCP_QA_PERF_LOG") == "1"
	print("[NativeUiIO] mode=async-v1")
	return true


func _submit_ui_snapshot() -> void:
	if ui_writer_closed:
		return
	var owner_start_us := Time.get_ticks_usec() if ui_writer_qa else 0
	var commands: Array = []
	for key in latest_ui_state_commands:
		commands.append(latest_ui_state_commands[key])
	# Different statuses may update the same geometry. Preserve owner sequence
	# order even when several updates were coalesced into the same snapshot.
	commands.sort_custom(func(a: Dictionary, b: Dictionary) -> bool:
		return int(a.get("sequence", 0)) < int(b.get("sequence", 0)))
	var document := {"version": 2, "commands": commands}
	if ui_disk_writer == null:
		# Unarmed legacy/test fixture only; arm() fails closed if worker startup fails.
		_write_command_to(ui_command_path, document)
		return
	ui_writer_revision += 1
	if not ui_disk_writer.submit(JSON.stringify(document), ui_writer_revision):
		_report_movement_command_write_failure("native-ui-submit", ERR_INVALID_DATA)
	elif owner_start_us > 0:
		ui_writer_owner_submits += 1
		ui_writer_max_owner_ms = maxf(ui_writer_max_owner_ms, float(Time.get_ticks_usec() - owner_start_us) / 1000.0)


func _poll_ui_writer() -> void:
	if ui_disk_writer == null:
		return
	var state: Dictionary = ui_disk_writer.status()
	var errors := int(state.get("errors", 0))
	if errors > ui_writer_observed_errors:
		ui_writer_observed_errors = errors
		last_hitbox_write_signature.clear()
		_report_movement_command_write_failure("native-ui-worker", int(state.get("last_error", FAILED)))
	var completed := int(state.get("completed", 0))
	if completed != ui_writer_last_completed:
		ui_writer_last_completed = completed
		if ui_writer_qa and float(state.get("last_ms", 0.0)) >= 2.0:
			print("[NativeUiIOQA] timestamp_ms=%d worker_ms=%.3f submitted=%d published=%d coalesced=%d errors=%d" % [
				Time.get_ticks_msec(), float(state.get("last_ms", 0.0)), int(state.get("submitted", 0)),
				int(state.get("published", 0)), int(state.get("coalesced", 0)), errors])
	# Recover the latest complete owner state after a failed replacement,
	# without replaying stale states or blocking the active frame.
	var now := Time.get_ticks_msec()
	if not ui_writer_closed and completed == int(state.get("submitted", 0)) \
	and completed > int(state.get("published", 0)) and now - ui_writer_last_retry_ms >= 250:
		ui_writer_last_retry_ms = now
		_submit_ui_snapshot()


func _stop_ui_writer() -> void:
	ui_writer_closed = true
	if ui_disk_writer == null:
		return
	ui_disk_writer.stop()
	_poll_ui_writer()
	var state: Dictionary = ui_disk_writer.status()
	if int(state.get("published", 0)) != int(state.get("submitted", 0)):
		push_error("[NativeUiIO] final snapshot was not published")
	print("[NativeUiIO] joined submitted=%d published=%d coalesced=%d errors=%d max_worker_ms=%.3f owner_submits=%d max_owner_ms=%.3f" % [
		int(state.get("submitted", 0)), int(state.get("published", 0)),
		int(state.get("coalesced", 0)), int(state.get("errors", 0)), float(state.get("max_ms", 0.0)),
		ui_writer_owner_submits, ui_writer_max_owner_ms])
	ui_disk_writer = null


func _stop_native_input_reader() -> void:
	if native_input_reader == null:
		return
	native_input_reader.stop()
	var state: Dictionary = native_input_reader.status()
	print("[NativeInputIO] joined reads=%d max_worker_ms=%.3f backpressure=%d" % [
		int(state.get("reads", 0)), float(state.get("max_io_ms", 0.0)), int(state.get("backpressure", 0))])
	native_input_reader = null
	native_input_batch = {}


func _exit_tree() -> void:
	_stop_native_input_reader()
	_stop_ui_writer()


func _write_command_to(path: String, payload: Dictionary) -> void:
	var trace := OS.get_environment("OCP_QA_BRIDGE_TRACE") == "1"
	var started := Time.get_ticks_usec() if trace else 0
	_write_command_to_inner(path, payload)
	if trace:
		var elapsed_ms := float(Time.get_ticks_usec() - started) / 1000.0
		if elapsed_ms >= 15.0:
			print("[NativeMoveFileQA] timestamp_ms=%d status=%s state=%s kind=%s sequence=%d duration_ms=%.3f" % [Time.get_ticks_msec(), str(payload.get("status", "")), str(payload.get("movement_state", "")), str(payload.get("update_kind", "")), int(payload.get("sequence", -1)), elapsed_ms])


func _write_command_to_inner(path: String, payload: Dictionary) -> void:
	if path.is_empty():
		return
	var temporary_path := path + ".runtime.tmp"
	var file := FileAccess.open(temporary_path, FileAccess.WRITE)
	if file == null:
		_report_movement_command_write_failure("open", FileAccess.get_open_error())
		return
	file.store_string(JSON.stringify(payload))
	var write_result := file.get_error()
	file.close()
	if write_result != OK:
		DirAccess.remove_absolute(temporary_path)
		_report_movement_command_write_failure("write", write_result)
		return
	# Replace the checkpoint in one operation. Removing the destination first
	# opens a missing-file window and loses the last valid checkpoint if
	# rename fails. Godot supports replacing an existing destination.
	var rename_result := DirAccess.rename_absolute(temporary_path, path)
	if rename_result != OK:
		DirAccess.remove_absolute(temporary_path)
		_report_movement_command_write_failure("rename", rename_result)


func _report_movement_command_write_failure(operation: String, code: Error) -> void:
	movement_command_file_failures += 1
	if movement_command_file_failures == 1 or movement_command_file_failures % 60 == 0:
		push_error("[NativeHostLifecycle] movement-command-write-failed operation=%s error=%d failures=%d" % [
			operation, code, movement_command_file_failures
		])


## Only opt-in Semantic Presenter payloads are tied to a Character ID.
## Legacy chat/voice bubbles have no per-character ownership and keep their
## existing behavior. Re-check this both on delivery and deferred native replay.
func _semantic_bubble_matches_current_character(payload: Dictionary) -> bool:
	if str(payload.get("source", "")) != "semantic-presenter":
		return true
	if not is_instance_valid(context):
		return false
	var target_id: String = str(payload.get("characterId", "")).strip_edges()
	var active_id: String = str(context.character.get("id", "")).strip_edges()
	return not target_id.is_empty() and target_id == active_id


func _on_bubble_requested(payload: Dictionary) -> void:
	if not _semantic_bubble_matches_current_character(payload):
		# A deferred stale callback must never wipe a newer valid bubble.
		if not pending_bubble_payload.is_empty() and not _semantic_bubble_matches_current_character(pending_bubble_payload):
			pending_bubble_payload = {}
		return
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if chat_focus_active:
		pending_bubble_payload = {}
		return
	if not bool(context.settings.get("show_bubbles", true)):
		pending_bubble_payload = {}
		return
	pending_bubble_payload = payload.duplicate(true)
	if bubble_path.is_empty() or host_token.is_empty():
		return
	last_bubble_sequence += 1
	var text := str(payload.get("text", "")).strip_edges()
	if text.is_empty():
		return
	var temporary_path := bubble_path + ".runtime.tmp"
	var file := FileAccess.open(temporary_path, FileAccess.WRITE)
	if file == null:
		return
	file.store_string(JSON.stringify({
		"status": "bubble-request",
		"token": host_token,
		"sequence": last_bubble_sequence,
		"text": text,
		"source": str(payload.get("source", "runtime")),
		"duration_ms": int(payload.get("durationMs", 4000)),
		"bubble_style": str(context.settings.get("bubble_style", "Rounded")),
		"font_family": str(context.settings.get("font_family", "Noto Sans Thai")),
		"text_scale": float(context.settings.get("text_scale", 1.15)),
	}))
	file.close()
	DirAccess.remove_absolute(bubble_path)
	DirAccess.rename_absolute(temporary_path, bubble_path)


func _on_native_hitbox_changed(payload: Dictionary) -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	var hitbox: Rect2 = payload.get("normalized_hitbox", Rect2())
	if hitbox.size.x <= 0.0 or hitbox.size.y <= 0.0:
		return
	pending_native_hitbox = hitbox
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	var signature := [ui_command_path, host_token, native_visibility_generation, native_visibility_desired, hitbox]
	if not bool(payload.get("force_replay", false)) and signature == last_hitbox_write_signature:
		return
	var failures_before := movement_command_file_failures
	var started_us := Time.get_ticks_usec() if OS.get_environment("OCP_QA_PERF_LOG") == "1" else 0
	_write_ui_command({
		"status": "hitbox-request",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"normalized_hitbox": [
			hitbox.position.x,
			hitbox.position.y,
			hitbox.size.x,
			hitbox.size.y,
		],
		"physics_committed": false,
	})
	if movement_command_file_failures == failures_before:
		last_hitbox_write_signature = signature
	else:
		last_hitbox_write_signature.clear()
	if started_us > 0 and Time.get_ticks_usec() - started_us >= 2000:
		print("[NativeHitboxEnqueueQA] timestamp_ms=%d elapsed_ms=%.3f" % [
			Time.get_ticks_msec(), float(Time.get_ticks_usec() - started_us) / 1000.0])


func _on_native_anchor_changed(payload: Dictionary) -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	var anchor: Vector2 = payload.get("normalized_anchor", Vector2(0.5, 1.0))
	anchor = Vector2(clampf(anchor.x, 0.0, 1.0), clampf(anchor.y, 0.0, 1.0))
	pending_native_anchor = anchor
	# Normal native movement now carries its own anchor in the same canonical
	# move-request. A separate 50ms UI anchor write shifts the HWND between
	# physics moves (visible jump on walk -> hang -> fall). Preserve this
	# legacy UI channel only when the movement IPC channel is absent.
	if not command_path.is_empty() or ui_command_path.is_empty() or host_token.is_empty():
		return
	_write_ui_command({
		"status": "anchor-request",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"normalized_anchor": [anchor.x, anchor.y],
		"physics_committed": false,
	})


func _on_presentation_scale_applied(payload: Dictionary) -> void:
	_send_presentation_geometry_state(float(payload.get(
		"scale",
		context.character.get("presentation_scale", 1.0)
	)))


func _on_character_loaded(payload: Dictionary) -> void:
	# The first Kernel spawn may precede asset loading and native attachment.
	# Keep that canonical spawn for the existing attach replay only; subsequent
	# character activations must still discard the previous body's position.
	var retain_startup_spawn := not initial_character_load_seen and not attached \
		and not host_token.is_empty() and bool(payload.get("ok", false)) \
		and str(latest_presentation_state.get("companionId", "")) == COMPANION_ID \
		and latest_presentation_state.has("bodyId") \
		and str(latest_presentation_state.get("updateKind", "")) == "spawn"
	initial_character_load_seen = true
	# A new character can reset the Kernel's per-body sequence. Increment the
	# epoch explicitly so Native can reject delayed old-body moves.
	move_epoch += 1
	last_physics_sequence = -1
	if not retain_startup_spawn:
		latest_presentation_state.clear()
	# CharacterController restores the per-character scale while processing the
	# same event. Replay on the next frame so the native menu mirrors the final
	# Runtime-owned value regardless of subscriber registration order.
	call_deferred("_replay_presentation_scale")


func _replay_presentation_scale() -> void:
	_send_presentation_geometry_state(float(context.character.get("presentation_scale", 1.0)))


func _send_presentation_geometry_state(scale: float) -> void:
	# A scale/geometry replay can supersede the individual hitbox command.
	last_hitbox_write_signature.clear()
	if pending_native_hitbox.size.x <= 0.0 or pending_native_hitbox.size.y <= 0.0:
		_send_presentation_scale_state(scale)
		return
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	if scale not in [0.25, 0.50, 0.75, 1.00, 1.25]:
		return
	var anchor := Vector2(
		clampf(pending_native_anchor.x, 0.0, 1.0),
		clampf(pending_native_anchor.y, 0.0, 1.0)
	)
	_write_ui_command({
		"status": "presentation-geometry-state",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"scale": scale,
		"normalized_hitbox": [
			pending_native_hitbox.position.x,
			pending_native_hitbox.position.y,
			pending_native_hitbox.size.x,
			pending_native_hitbox.size.y,
		],
		"normalized_anchor": [anchor.x, anchor.y],
		"physics_committed": false,
	})


func _send_presentation_scale_state(scale: float) -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	if scale not in [0.25, 0.50, 0.75, 1.00, 1.25]:
		return
	_write_ui_command({
		"status": "presentation-scale-state",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"scale": scale,
		"physics_committed": false,
	})


func _on_theme_changed(payload: Dictionary) -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	var name := str(payload.get("name", "solid")).to_lower()
	if name not in ["solid", "glass", "liquid"]:
		name = "solid"
	_write_ui_command({
		"status": "theme-request",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"theme": name,
		"font_family": str(payload.get("font_family", context.settings.get("font_family", "Noto Sans Thai"))),
		"language": str(payload.get("language", context.settings.get("language", "en"))).strip_edges().to_lower(),
		"text_scale": float(payload.get("text_scale", context.settings.get("text_scale", 1.15))),
		"bubble_style": str(payload.get("bubble_style", context.settings.get("bubble_style", "Rounded"))),
		"reduced_motion": bool(context.settings.get("reduce_motion", false)),
		"presentation_scale": float(context.character.get("presentation_scale", 1.0)),
		"physics_committed": false,
	})


func _on_master_sound_changed(_payload: Dictionary = {}) -> void:
	_send_sound_state()


func _on_sfx_changed(_payload: Dictionary = {}) -> void:
	_send_sound_state()


func _on_voice_input_state_changed(payload: Dictionary) -> void:
	latest_voice_capture_active = bool(payload.get("capture_active", false))
	var requested_mode := str(payload.get("mode", latest_voice_input_mode)).strip_edges().to_lower()
	latest_voice_input_mode = requested_mode if requested_mode in ["voice", "dictation"] else "voice"
	latest_voice_state = str(payload.get("state", "listening" if latest_voice_capture_active else "off"))
	latest_voice_reason = str(payload.get("reason", "")).left(128)
	latest_voice_input_rms = clampf(float(payload.get("input_rms", 0.0)), 0.0, 1.0)
	latest_voice_input_peak = clampf(float(payload.get("input_peak", 0.0)), 0.0, 1.0)
	latest_voice_input_device = str(payload.get("input_device", "")).left(256)
	if latest_voice_state == "starting":
		latest_voice_transcript = ""
		latest_voice_transcript_final = false
	match latest_voice_state:
		"starting":
			latest_voice_presentation_state = "starting"
		"listening", "waiting-wake-word":
			# Audio capture remains live while the assistant is thinking/speaking.
			# Meter updates must not demote those higher-level conversational states
			# back to Listening, otherwise Hover flickers and implies the model is
			# ready for a new turn while it is still processing the previous one.
			if latest_voice_presentation_state not in ["thinking", "companion-speaking", "barge-in"]:
				latest_voice_presentation_state = "listening"
		"speaking":
			# VoiceInputService uses `speaking` for detected user speech. Keep a
			# presentation-only name so Pet Mini can distinguish it from TTS.
			if latest_voice_presentation_state != "barge-in":
				latest_voice_presentation_state = "user-speaking"
		"permission-required":
			latest_voice_presentation_state = "permission-required"
		"no-signal":
			latest_voice_presentation_state = "no-signal"
		"error", "degraded", "unavailable":
			latest_voice_presentation_state = "error"
		"stopped", "off":
			latest_voice_presentation_state = "off"
		_:
			latest_voice_presentation_state = "listening" if latest_voice_capture_active else "off"
	_send_voice_state()


func _on_voice_transcript_interim(payload: Dictionary) -> void:
	var mode := str(payload.get("mode", latest_voice_input_mode)).strip_edges().to_lower()
	if mode not in ["voice", "dictation"]:
		return
	latest_voice_input_mode = mode
	latest_voice_transcript = str(payload.get("text", "")).strip_edges().left(160)
	latest_voice_transcript_final = false
	latest_voice_transcript_sequence += 1
	_send_voice_state()


func _on_voice_transcript_final(payload: Dictionary) -> void:
	var mode := str(payload.get("mode", latest_voice_input_mode)).strip_edges().to_lower()
	if mode not in ["voice", "dictation"]:
		return
	latest_voice_input_mode = mode
	latest_voice_transcript = str(payload.get("text", "")).strip_edges().left(160)
	latest_voice_transcript_final = not latest_voice_transcript.is_empty()
	latest_voice_transcript_sequence += 1
	_send_voice_state()


func _on_voice_user_speech_started(_payload: Dictionary) -> void:
	if not latest_voice_capture_active or latest_voice_input_mode != "voice":
		return
	# A new utterance owns the caption immediately. Clear the previous Final so
	# users never see stale recognised text while the next speech turn is already
	# in progress; the first interim will replace this empty projection.
	latest_voice_transcript = ""
	latest_voice_transcript_final = false
	latest_voice_transcript_sequence += 1
	if latest_voice_presentation_state != "barge-in":
		latest_voice_presentation_state = "user-speaking"
	_send_voice_state()


func _on_voice_live_audio_started(_payload: Dictionary) -> void:
	if not latest_voice_capture_active or latest_voice_input_mode != "voice":
		return
	latest_voice_presentation_state = "companion-speaking"
	_send_voice_state()


func _on_voice_live_audio_finished(_payload: Dictionary) -> void:
	_restore_voice_idle_presentation()


func _on_voice_live_interrupted(payload: Dictionary) -> void:
	if not latest_voice_capture_active or latest_voice_input_mode != "voice":
		return
	latest_voice_presentation_state = "barge-in" if bool(payload.get("local", false)) else "listening"
	_send_voice_state()


func _on_ai_thinking_started(_payload: Dictionary) -> void:
	if not latest_voice_capture_active or latest_voice_input_mode != "voice":
		return
	latest_voice_presentation_state = "thinking"
	_send_voice_state()


func _on_ai_thinking_finished(_payload: Dictionary) -> void:
	if latest_voice_presentation_state == "thinking":
		_restore_voice_idle_presentation()


func _on_tts_started(_payload: Dictionary) -> void:
	if not latest_voice_capture_active or latest_voice_input_mode != "voice":
		return
	latest_voice_presentation_state = "companion-speaking"
	_send_voice_state()


func _on_tts_terminal(_payload: Dictionary) -> void:
	if latest_voice_presentation_state == "companion-speaking" or latest_voice_presentation_state == "barge-in":
		_restore_voice_idle_presentation()


func _restore_voice_idle_presentation() -> void:
	latest_voice_presentation_state = "listening" if latest_voice_capture_active and latest_voice_input_mode == "voice" else "off"
	_send_voice_state()


func _send_voice_state() -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	_write_ui_command({
		"status": "voice-state",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"capture_active": latest_voice_capture_active,
		"input_mode": latest_voice_input_mode,
		"state": latest_voice_state,
		"reason": latest_voice_reason,
		"presentation_state": latest_voice_presentation_state,
		"input_rms": latest_voice_input_rms,
		"input_peak": latest_voice_input_peak,
		"input_device": latest_voice_input_device,
		"transcript": latest_voice_transcript,
		"transcript_final": latest_voice_transcript_final,
		"transcript_sequence": latest_voice_transcript_sequence,
		"physics_committed": false,
	})


func _send_sound_state() -> void:
	if not bool(context.runtime_config.get("native_presentation_enabled", false)):
		return
	if ui_command_path.is_empty() or host_token.is_empty():
		return
	_write_ui_command({
		"status": "sound-state",
		"token": host_token,
		"sequence": Time.get_ticks_msec(),
		"master_muted": bool(context.settings.get("master_sound_muted", false)),
		"sfx_enabled": bool(context.settings.get("sfx_enabled", true)),
		"physics_committed": false,
	})


func _on_native_hover_entered(_payload: Dictionary) -> void:
	# Re-assert Runtime-owned size state whenever the native Hover menu opens.
	# Character swaps can replace the companion between two native UI polls; this
	# prevents the menu highlight from keeping the previous character's scale.
	_send_presentation_geometry_state(float(context.character.get("presentation_scale", 1.0)))
	_send_voice_state()
	# Native host owns the visible menu in production. The Godot menu remains
	# hidden, but the same Runtime hover event is still emitted for controllers
	# and future menu models.
	print("[NativeHostLifecycle] hover-enter source=native-host menu=runtime")


func _on_native_hover_exited(_payload: Dictionary) -> void:
	print("[NativeHostLifecycle] hover-leave source=native-host menu=runtime")


func _read_handoff() -> Dictionary:
	if native_input_reader != null:
		return native_input_batch.get("handoff", {})
	if not FileAccess.file_exists(handoff_path):
		return {}
	var file := FileAccess.open(handoff_path, FileAccess.READ)
	if file == null:
		return {}
	var text := file.get_as_text()
	file.close()
	var parsed: Variant = JSON.parse_string(text)
	return parsed if parsed is Dictionary else {}


func _write_status(payload: Dictionary) -> void:
	var temporary_path := handoff_path + ".runtime.tmp"
	var file := FileAccess.open(temporary_path, FileAccess.WRITE)
	if file != null:
		file.store_string(JSON.stringify(payload))
		file.close()
		DirAccess.remove_absolute(handoff_path)
		DirAccess.rename_absolute(temporary_path, handoff_path)


func _write_update_health_marker(phase: String) -> void:
	var path := OS.get_environment("OCP_UPDATE_HEALTH_FILE")
	if path.is_empty():
		return
	var version := str(OS.get_environment("OCP_UPDATE_EXPECTED_VERSION"))
	var build_info_path := OS.get_executable_path().get_base_dir().path_join("BUILD-INFO.json")
	if FileAccess.file_exists(build_info_path):
		var build_file := FileAccess.open(build_info_path, FileAccess.READ)
		if build_file != null:
			var parsed = JSON.parse_string(build_file.get_as_text())
			if parsed is Dictionary and not str(parsed.get("version", "")).is_empty():
				version = str(parsed.get("version"))
	if version.is_empty():
		version = str(ProjectSettings.get_setting("application/config/version", "0.1.0"))
	var parent := path.get_base_dir()
	DirAccess.make_dir_recursive_absolute(parent)
	var temporary := path + ".runtime.tmp"
	var file := FileAccess.open(temporary, FileAccess.WRITE)
	if file == null:
		return
	file.store_string(JSON.stringify({
		"state": "ready",
		"version": version,
		"phase": phase,
		"pid": OS.get_process_id(),
		"transactionId": OS.get_environment("OCP_UPDATE_TRANSACTION_ID"),
		"updatedAt": Time.get_datetime_string_from_system(true),
	}))
	file.close()
	DirAccess.remove_absolute(path)
	DirAccess.rename_absolute(temporary, path)
	print("[RuntimeV3] update health marker ready version=%s phase=%s" % [version, phase])


func _check_timeout() -> void:
	if attached or started_at <= 0:
		return
	if Time.get_ticks_msec() - started_at > 30_000:
		push_error("[NativeHostLifecycle] handoff timeout")
		get_tree().quit(87)
