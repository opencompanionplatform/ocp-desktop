extends SceneTree

const Launcher = preload("res://scripts/runtime_v3/services/desktop_shell_launcher.gd")
const App = preload("res://scripts/runtime_v3/runtime_app.gd")

class SlowLauncher extends Launcher:
	func _spawn_prepared(executable: String, arguments: PackedStringArray, view: StringName, warm: bool) -> bool:
		OS.delay_msec(150)
		return not executable.is_empty() and arguments.has("--ocp-warm=1") and view == &"chat" and warm

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var keys := ["OCP_DESKTOP_SHELL_ENABLED", "OCP_DESKTOP_SHELL_EXECUTABLE", "OCP_DESKTOP_SHELL_ROOT", "OCP_DESKTOP_SHELL_FUNCTIONAL_ADAPTER", "OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL"]
	var old := {}
	for key in keys:
		old[key] = OS.get_environment(key)
	OS.set_environment(keys[0], "1")
	OS.set_environment(keys[1], OS.get_executable_path())
	OS.set_environment(keys[2], OS.get_executable_path().get_base_dir())
	OS.set_environment(keys[3], "0")
	OS.set_environment(keys[4], "0")
	var owner := App.new()
	var launcher := SlowLauncher.new()
	owner.shell_warmup_launcher = launcher
	owner.shell_warmup_thread = Thread.new()
	var blocking_start_us := Time.get_ticks_usec()
	var blocking_result := launcher.try_warm()
	var blocking_ms := float(Time.get_ticks_usec() - blocking_start_us) / 1000.0
	var start_us := Time.get_ticks_usec()
	var queued := launcher.try_warm_async(owner.shell_warmup_thread)
	var submit_ms := float(Time.get_ticks_usec() - start_us) / 1000.0
	var duplicate_rejected := not launcher.try_warm_async(owner.shell_warmup_thread)
	var owner_frames := 0
	while queued and owner.shell_warmup_thread.is_alive():
		owner_frames += 1
		await process_frame
	var joined := owner._join_shell_warmup()
	var clean := owner.shell_warmup_thread == null and owner.shell_warmup_launcher == null and not is_instance_valid(launcher)
	var idempotent := not owner._join_shell_warmup()
	# Also exercise shutdown while the launch is still in progress.
	var early_launcher := SlowLauncher.new()
	owner.shell_warmup_launcher = early_launcher
	owner.shell_warmup_thread = Thread.new()
	var early_queued := early_launcher.try_warm_async(owner.shell_warmup_thread)
	var early_joined := owner._join_shell_warmup()
	var early_clean := owner.shell_warmup_thread == null and not is_instance_valid(early_launcher)
	owner.free()
	for key in keys:
		OS.set_environment(key, old[key])
	var ok := blocking_result and blocking_ms >= 100.0 and queued and submit_ms < 100.0 and duplicate_rejected and owner_frames > 0 and joined and clean and idempotent and early_queued and early_joined and early_clean
	print("[ShellWarmupWorkerComparison] sync_ms=", blocking_ms, " async_submit_ms=", submit_ms, " early_shutdown_join=", early_joined and early_clean)
	print("[ShellWarmupWorker] queued=", queued, " owner_submit_ms=", submit_ms, " owner_frames=", owner_frames, " duplicate_rejected=", duplicate_rejected, " joined=", joined, " clean=", clean, " idempotent=", idempotent, " ok=", ok)
	quit(0 if ok else 1)
