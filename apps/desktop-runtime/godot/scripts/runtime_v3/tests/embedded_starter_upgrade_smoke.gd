extends SceneTree
## Verifies the actual old and reviewed new starter archives in an isolated APPDATA.
const Service = preload("res://scripts/runtime_v3/services/package_service.gd")
const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const Repository = preload("res://scripts/runtime/packages/installed_character_repository.gd")
const Integrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")
const Lease = preload("res://scripts/runtime/packages/embedded_starter_lease.gd")
class Context extends Node:
	var package: Dictionary = {}
	func update_package(value: Dictionary) -> void:
		package = value.duplicate(true)
class Bus extends Node:
	func publish(_topic: StringName, _payload: Dictionary) -> void:
		pass
func _initialize() -> void:
	call_deferred("_run")
func _run() -> void:
	var old_path := OS.get_environment("OCP_PREVIOUS_EMBEDDED_STARTER_PACKAGE")
	var new_path := OS.get_environment("OCP_EMBEDDED_STARTER_PACKAGE")
	if not FileAccess.file_exists(old_path) or not FileAccess.file_exists(new_path):
		quit(2)
		return
	var ctx := Context.new()
	var bus := Bus.new()
	var service := Service.new()
	root.add_child(ctx)
	root.add_child(bus)
	root.add_child(service)
	service.configure(ctx, bus)
	var old_result: Dictionary = await service.install(old_path)
	var old := Repository.new().find_exact(Integrity.ID, Integrity.PREVIOUS_VERSION)
	if not bool(old_result.get("ok", false)) or old.is_empty() or not service.activate(Integrity.ID, Integrity.PREVIOUS_VERSION, false):
		print("[StarterUpgrade] old fixture failed ", old_result)
		quit(3)
		return
	var old_manifest := str(old["path"]).path_join("manifest.json")
	var old_hash := FileAccess.get_sha256(old_manifest)
	var preserved: Dictionary = await service.ensure_embedded_starter()
	var previous_active := str(Repository.new().get_active_candidate().get("version", "")) == Integrity.PREVIOUS_VERSION
	# Existing valid selections remain valid. A requested starter recovery selects
	# the new embedded version, without mutating or deleting the old one.
	var recovered: Dictionary = await service.recover_to_embedded_starter()
	var fresh := Repository.new().find_exact(Integrity.ID, Integrity.VERSION)
	var new_active := str(Repository.new().get_active_candidate().get("version", "")) == Integrity.VERSION
	var new_valid := not fresh.is_empty() and Integrity.inspect(str(fresh.get("path", ""))) == "valid"
	var old_preserved := not old_hash.is_empty() and FileAccess.get_sha256(old_manifest) == old_hash
	var lease := Lease.new()
	var owns := lease.acquire()
	var both_guarded := owns and not Repository.new().uninstall(Integrity.ID, Integrity.PREVIOUS_VERSION) and not Repository.new().uninstall(Integrity.ID, Integrity.VERSION)
	lease.release()
	# Exact identity is already installed (Store deep link takes idempotent branch).
	var exact_installed := service.is_installed_exact(Integrity.ID, Integrity.VERSION)
	var repeat := await service.recover_to_embedded_starter()
	var rollback := service.activate(Integrity.ID, Integrity.PREVIOUS_VERSION, false)
	var rollback_preserved := await service.ensure_embedded_starter()
	var ok: bool = preserved.get("status", "") == "active-preserved" and previous_active and bool(recovered.get("ok", false)) and new_active and new_valid and old_preserved and both_guarded and exact_installed and bool(repeat.get("ok", false)) and rollback and rollback_preserved.get("version", "") == Integrity.PREVIOUS_VERSION
	print("[StarterUpgrade] old_preserved=", old_preserved, " previous_active=", previous_active, " new_activated=", new_active, " new_valid=", new_valid, " both_guarded=", both_guarded, " exact_installed=", exact_installed, " rollback=", rollback, " ok=", ok)
	quit(0 if ok else 1)
