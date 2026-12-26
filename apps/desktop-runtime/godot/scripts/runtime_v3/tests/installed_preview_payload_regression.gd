extends SceneTree

# Runs against an explicitly supplied isolated installed-package fixture.
# No active user profile, upload, signing or settings modification.
const CharacterServiceScript = preload("res://scripts/runtime_v3/services/character_service.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var args := OS.get_cmdline_user_args()
	if args.size() != 1 or not DirAccess.dir_exists_absolute(args[0]):
		print("PREVIEW_QA_ERROR missing isolated package path")
		quit(2)
		return
	var root := args[0]
	var service := CharacterServiceScript.new()
	get_root().add_child(service)
	var manifest: Variant = JSON.parse_string(FileAccess.get_file_as_string(root.path_join("manifest.json")))
	if not manifest is Dictionary:
		print("PREVIEW_QA_ERROR invalid manifest")
		quit(2)
		return
	var pkg := {"path": root, "manifest": manifest}
	var metadata: Dictionary = service.load_preview_metadata(pkg)
	print("PREVIEW_META ", JSON.stringify({"ok": metadata.get("ok", false), "error": metadata.get("error", ""), "errorCode": metadata.get("error_code", ""), "clips": metadata.get("animations", []).size()}))
	if not metadata.get("ok", false):
		service.free()
		quit(1)
		return
	var passed := 0
	var failed := 0
	for animation in metadata["animations"]:
		var result: Dictionary = service.build_preview_animation_payload(pkg, animation, metadata["prepared_entry"])
		if bool(result.get("ok", false)):
			passed += 1
		else:
			failed += 1
		print("PREVIEW_CLIP ", JSON.stringify({"animation": animation, "ok": result.get("ok", false), "error": result.get("error", ""), "errorCode": result.get("error_code", ""), "frames": result.get("encoded_frames", []).size(), "width": result.get("frame_width", 0), "height": result.get("frame_height", 0)}))
	print("PREVIEW_RESULT ", JSON.stringify({"passed": passed, "failed": failed}))
	service.free()
	quit(0 if failed == 0 else 1)
