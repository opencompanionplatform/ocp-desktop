extends SceneTree

const PATHS := [
	"res://scripts/runtime_v3/services/tts_service.gd",
	"res://scripts/runtime_v3/services/credential_service.gd",
	"res://scripts/runtime_v3/services/cloud_session_service.gd",
	"res://scripts/runtime_v3/services/cloud_auth_service.gd",
	"res://scripts/runtime_v3/services/cloud_device_service.gd",
	"res://scripts/runtime_v3/services/cloud_library_service.gd",
	"res://scripts/runtime_v3/services/cloud_download_service.gd",
	"res://scripts/runtime_v3/services/cloud_deep_link_service.gd",
	"res://scripts/runtime_v3/services/progression_queue_service.gd",
	"res://scripts/runtime_v3/services/cloud_progression_service.gd",
	"res://scripts/runtime_v3/services/localization_service.gd",
	"res://scripts/runtime_v3/services/startup_registration_service.gd",
	"res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd",
	"res://scripts/runtime_v3/controllers/chat_session_orchestrator.gd",
]

func _initialize() -> void:
	for path in PATHS:
		print("[PRELOAD-PROBE] before ", path)
		var resource := load(path)
		print("[PRELOAD-PROBE] after ", path, " ok=", resource != null)
		if resource == null:
			quit(1)
			return
	print("[PRELOAD-PROBE] before runtime_app.gd")
	var runtime_script := load("res://scripts/runtime_v3/runtime_app.gd")
	print("[PRELOAD-PROBE] after runtime_app.gd ok=", runtime_script != null)
	# Branding regression: a 256x256 icon must be loadable from the source
	# assets before the packager produces the PCK. The runtime applies it with
	# DisplayServer.set_icon(), not only window_set_icon().
	var icon_resource := load("res://assets/icons/ocp.png") as Texture2D
	var icon_image := icon_resource.get_image() if icon_resource != null else Image.new()
	var icon_ok: bool = ProjectSettings.get_setting("application/config/icon") == "res://assets/icons/ocp.png" and not icon_image.is_empty() and icon_image.get_width() >= 128 and icon_image.get_height() >= 128
	print("[PRELOAD-PROBE] packaged OCP icon source ok=", icon_ok)
	quit(0 if runtime_script != null and icon_ok else 1)
