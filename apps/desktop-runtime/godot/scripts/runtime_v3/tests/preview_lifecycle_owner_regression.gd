extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

# Source-level contract fixture. This does not launch Electron or represent physical QA.
func _seed(adapter: Node) -> void:
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.lifecycle-fixture"
	adapter.preview_state["version"] = "1.0.0"
	adapter.preview_state["isPlaying"] = true
	adapter.preview_package_info = {"packageId": "character.lifecycle-fixture", "version": "1.0.0"}
	adapter.preview_active_payload = {"animation": "idle", "fps": 8.0}
	adapter.preview_prefetch_queue.assign(["idle"])
	adapter.effect_preview_mode = "all"
	adapter.effect_preview_refresh_pending = true

func _owner(adapter: Node, owner: String, generation: int) -> void:
	adapter._handle_command({"type": "shell.preview-owner", "owner": owner, "generation": generation})

func _close(adapter: Node, owner: String, generation: int) -> void:
	adapter._handle_command({"type": "shell.preview-command", "owner": owner, "generation": generation, "command": {"type": "character.preview.close", "packageId": "character.lifecycle-fixture", "version": "1.0.0"}})

func _initialize() -> void:
	var adapter := Adapter.new()
	root.add_child(adapter)
	_owner(adapter, "characters", 1)
	_seed(adapter)
	var before: int = adapter.preview_generation
	_owner(adapter, "none", 2)
	var manager_close: bool = adapter.preview_active_payload.is_empty() and adapter.preview_prefetch_queue.is_empty() and adapter.effect_preview_mode.is_empty() and not adapter.effect_preview_refresh_pending and adapter.preview_generation > before
	_owner(adapter, "chat", 3)
	_seed(adapter)
	before = adapter.preview_generation
	_owner(adapter, "characters", 4)
	var chat_to_manager: bool = adapter.preview_active_payload.is_empty() and adapter.preview_generation > before
	_seed(adapter)
	_close(adapter, "chat", 3)
	var stale_chat_close: bool = not adapter.preview_active_payload.is_empty()
	before = adapter.preview_generation
	_owner(adapter, "characters", 4)
	var duplicate_owner: bool = adapter.preview_generation == before and not adapter.preview_active_payload.is_empty()
	_owner(adapter, "chat", 5)
	var manager_to_chat: bool = adapter.preview_active_payload.is_empty()
	_seed(adapter)
	_close(adapter, "characters", 4)
	var stale_manager_close: bool = not adapter.preview_active_payload.is_empty()
	_owner(adapter, "none", 6)
	var chat_close: bool = adapter.preview_active_payload.is_empty()
	_owner(adapter, "characters", 7)
	_seed(adapter)
	_close(adapter, "characters", 7)
	var current_close: bool = adapter.preview_active_payload.is_empty()
	_owner(adapter, "characters", 8)
	_seed(adapter)
	adapter.preview_load_generation = adapter.preview_generation
	adapter.preview_load_animation = "idle"
	adapter.preview_load_is_prefetch = true
	adapter.preview_load_thread = Thread.new()
	var started: Error = adapter.preview_load_thread.start(func() -> Dictionary:
		return {"ok": true, "animation": "idle", "encoded_frames": ["fixture"], "frame_width": 1, "frame_height": 1, "fps": 8.0})
	_owner(adapter, "none", 9)
	if started == OK:
		while adapter.preview_load_thread.is_alive():
			OS.delay_msec(1)
		adapter._poll_preview_load()
	var stale_worker: bool = started == OK and adapter.preview_animation_cache.is_empty() and adapter.preview_active_payload.is_empty() and adapter.preview_load_thread == null
	var idle_generation: int = adapter.preview_generation
	var idle_media_revision: int = adapter.preview_media_revision
	_owner(adapter, "none", 10)
	var idle_none_reused: bool = adapter.preview_owner_generation == 10 and adapter.preview_generation == idle_generation and adapter.preview_media_revision == idle_media_revision
	# Known clip-budget errors must preserve the verified catalogue, whereas
	# an unknown failure still closes the whole preview (fail closed).
	_owner(adapter, "characters", 11)
	_seed(adapter)
	adapter.preview_state["clips"] = ["idle", "appear"]
	adapter.preview_requested_animation = "appear"
	adapter.preview_load_generation = adapter.preview_generation
	adapter.preview_load_animation = "appear"
	adapter.preview_load_is_prefetch = false
	adapter.preview_load_thread = Thread.new()
	var budget_started: Error = adapter.preview_load_thread.start(func() -> Dictionary:
		return {"ok": false, "error_code": "preview-encoding-budget"})
	if budget_started == OK:
		while adapter.preview_load_thread.is_alive():
			OS.delay_msec(1)
		adapter._poll_preview_load()
	var clip_failure_kept_catalogue: bool = budget_started == OK and adapter.preview_state.get("clips", []).size() == 2 and adapter.preview_state.get("errorCode", "") == "preview-encoding-budget" and adapter._preview_identity_matches({"packageId": "character.lifecycle-fixture", "version": "1.0.0"})
	adapter.preview_requested_animation = "idle"
	adapter.preview_load_generation = adapter.preview_generation
	adapter.preview_load_animation = "idle"
	adapter.preview_load_is_prefetch = false
	adapter.preview_load_thread = Thread.new()
	var integrity_started: Error = adapter.preview_load_thread.start(func() -> Dictionary:
		return {"ok": false, "error": "Preview sprite digest mismatch"})
	if integrity_started == OK:
		while adapter.preview_load_thread.is_alive():
			OS.delay_msec(1)
		adapter._poll_preview_load()
	var integrity_failure_closed: bool = integrity_started == OK and adapter.preview_package_info.is_empty() and adapter.preview_state.get("clips", []).is_empty() and adapter.preview_state.get("errorCode", "") == "preview-unavailable"
	print("[PreviewClipFailure] keeps_catalogue=%s integrity_fail_closed=%s" % [clip_failure_kept_catalogue, integrity_failure_closed])
	print("[PreviewIdleLeaseRegression] idle_none_reused=%s" % idle_none_reused)
	print("[PreviewLifecycleOwner] manager_close=%s chat_to_manager=%s stale_chat_close=%s duplicate_owner=%s manager_to_chat=%s stale_manager_close=%s chat_close=%s current_close=%s stale_worker=%s" % [manager_close,chat_to_manager,stale_chat_close,duplicate_owner,manager_to_chat,stale_manager_close,chat_close,current_close,stale_worker])
	quit(0 if idle_none_reused and manager_close and chat_to_manager and stale_chat_close and duplicate_owner and manager_to_chat and stale_manager_close and chat_close and current_close and stale_worker and clip_failure_kept_catalogue and integrity_failure_closed else 1)
