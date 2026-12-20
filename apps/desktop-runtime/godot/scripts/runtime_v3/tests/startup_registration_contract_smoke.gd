extends SceneTree

const StartupService := preload("res://scripts/runtime_v3/services/startup_registration_service.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var service = StartupService.new()
	get_root().add_child(service)
	var command := service.startup_command()
	var ok := OS.get_name() != "Windows" or (not command.is_empty() and command.to_lower().contains("start_g12_real_character_native_runtime.ps1"))
	# No Run-key changes here. Exercise comparison rules with synthetic commands:
	# an existing but stale value must be treated as disabled so set_enabled(true)
	# can repair it, including when the install path changed after an update.
	var desired := '"C:\\Programs\\OCP\\ocp-launcher.exe"'
	ok = ok and service._registered_command_matches(desired, desired)
	ok = ok and service._registered_command_matches(desired, desired.replace("\\", "/"))
	ok = ok and service._registered_command_matches(desired.to_lower(), desired)
	ok = ok and not service._registered_command_matches('"C:\\Old\\ocp-launcher.exe"', desired)
	ok = ok and not service._registered_command_matches('"C:\\Programs\\OCP\\ocp-runtime.exe"', desired)
	ok = ok and not service._registered_command_matches("", desired)
	# RC6 regression: portable QA must never register, remove or claim the
	# installed user's HKCU Run value. A portable launcher also uses a
	# different data root when Windows starts it outside the isolated harness.
	var local_appdata := "C:/Users/OCP-QA/AppData/Local"
	var installed := local_appdata.path_join("Programs/Open Companion Platform/ocp-runtime.exe")
	var portable := "D:/ocp-architecture/s9-rc6-ai-voice-local-20261109/arm64/ocp-windows-arm64-0.1.0-s9rc.6/ocp-runtime.exe"
	var portable_isolation_ok := service._is_portable_packaged_path(portable, local_appdata) \
		and service._is_portable_packaged_path(portable.replace("/", "\\"), local_appdata.replace("/", "\\")) \
		and not service._is_portable_packaged_path(installed, local_appdata) \
		and not service._is_portable_packaged_path("C:/Tools/Godot_v4.7.1-stable_windows_arm64.exe", local_appdata)
	ok = ok and portable_isolation_ok
	# The live cold-start regression: service.load_settings must run before
	# _create_controllers, since ApplicationWindowController.start() reconciles
	# HKCU on start. Reversing this order erased a saved true preference.
	var runtime_source := FileAccess.get_file_as_string("res://scripts/runtime_v3/runtime_app.gd")
	var settings_load_index := runtime_source.find("services.settings_service.load_settings()")
	var controllers_init_index := runtime_source.find("\t_create_controllers()")
	var startup_order_safe := settings_load_index >= 0 and controllers_init_index > settings_load_index
	ok = ok and startup_order_safe
	var refresh_index := runtime_source.find("services.update_service.refresh_policy()")
	ok = ok and refresh_index > settings_load_index and refresh_index < controllers_init_index
	print("[P3.4.7] startup settings-before-controllers=", startup_order_safe)
	print("[P3.4.7] startup_registration command_ready=", not command.is_empty(), " windows=", OS.get_name() == "Windows", " strict_command_match=", ok)
	service.queue_free()
	await process_frame
	quit(0 if ok else 1)
