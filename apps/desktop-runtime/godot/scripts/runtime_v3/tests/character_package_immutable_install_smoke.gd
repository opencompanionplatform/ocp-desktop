extends SceneTree

const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const Reader = preload("res://scripts/runtime/packages/ocp_package_reader.gd")

class FailedRename extends Installer:
	var attempts := 0
	func _rename_staged_directory(_source: String, _destination: String) -> Error:
		attempts += 1
		return ERR_INVALID_PARAMETER

func _initialize() -> void:
	var package_id := "character.g4-immutable-test-%d" % Time.get_ticks_usec()
	var destination := "user://packages/characters".path_join(package_id).path_join("1.0.0")
	var zip_path := "user://g4-immutable-%d.ocp" % Time.get_ticks_usec()
	var manifest := {"packageId": package_id, "version": "1.0.0", "entry": "character.json"}
	var zip := ZIPPacker.new()
	if zip.open(zip_path) != OK:
		quit(2)
		return
	zip.start_file("manifest.json")
	zip.write_file(JSON.stringify(manifest).to_utf8_buffer())
	zip.close_file()
	zip.start_file("character.json")
	zip.write_file("{}".to_utf8_buffer())
	zip.close_file()
	zip.close()
	DirAccess.make_dir_recursive_absolute(destination)
	var marker := destination.path_join("original.txt")
	var f := FileAccess.open(marker, FileAccess.WRITE)
	f.store_string("original-package")
	f.close()
	var installer := FailedRename.new()
	installer.set_active(package_id, "1.0.0")
	var before := FileAccess.get_file_as_string(Installer.STATE_FILE)
	var read_result := Reader.new().read(zip_path)
	if not read_result.ok:
		print("[ImmutableInstall] fixture-invalid")
		quit(2)
		return
	var result := installer.install(read_result)
	read_result.close()
	var preserved := FileAccess.file_exists(marker) and FileAccess.get_file_as_string(marker) == "original-package"
	var pointer_preserved := FileAccess.get_file_as_string(Installer.STATE_FILE) == before
	var ok := not result.ok and preserved and pointer_preserved and installer.attempts == 0
	print("[ImmutableInstall] rejected=", not result.ok, " preserved=", preserved, " pointer_preserved=", pointer_preserved, " rename_attempts=", installer.attempts, " ok=", ok)
	quit(0 if ok else 1)
