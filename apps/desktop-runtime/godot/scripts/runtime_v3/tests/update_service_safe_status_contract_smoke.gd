extends SceneTree

const UpdateServiceScript = preload("res://scripts/runtime_v3/services/update_service.gd")


class FakeContext:
	extends Node
	var settings := {"update_channel": "preview", "automatic_update_checks": true}


class FakeBus:
	extends Node
	var published: Array[Dictionary] = []
	var subscribers: Dictionary = {}
	func subscribe(topic: StringName, callback: Callable) -> void:
		var callbacks: Array = subscribers.get(topic, [])
		if not callbacks.has(callback):
			callbacks.append(callback)
		subscribers[topic] = callbacks
	func unsubscribe(topic: StringName, callback: Callable) -> void:
		var callbacks: Array = subscribers.get(topic, [])
		callbacks.erase(callback)
		subscribers[topic] = callbacks
	func publish(topic: StringName, payload: Dictionary) -> void:
		published.append({"topic": topic, "payload": payload.duplicate(true)})
		for callback in subscribers.get(topic, []).duplicate():
			(callback as Callable).call(payload)


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var root := ProjectSettings.globalize_path("user://g16-13c-update-service-smoke")
	var status_path := root.path_join("status.json")
	var updater_path := root.path_join("ocp-release-check.exe")
	var artifact_path := root.path_join("verified-update.zip")
	DirAccess.make_dir_recursive_absolute(root)
	_write_text(updater_path, "test updater")
	_write_text(artifact_path, "verified fixture")

	var names := ["OCP_UPDATE_MANIFEST_URL", "OCP_UPDATE_KEY_ID", "OCP_UPDATE_PUBLIC_KEY_B64", "OCP_UPDATE_PREVIEW_MANIFEST_URL", "OCP_UPDATE_PREVIEW_KEY_ID", "OCP_UPDATE_PREVIEW_PUBLIC_KEY_B64", "OCP_UPDATE_STABLE_TRUST_READY", "OCP_UPDATER_EXE", "OCP_UPDATE_STATUS_FILE", "OCP_UPDATE_AUTOMATIC_CHECKS", "OCP_UPDATE_INSTALL_ROOT"]
	var previous := {}
	for name in names:
		previous[name] = OS.get_environment(name)
	OS.set_environment("OCP_UPDATE_MANIFEST_URL", "https://updates.example.test/stable.json")
	OS.set_environment("OCP_UPDATE_KEY_ID", "stable-key")
	OS.set_environment("OCP_UPDATE_PUBLIC_KEY_B64", "stable-public-key")
	OS.set_environment("OCP_UPDATE_PREVIEW_MANIFEST_URL", "https://updates.example.test/preview.json")
	OS.set_environment("OCP_UPDATE_PREVIEW_KEY_ID", "preview-key")
	OS.set_environment("OCP_UPDATE_PREVIEW_PUBLIC_KEY_B64", "preview-public-key")
	OS.set_environment("OCP_UPDATE_STABLE_TRUST_READY", "false")
	OS.set_environment("OCP_UPDATER_EXE", updater_path)
	OS.set_environment("OCP_UPDATE_STATUS_FILE", status_path)
	OS.set_environment("OCP_UPDATE_AUTOMATIC_CHECKS", "true")
	OS.set_environment("OCP_UPDATE_INSTALL_ROOT", root)

	var holder := Node.new()
	get_root().add_child(holder)
	var context := FakeContext.new()
	var bus := FakeBus.new()
	var service := UpdateServiceScript.new()
	holder.add_child(context)
	holder.add_child(bus)
	holder.add_child(service)
	service.configure(context, bus)
	service.start()
	_write_text(status_path, JSON.stringify({
		"state": "staged", "message": "verified at C:\\private\\must-not-project.zip",
		"version": "0.2.0", "artifactPath": artifact_path,
	}))
	await _wait_for_state(service, "staged")
	var staged: Dictionary = service.safe_status()
	var staged_ok: bool = staged.get("state", "") == "staged" \
		and staged.get("channel", "") == "preview" \
		and staged.get("targetVersion", "") == "0.2.0" \
		and bool(staged.get("canCheck", false)) \
		and bool(staged.get("canApply", false)) \
		and bool(staged.get("automaticChecksEnabled", false)) \
		and not bool(staged.get("stableTrustReady", true)) \
		and int(staged.get("nextAutomaticCheckSeconds", 0)) > 0 \
		and UpdateServiceScript.AUTO_CHECK_START_DELAY_SECONDS >= 30.0 \
		and UpdateServiceScript.AUTO_CHECK_INTERVAL_SECONDS >= 3600.0 \
		and not JSON.stringify(staged).contains("private") \
		and not JSON.stringify(staged).contains("artifactPath")

	# The owner heartbeat reads no files; the detached probe publishes bounded
	# UI-only readiness. Actual command guards must still inspect live files.
	var until_ms := Time.get_ticks_msec() + 4000
	while Time.get_ticks_msec() < until_ms and not bool(service.presentation_status().get("canApply", false)):
		await process_frame
	var presentation_ready: bool = bool(service.presentation_status().get("canApply", false))
	DirAccess.remove_absolute(artifact_path)
	var live_apply_blocked: bool = not service.can_apply() and not bool(service.request_apply().get("ok", true))
	until_ms = Time.get_ticks_msec() + 4000
	while Time.get_ticks_msec() < until_ms and bool(service.presentation_status().get("canApply", true)):
		await process_frame
	var presentation_revoked: bool = not bool(service.presentation_status().get("canApply", true))
	_write_text(artifact_path, "verified fixture")
	var presentation_ok := presentation_ready and live_apply_blocked and presentation_revoked
	print("[UpdateProjectionProbe] ready=", presentation_ready, " live_blocked=", live_apply_blocked, " removed_observed=", presentation_revoked)
	# A background check must never replace a verified staged update.
	var staged_event_count := bus.published.size()
	service._next_automatic_check_msec = Time.get_ticks_msec()
	service._maybe_run_automatic_check()
	var staged_suppresses_auto_check: bool = bus.published.size() == staged_event_count \
		and service._next_automatic_check_msec == 0 \
		and bool(service.can_apply())

	var schedule_result: Dictionary = service.request_install_on_restart(true)
	var marker_path: String = service._install_on_restart_marker_path()
	var install_on_restart_scheduled: bool = bool(schedule_result.get("ok", false)) \
		and bool(service.safe_status().get("installOnRestart", false)) \
		and FileAccess.file_exists(marker_path)
	var before_exit_events := bus.published.size()
	bus.publish(&"window.exit_requested", {"source": "smoke"})
	var exit_hook_fail_closed := false
	for index in range(before_exit_events, bus.published.size()):
		if bus.published[index].get("topic") == &"update.install_on_restart_failed":
			exit_hook_fail_closed = true
			break
	exit_hook_fail_closed = exit_hook_fail_closed and bool(service.safe_status().get("installOnRestart", false))

	# A staged artifact must not permit apply or restart scheduling in Portable mode.
	var portable_marker := root.path_join("portable.mode")
	_write_text(portable_marker, "portable fixture")
	service.refresh_policy()
	var portable_status: Dictionary = service.safe_status()
	var portable_blocked: bool = service.check_availability_code() == "portable-manual-update" \
		and not bool(portable_status.get("canCheck", true)) \
		and not bool(portable_status.get("canApply", true)) \
		and not bool(portable_status.get("installOnRestart", true)) \
		and not bool(portable_status.get("automaticChecksEnabled", true)) \
		and not bool(service.request_check().get("ok", true)) \
		and not bool(service.request_apply().get("ok", true)) \
		and not bool(service.request_install_on_restart(true).get("ok", true))
	DirAccess.remove_absolute(portable_marker)
	service.refresh_policy()

	context.settings["update_channel"] = "stable"
	service.refresh_policy()
	var stable_fail_closed: bool = service.check_availability_code() == "stable-trust-pending" \
		and not bool(service.safe_status().get("automaticChecksEnabled", true))
	context.settings["update_channel"] = "preview"
	service.refresh_policy()

	_write_text(status_path, JSON.stringify({
		"state": "rolled_back", "message": "raw rollback exception and path must remain internal",
		"version": "0.1.0", "previousVersion": "0.2.0",
	}))
	await _wait_for_state(service, "rolled_back")
	var rolled_back: Dictionary = service.safe_status()
	var rollback_ok: bool = rolled_back.get("state", "") == "rolled_back" \
		and not bool(rolled_back.get("canApply", true)) \
		and not JSON.stringify(rolled_back).contains("exception")

	# When due and no staged update exists, automatic checks must enter the same
	# signed updater path and identify their source as automatic. `cmd.exe` is a
	# short-lived executable fixture; the contract only needs OS.create_process
	# to accept the spawn so no network or install mutation occurs.
	var comspec := OS.get_environment("ComSpec")
	OS.set_environment("OCP_UPDATER_EXE", comspec)
	service._last_state = "idle"
	service._check_in_flight = false
	service._next_automatic_check_msec = Time.get_ticks_msec()
	var auto_event_start := bus.published.size()
	service._maybe_run_automatic_check()
	var automatic_started := false
	for index in range(auto_event_start, bus.published.size()):
		var event := bus.published[index]
		if event.get("topic") == &"update.check_started" \
		and str((event.get("payload", {}) as Dictionary).get("source", "")) == "automatic":
			automatic_started = true
			break
	var automatic_scheduler_ok: bool = not comspec.is_empty() \
		and automatic_started \
		and service._last_state == "checking" \
		and service._check_in_flight

	service.stop()
	holder.queue_free()
	for name in names:
		OS.set_environment(name, str(previous[name]))
	for path in [status_path, updater_path, artifact_path]:
		if FileAccess.file_exists(path):
			DirAccess.remove_absolute(path)
	DirAccess.remove_absolute(root)
	var ok: bool = presentation_ok and staged_ok and staged_suppresses_auto_check and install_on_restart_scheduled and exit_hook_fail_closed and stable_fail_closed and rollback_ok and automatic_scheduler_ok and portable_blocked
	print("[G16.13C-SERVICE] staged=", staged_ok, " staged_auto_block=", staged_suppresses_auto_check, " restart_policy=", install_on_restart_scheduled, " exit_hook=", exit_hook_fail_closed, " stable_fail_closed=", stable_fail_closed, " rollback=", rollback_ok, " automatic=", automatic_scheduler_ok, " portable_blocked=", portable_blocked, " ok=", ok)
	await process_frame
	quit(0 if ok else 1)


func _wait_for_state(service: Node, expected: String) -> void:
	var deadline := Time.get_ticks_msec() + 4000
	while Time.get_ticks_msec() < deadline and service._last_state != expected:
		await process_frame


func _write_text(path: String, content: String) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	if file != null:
		file.store_string(content)
		file.close()
