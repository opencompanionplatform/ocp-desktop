extends SceneTree

const Service = preload("res://scripts/runtime_v3/services/package_service.gd")
const Repository = preload("res://scripts/runtime/packages/installed_character_repository.gd")
const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const DEST := "user://packages/characters/character.bible/1.0.0"

class Context extends Node:
	var package: Dictionary = {}
	func update_package(value: Dictionary) -> void:
		package = value.duplicate(true)

class Bus extends Node:
	var events: Array[StringName] = []
	func publish(topic: StringName, _payload: Dictionary) -> void:
		events.append(topic)

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var context := Context.new()
	var bus := Bus.new()
	var service := Service.new()
	root.add_child(context)
	root.add_child(bus)
	root.add_child(service)
	service.configure(context, bus)
	var initial: Dictionary = await service.ensure_embedded_starter()
	if not bool(initial.get("ok", false)):
		print("[CorruptStarter] fixture failed ", initial)
		quit(2)
		return
	var before := FileAccess.get_file_as_string(Installer.STATE_FILE)
	var path := DEST.path_join("manifest.json")
	var original := FileAccess.get_sha256(path)
	var file := FileAccess.open(path, FileAccess.WRITE)
	file.store_string("{}")
	file.close()
	var corrupt_not_installed := Repository.new().find_exact("character.bible", "1.0.0").is_empty()
	var recovered: Dictionary = await service.recover_to_embedded_starter()
	var restored := FileAccess.get_sha256(path) == original
	var pointer_same := FileAccess.get_file_as_string(Installer.STATE_FILE) == before
	var ok := corrupt_not_installed and bool(recovered.get("ok", false)) and restored and pointer_same
	print("[CorruptStarter] invalid=", corrupt_not_installed, " recovered=", recovered.get("ok", false), " restored=", restored, " pointer_same=", pointer_same, " ok=", ok, " result=", recovered)
	quit(0 if ok else 1)
