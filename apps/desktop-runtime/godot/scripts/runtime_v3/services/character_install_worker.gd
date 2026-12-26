extends RefCounted
## Owns only detached package data and filesystem I/O. The service owns activation.
const Reader = preload("res://scripts/runtime/packages/ocp_package_reader.gd")
const Validator = preload("res://scripts/runtime/packages/ocp_package_validator.gd")
const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")
const StarterLease = preload("res://scripts/runtime/packages/embedded_starter_lease.gd")
const StarterIntegrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")

var _mutex := Mutex.new()
var _canceled := false

func cancel() -> void:
	_mutex.lock()
	_canceled = true
	_mutex.unlock()

func is_canceled() -> bool:
	_mutex.lock()
	var result := _canceled
	_mutex.unlock()
	return result

func run(path: String, expected_id: String, expected_version: String, repair_lease: StarterLease = null) -> Dictionary:
	var result := _run_impl(path, expected_id, expected_version, repair_lease)
	if repair_lease != null:
		repair_lease.release()
	return result

func _run_impl(path: String, expected_id: String, expected_version: String, repair_lease: StarterLease) -> Dictionary:
	if is_canceled():
		return {"ok": false, "canceled": true}
	var read_result := Reader.new().read(path)
	if not read_result.ok:
		read_result.close()
		return {"ok": false, "error": read_result.error_message}
	var validation := Validator.new().validate(read_result)
	if not validation.ok or is_canceled():
		read_result.close()
		return {"ok": false, "error": validation.error_message, "canceled": is_canceled()}
	var manifest: Dictionary = read_result.manifest
	var id := str(manifest.get("packageId", manifest.get("id", ""))).strip_edges()
	var version := str(manifest.get("version", "")).strip_edges()
	if not expected_id.is_empty() and (id != expected_id or version != expected_version):
		read_result.close()
		return {"ok": false, "error": "Embedded starter identity mismatch: %s@%s" % [id, version]}
	var installer := _new_installer()
	var result: Installer.InstallResult
	if repair_lease != null:
		if expected_id != StarterIntegrity.ID or expected_version != StarterIntegrity.VERSION:
			read_result.close()
			return {"ok": false, "error": "Unexpected recovery identity"}
		result = installer.repair_embedded_starter(read_result, Callable(self, "is_canceled"), repair_lease)
	else:
		result = installer.install(read_result, false, Callable(self, "is_canceled"))
	read_result.close()
	if not result.ok:
		return {"ok": false, "error": result.error_message, "canceled": is_canceled(), "quarantine_path": result.quarantine_path}
	return {"ok": true, "packageId": result.package_id, "version": result.version, "path": result.installed_path, "repaired": result.repaired, "quarantine_path": result.quarantine_path}

func _new_installer() -> Installer:
	return Installer.new()
