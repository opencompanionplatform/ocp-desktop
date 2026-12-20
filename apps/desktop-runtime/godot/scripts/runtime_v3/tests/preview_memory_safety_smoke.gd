extends SceneTree

const CharacterServiceScript = preload("res://scripts/runtime_v3/services/character_service.gd")
const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var prior_disk := OS.get_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE")
	var prior_prefetch := OS.get_environment("OCP_PREVIEW_BACKGROUND_PREFETCH")
	var holder := Node.new()
	get_root().add_child(holder)
	var service := CharacterServiceScript.new()
	var adapter := AdapterScript.new()
	holder.add_child(service)
	holder.add_child(adapter)
	var cache_key := "memory-safety-contract-%d" % Time.get_ticks_usec()
	var payload := {
		"ok": true, "animation": "idle", "loop": true, "fps": 8.0,
		"encoded_frames": ["AAAA"], "frame_width": 8, "frame_height": 8,
	}
	# Test direct opt-in serialization first, then verify normal runtime mode
	# never deserializes existing bytes or adds new persistent payloads.
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", "1")
	service._store_preview_payload_cache(cache_key, payload)
	var enabled_read: Dictionary = service._load_preview_payload_cache(cache_key, "idle")
	var enabled_ok := bool(enabled_read.get("ok", false))
	var disk_path := ProjectSettings.globalize_path(service._preview_payload_cache_path(cache_key))
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", "")
	var disabled_read: Dictionary = service._load_preview_payload_cache(cache_key, "idle")
	service._store_preview_payload_cache(cache_key + "-blocked", payload)
	var disabled_ok := disabled_read.is_empty() \
		and not FileAccess.file_exists(ProjectSettings.globalize_path(service._preview_payload_cache_path(cache_key + "-blocked")))
	OS.set_environment("OCP_PREVIEW_BACKGROUND_PREFETCH", "")
	adapter.preview_package_info = {"packageId": "character.contract", "version": "1.0.0"}
	adapter.preview_state["clips"] = ["idle", "think", "speak"]
	adapter._queue_chat_core_preview_prefetch(true)
	var idle_prefetch_ok := adapter.preview_prefetch_queue.is_empty() and adapter.preview_load_thread == null
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", prior_disk)
	OS.set_environment("OCP_PREVIEW_BACKGROUND_PREFETCH", prior_prefetch)
	DirAccess.remove_absolute(disk_path)
	holder.free()
	await process_frame
	var ok := enabled_ok and disabled_ok and idle_prefetch_ok
	print("[PreviewMemorySafety] opt_in_disk=%s disabled_disk=%s deferred_prefetch=%s ok=%s" % [
		enabled_ok, disabled_ok, idle_prefetch_ok, ok
	])
	quit(0 if ok else 1)
