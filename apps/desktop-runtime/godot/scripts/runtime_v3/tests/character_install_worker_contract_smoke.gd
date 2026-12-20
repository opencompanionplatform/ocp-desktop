extends SceneTree

const Service = preload("res://scripts/runtime_v3/services/package_service.gd")
const Worker = preload("res://scripts/runtime_v3/services/character_install_worker.gd")
const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

class FakeContext extends Node:
	var package: Dictionary = {}
	func update_package(value: Dictionary) -> void:
		package = value.duplicate(true)

class InjectedInstaller extends Installer:
	var lock := Mutex.new()
	var attempts := 0
	var fail_count := 2
	func attempt_count() -> int:
		lock.lock()
		var n := attempts
		lock.unlock()
		return n
	func _rename_staged_directory(source: String, destination: String) -> Error:
		lock.lock()
		attempts += 1
		var should_fail := attempts <= fail_count
		lock.unlock()
		if should_fail:
			return FAILED
		return super._rename_staged_directory(source, destination)

class InjectedWorker extends Worker:
	var injected := InjectedInstaller.new()
	func _new_installer() -> Installer:
		return injected

class TestService extends Service:
	var fail_count := 2
	var worker: InjectedWorker
	func _make_install_worker() -> Worker:
		worker = InjectedWorker.new()
		worker.injected.fail_count = fail_count
		return worker

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var path := OS.get_environment("OCP_EMBEDDED_STARTER_PACKAGE")
	if not FileAccess.file_exists(path):
		quit(2)
		return
	var service := TestService.new()
	var context := FakeContext.new()
	var bus := Bus.new()
	root.add_child(context)
	root.add_child(bus)
	root.add_child(service)
	service.configure(context, bus)
	service.start()
	var events: Array[StringName] = []
	bus.event_published.connect(func(topic: StringName, _payload: Dictionary): events.append(topic))
	service.fail_count = 99
	bus.publish(&"package.install_requested", {"path": path})
	var deadline := Time.get_ticks_msec() + 10000
	while service.worker != null and service.worker.injected.attempt_count() == 0 and Time.get_ticks_msec() < deadline:
		await process_frame
	var reached_retry := service.worker != null and service.worker.injected.attempt_count() > 0
	var early_state_clean := not FileAccess.file_exists(Installer.STATE_FILE)
	var duplicate: Dictionary = await service.install(path)
	var duplicate_denied := not bool(duplicate.get("ok", false)) and str(duplicate.get("error", "")).contains("already in progress")
	var cancel_started := Time.get_ticks_msec()
	service.quiesce_install_worker()
	var cancel_submit_ms := Time.get_ticks_msec() - cancel_started
	var cancel_heartbeat := 0
	while service._install_thread != null and Time.get_ticks_msec() < deadline:
		cancel_heartbeat += 1
		await process_frame
	var drain_ms := Time.get_ticks_msec() - cancel_started
	var drained := service._install_thread == null and (drain_ms <= 30 or cancel_heartbeat > 0)
	var stop_started := Time.get_ticks_msec()
	service.stop()
	var stop_ms := Time.get_ticks_msec() - stop_started
	await process_frame
	var canceled_clean := service._install_thread == null and not FileAccess.file_exists(Installer.STATE_FILE) and not DirAccess.dir_exists_absolute("user://packages/characters/character.bible/1.0.0") and not events.has(&"package.installed")
	service.start()
	service.fail_count = 2
	bus.publish(&"package.install_requested", {"path": path})
	var heartbeat := 0
	var early_activation := false
	var early_success := false
	var voice_dispatched := false
	deadline = Time.get_ticks_msec() + 10000
	while service._install_thread != null and Time.get_ticks_msec() < deadline:
		heartbeat += 1
		if service.worker.injected.attempt_count() < 3:
			early_activation = early_activation or FileAccess.file_exists(Installer.STATE_FILE)
			early_success = early_success or events.has(&"package.installed")
			if not voice_dispatched:
				bus.publish(&"tts.cancel_requested", {})
				voice_dispatched = events.has(&"tts.cancel_requested")
		await process_frame
	await process_frame
	var installed: bool = context.package.get("active_id", "") == "character.bible" and events.count(&"package.installed") == 1 and FileAccess.file_exists(Installer.STATE_FILE)
	var attempts := service.worker.injected.attempt_count()
	var ok: bool = reached_retry and early_state_clean and duplicate_denied and canceled_clean and drained and cancel_submit_ms < 100 and stop_ms < 500 and heartbeat > 1 and not early_activation and not early_success and voice_dispatched and installed and attempts == 3
	service.stop()
	print("[InstallWorkerContract] reached_retry=", reached_retry, " duplicate_denied=", duplicate_denied, " canceled_clean=", canceled_clean, " cancel_submit_ms=", cancel_submit_ms, " drain_ms=", drain_ms, " cancel_heartbeat=", cancel_heartbeat, " terminal_stop_ms=", stop_ms, " heartbeat=", heartbeat, " voice_event=", voice_dispatched, " early_activation=", early_activation, " early_success=", early_success, " installed=", installed, " attempts=", attempts, " ok=", ok)
	quit(0 if ok else 1)
