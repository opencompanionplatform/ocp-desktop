extends SceneTree

const Service = preload("res://scripts/runtime_v3/services/package_service.gd")
const Worker = preload("res://scripts/runtime_v3/services/character_install_worker.gd")
const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const Integrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")
const Lease = preload("res://scripts/runtime/packages/embedded_starter_lease.gd")
const Repository = preload("res://scripts/runtime/packages/installed_character_repository.gd")
const DEST := "user://packages/characters/character.bible/1.0.0"

class Context extends Node:
	var package: Dictionary = {}
	func update_package(value: Dictionary) -> void:
		package = value.duplicate(true)

class Bus extends Node:
	var events: Array[StringName] = []
	func publish(topic: StringName, _payload: Dictionary) -> void:
		events.append(topic)

class FaultInstaller extends Installer:
	var mode := 0
	func _rename_staged_directory(source: String, destination: String) -> Error:
		var staging := source.replace("\\", "/").contains("/packages/.staging/")
		var target := destination.replace("\\", "/").ends_with("/packages/characters/character.bible/1.0.0")
		if mode != 0 and staging and target:
			if mode == 2:
				DirAccess.make_dir_recursive_absolute(destination)
				var file := FileAccess.open(destination.path_join("foreign.txt"), FileAccess.WRITE)
				file.store_string("foreign-owner")
				file.close()
				return ERR_ALREADY_EXISTS
			return ERR_INVALID_PARAMETER
		return super._rename_staged_directory(source, destination)

class FaultWorker extends Worker:
	var mode := 0
	func _new_installer() -> Installer:
		var installer := FaultInstaller.new()
		installer.mode = mode
		return installer

class TestService extends Service:
	var fault_mode := 0
	func _make_install_worker() -> Worker:
		var worker := FaultWorker.new()
		worker.mode = fault_mode
		return worker

func _initialize() -> void:
	call_deferred("_run")

func _write(path: String, value: String) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	file.store_string(value)
	file.close()

func _run() -> void:
	var context := Context.new()
	var bus := Bus.new()
	var service := TestService.new()
	root.add_child(context)
	root.add_child(bus)
	root.add_child(service)
	service.configure(context, bus)
	var initial: Dictionary = await service.ensure_embedded_starter()
	if not bool(initial.get("ok", false)):
		print("[StarterRepairTransaction] fixture failed ", initial)
		quit(2)
		return
	var state := FileAccess.get_file_as_string(Installer.STATE_FILE)
	_write(DEST.path_join("keep.txt"), "valid-original")
	var repeat: Dictionary = await service.recover_to_embedded_starter()
	var valid_preserved := bool(repeat.get("ok", false)) and not bool(repeat.get("repaired", false)) and FileAccess.get_file_as_string(DEST.path_join("keep.txt")) == "valid-original"
	var lease := Lease.new()
	var first_lock := lease.acquire()
	var second_lock := Lease.new()
	var exclusive := first_lock and not second_lock.acquire()
	var blocked: Dictionary = await service.recover_to_embedded_starter()
	var denied := not bool(blocked.get("ok", true)) and DirAccess.dir_exists_absolute(Lease.LOCK_PATH) and not Repository.new().uninstall("character.bible", "1.0.0") and FileAccess.get_file_as_string(DEST.path_join("keep.txt")) == "valid-original"
	lease.release()
	var cases := {}
	for relative in ["manifest.json", "assets/character.json", "assets/idle.webp"]:
		var target := DEST.path_join(relative)
		var expected_hash := FileAccess.get_sha256(target)
		_write(target, "{}" if relative.ends_with(".json") else "damaged-asset")
		var corrupted_hash := FileAccess.get_sha256(target)
		var result: Dictionary = await service.recover_to_embedded_starter()
		var backup := str(result.get("quarantine_path", ""))
		cases[relative] = bool(result.get("ok", false)) and bool(result.get("repaired", false)) and FileAccess.get_sha256(target) == expected_hash and not backup.is_empty() and FileAccess.get_sha256(backup.path_join(relative)) == corrupted_hash and Integrity.inspect(DEST) == "valid" and not DirAccess.dir_exists_absolute(Lease.LOCK_PATH)
	# Simulate failure only after the original has been moved into quarantine.
	_write(DEST.path_join("manifest.json"), "{}")
	_write(DEST.path_join("original-marker.txt"), "restore-me")
	var original_hash := FileAccess.get_sha256(DEST.path_join("manifest.json"))
	service.fault_mode = 1
	var failed: Dictionary = await service.recover_to_embedded_starter()
	var rollback := not bool(failed.get("ok", true)) and str(failed.get("quarantine_path", "")).is_empty() and FileAccess.get_sha256(DEST.path_join("manifest.json")) == original_hash and FileAccess.get_file_as_string(DEST.path_join("original-marker.txt")) == "restore-me" and not DirAccess.dir_exists_absolute(Lease.LOCK_PATH)
	service.fault_mode = 0
	var retried: Dictionary = await service.recover_to_embedded_starter()
	var retry_ok := bool(retried.get("ok", false)) and Integrity.inspect(DEST) == "valid"
	_write(DEST.path_join("manifest.json"), "{}")
	_write(DEST.path_join("original-marker.txt"), "quarantine-me")
	service.fault_mode = 2
	var collision: Dictionary = await service.recover_to_embedded_starter()
	var quarantine := str(collision.get("quarantine_path", ""))
	var collision_ok := not bool(collision.get("ok", true)) and not quarantine.is_empty() and FileAccess.get_file_as_string(quarantine.path_join("original-marker.txt")) == "quarantine-me" and FileAccess.get_file_as_string(DEST.path_join("foreign.txt")) == "foreign-owner" and not DirAccess.dir_exists_absolute(Lease.LOCK_PATH)
	var pointer_same := FileAccess.get_file_as_string(Installer.STATE_FILE) == state
	var no_events := bus.events.is_empty()
	var ok: bool = valid_preserved and exclusive and denied and cases.values().all(func(value: Variant) -> bool: return value == true) and rollback and retry_ok and collision_ok and pointer_same and no_events
	print("[StarterRepairTransaction] valid_preserved=", valid_preserved, " exclusive=", exclusive, " denied=", denied, " corrupt_cases=", cases, " rollback=", rollback, " retry=", retry_ok, " collision=", collision_ok, " pointer_same=", pointer_same, " no_events=", no_events, " ok=", ok)
	quit(0 if ok else 1)
