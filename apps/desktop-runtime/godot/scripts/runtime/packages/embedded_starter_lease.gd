extends RefCounted
## Shared with the native Store character installer. Never steal a stale
## directory lock; after an interrupted repair keep quarantine for recovery.
const BASE_DIR := "user://packages/characters"
const LOCK_PATH := BASE_DIR + "/.bible-install-lock"
const Integrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")
var _held := false

func acquire() -> bool:
	if _held or Integrity._has_link(BASE_DIR) or Integrity._has_link(LOCK_PATH):
		return false
	if DirAccess.make_dir_recursive_absolute(BASE_DIR) != OK:
		return false
	_held = DirAccess.make_dir_absolute(ProjectSettings.globalize_path(LOCK_PATH)) == OK
	return _held

func is_held() -> bool:
	return _held

func release() -> void:
	if not _held:
		return
	_held = false
	if DirAccess.remove_absolute(ProjectSettings.globalize_path(LOCK_PATH)) != OK:
		push_warning("[StarterRepair] lock retained; inspect recovery evidence before retry")
