extends RefCounted
class_name CharacterPackageInstaller
## Extracts a validated character package using normalized safe ZIP paths.

const ZipPathUtil = preload("res://scripts/runtime/packages/ocp_zip_path_util.gd")

const BASE_DIR := "user://packages/characters"
const STAGING_DIR := "user://packages/.staging"
const STATE_FILE := "user://runtime/state.json"
const StarterIntegrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")
const StarterLease = preload("res://scripts/runtime/packages/embedded_starter_lease.gd")
const STARTER_QUARANTINE := "user://packages/.quarantine/embedded-bible"


class InstallResult:
	var ok: bool = false
	var error_message: String = ""
	var installed_path: String = ""
	var package_id: String = ""
	var version: String = ""
	var quarantine_path: String = ""
	var repaired: bool = false


func install(read_result: Object, persist_active: bool = true, canceled: Callable = Callable()) -> InstallResult:
	return _install_owned(read_result, persist_active, canceled, false, null)


# Only the embedded-starter worker may request this operation after the
# native owner-thread check establishes local (not Store-managed) identity.
func repair_embedded_starter(read_result: Object, canceled: Callable, lease: StarterLease) -> InstallResult:
	return _install_owned(read_result, false, canceled, true, lease)


func _install_owned(read_result: Object, persist_active: bool, canceled: Callable, repair: bool, lease: StarterLease) -> InstallResult:
	var result := InstallResult.new()
	if read_result == null or not bool(read_result.get("ok")):
		return _fail(result, "Package has not been read successfully")
	var manifest: Dictionary = read_result.manifest
	var id := str(manifest.get("packageId", manifest.get("id", ""))).strip_edges()
	var version := str(manifest.get("version", "")).strip_edges()
	var is_starter := StarterIntegrity.is_protected_identity(id, version)
	if repair and (id != StarterIntegrity.ID or version != StarterIntegrity.VERSION or str(manifest.get("type", "")) != "character"):
		return _fail(result, "Repair is limited to embedded Bible identity")
	if not is_starter:
		return _install(read_result, persist_active, canceled, false)
	if StarterIntegrity._has_link(BASE_DIR) or StarterIntegrity._has_link(STAGING_DIR):
		return _fail(result, "Unsafe linked starter repository")
	if repair:
		# Owner verified native local classification under this same lease.
		if lease == null or not lease.is_held():
			return _fail(result, "Embedded Bible recovery requires the owner lease")
		return _install(read_result, false, canceled, true)
	var owned := StarterLease.new()
	if not owned.acquire():
		return _fail(result, "Embedded Bible installation/recovery is already owned")
	result = _install(read_result, persist_active, canceled, false)
	owned.release()
	return result


func _install(read_result: Object, persist_active: bool, canceled: Callable, repair: bool) -> InstallResult:
	var result := InstallResult.new()

	if read_result == null \
	or not bool(read_result.get("ok")):
		return _fail(
			result,
			"Package has not been read successfully"
		)

	var manifest: Dictionary = read_result.manifest
	var zip: ZIPReader = read_result.zip

	if zip == null:
		return _fail(
			result,
			"ZIPReader is closed - cannot extract files"
		)

	var package_id: String = str(
		manifest.get("packageId", manifest.get("id", ""))
	).strip_edges()
	var version: String = str(
		manifest.get("version", "")
	).strip_edges()

	if package_id.is_empty() or version.is_empty():
		return _fail(
			result,
			"packageId or version missing from manifest"
		)

	if not _is_safe_segment(package_id) \
	or not _is_safe_segment(version):
		return _fail(
			result,
			"Unsafe package id or version"
		)

	result.package_id = package_id
	result.version = version

	DirAccess.make_dir_recursive_absolute(BASE_DIR)
	DirAccess.make_dir_recursive_absolute(STAGING_DIR)

	var stage_dir: String = (
		"%s/%s-%s-%s"
		% [
			STAGING_DIR,
			package_id,
			version,
			Crypto.new().generate_random_bytes(16).hex_encode(),
		]
	)
	var destination_dir: String = (
		"%s/%s/%s"
		% [BASE_DIR, package_id, version]
	)

	# Installed identities are immutable. A normal install must never remove
	# the last usable version or replace an active package in place.
	var repairing_existing := repair and DirAccess.dir_exists_absolute(destination_dir)
	if StarterIntegrity._has_link(destination_dir):
		return _fail(result, "Unsafe linked package destination")
	if repairing_existing:
		var state := StarterIntegrity.inspect(destination_dir, canceled)
		if state == "valid":
			result.ok = true
			result.installed_path = destination_dir
			return result
		if state != "invalid":
			return _fail(result, "Existing starter integrity is indeterminate; preserve installation")
	elif DirAccess.dir_exists_absolute(destination_dir) or FileAccess.file_exists(destination_dir):
		return _fail(result, "Package version already exists; install a new version")
	var make_stage_error: Error = (
		DirAccess.make_dir_absolute(ProjectSettings.globalize_path(stage_dir))
	)
	if make_stage_error != OK:
		return _fail(
			result,
			"Cannot create staging directory: error %d"
			% make_stage_error
		)

	var extraction_error: String = _extract_all(
		zip,
		stage_dir,
		canceled
	)
	if not extraction_error.is_empty():
		_remove_dir_recursive(stage_dir)
		return _fail(result, extraction_error)

	var manifest_path: String = stage_dir.path_join(
		"manifest.json"
	)
	var entry_relative: String = ZipPathUtil.normalize(
		str(manifest.get("entry", ""))
	)
	var entry_path: String = stage_dir.path_join(
		entry_relative
	)

	if not FileAccess.file_exists(manifest_path):
		_remove_dir_recursive(stage_dir)
		return _fail(
			result,
			"Staged package has no manifest.json"
		)

	if entry_relative.is_empty() \
	or not FileAccess.file_exists(entry_path):
		_remove_dir_recursive(stage_dir)
		return _fail(
			result,
			"Staged package entry is missing: %s"
			% entry_relative
		)

	# Recheck after extraction: another owner may have committed while the
	# staging directory was being prepared. Only our staging data is removable.
	if not repairing_existing and (DirAccess.dir_exists_absolute(destination_dir) or FileAccess.file_exists(destination_dir)):
		_remove_dir_recursive(stage_dir)
		return _fail(result, "Package version already exists; install a new version")
	if repair and StarterIntegrity.inspect(stage_dir, canceled) != "valid":
		_remove_dir_recursive(stage_dir)
		return _fail(result, "Replacement Bible failed staged integrity verification")

	var destination_parent: String = (
		destination_dir.get_base_dir()
	)
	var make_parent_error: Error = (
		DirAccess.make_dir_recursive_absolute(
			destination_parent
		)
	)
	if make_parent_error != OK:
		_remove_dir_recursive(stage_dir)
		return _fail(
			result,
			"Cannot create package destination: error %d"
			% make_parent_error
		)

	var rename_error: Error
	if repairing_existing:
		rename_error = _repair_commit(result, stage_dir, destination_dir, canceled)
	else:
		rename_error = _commit_staged_directory(stage_dir, destination_dir, canceled)
	if rename_error != OK:
		_remove_dir_recursive(stage_dir)
		return _fail(
			result,
			"Cannot commit staged package: error %d; quarantine=%s"
			% [rename_error, result.quarantine_path]
		)

	result.installed_path = destination_dir
	result.ok = true
	if persist_active:
		_save_active_state(package_id, version)

	print(
		"CharacterPackageInstaller: installed '%s@%s' -> %s"
		% [package_id, version, destination_dir]
	)
	return result


# Only an invalid local starter may be quarantined. Never delete the old
# directory, even after a successful repair. On any commit failure restore it
# without honoring cancellation; a concurrent destination is never overwritten.
func _repair_commit(result: InstallResult, stage_dir: String, destination_dir: String, canceled: Callable) -> Error:
	if StarterIntegrity.inspect(destination_dir, canceled) != "invalid":
		return ERR_BUSY
	if canceled.is_valid() and bool(canceled.call()):
		return ERR_SKIP
	if StarterIntegrity._has_link(STARTER_QUARANTINE):
		return ERR_UNAUTHORIZED
	if DirAccess.make_dir_recursive_absolute(STARTER_QUARANTINE) != OK:
		return ERR_CANT_CREATE
	var backup := STARTER_QUARANTINE.path_join(Crypto.new().generate_random_bytes(16).hex_encode())
	if DirAccess.dir_exists_absolute(backup) or FileAccess.file_exists(backup):
		return ERR_ALREADY_EXISTS
	var moved := _rename_staged_directory(ProjectSettings.globalize_path(destination_dir), ProjectSettings.globalize_path(backup))
	if moved != OK:
		return moved
	result.quarantine_path = backup
	var committed := _commit_staged_directory(stage_dir, destination_dir, canceled)
	if committed == OK:
		result.repaired = true
		return OK
	# Restore only into an absent destination. No delete/overwrite of a
	# competing owner. The retained backup is explicit recovery evidence.
	var restored := _commit_staged_directory(backup, destination_dir)
	if restored == OK:
		result.quarantine_path = ""
	else:
		push_error("[StarterRepair] original retained in quarantine: %s; rollback_error=%d" % [backup, restored])
	return committed


# Windows file scanners or outstanding directory handles can briefly prevent
# an otherwise valid atomic rename. Never copy partially installed assets into
# the repository, overwrite a concurrent destination, or activate on failure.
func _commit_staged_directory(stage_dir: String, destination_dir: String, canceled: Callable = Callable()) -> Error:
	var source := ProjectSettings.globalize_path(stage_dir)
	var destination := ProjectSettings.globalize_path(destination_dir)
	var last_error: Error = FAILED
	for delay_ms in [0, 50, 100, 200, 400, 800]:
		var remaining: int = delay_ms
		while remaining > 0:
			if canceled.is_valid() and bool(canceled.call()):
				return ERR_SKIP
			var slice := mini(remaining, 10)
			OS.delay_msec(slice)
			remaining -= slice
		if canceled.is_valid() and bool(canceled.call()):
			return ERR_SKIP
		if not DirAccess.dir_exists_absolute(source) or DirAccess.dir_exists_absolute(destination) or FileAccess.file_exists(destination):
			return last_error
		last_error = _rename_staged_directory(source, destination)
		if last_error == OK:
			return OK
		if last_error not in [FAILED, ERR_CANT_CREATE, ERR_CANT_OPEN, ERR_BUSY, ERR_FILE_CANT_WRITE, ERR_UNAUTHORIZED]:
			return last_error
		print("[CharacterPackageCommit] retryable_rename_error=%d delay_ms=%d" % [last_error, delay_ms])
	return last_error


func _rename_staged_directory(source: String, destination: String) -> Error:
	return DirAccess.rename_absolute(source, destination)


func set_active(package_id: String, version: String) -> void:
	_save_active_state(package_id, version)


func _extract_all(zip: ZIPReader, destination_root: String, canceled: Callable = Callable()) -> String:
	var files: PackedStringArray = zip.get_files()

	for actual_zip_path in files:
		if canceled.is_valid() and bool(canceled.call()):
			return "Package installation canceled"
		var normalized_path: String = ZipPathUtil.normalize(
			actual_zip_path
		)

		if normalized_path.is_empty():
			continue

		if actual_zip_path.ends_with("/") \
		or actual_zip_path.ends_with("\\"):
			continue

		if not ZipPathUtil.is_safe_relative_path(
			actual_zip_path
		):
			return (
				"Unsafe ZIP path rejected: %s"
				% actual_zip_path
			)

		var destination_file: String = (
			ZipPathUtil.destination_path(
				destination_root,
				actual_zip_path
			)
		)
		if destination_file.is_empty():
			return (
				"Cannot resolve extraction path: %s"
				% actual_zip_path
			)

		var parent_dir: String = (
			destination_file.get_base_dir()
		)
		var make_error: Error = (
			DirAccess.make_dir_recursive_absolute(
				parent_dir
			)
		)
		if make_error != OK:
			return (
				"Cannot create extraction directory '%s': error %d"
				% [parent_dir, make_error]
			)

		# Use the actual ZIP entry name returned by get_files().
		var data: PackedByteArray = zip.read_file(
			actual_zip_path
		)
		var output := FileAccess.open(
			destination_file,
			FileAccess.WRITE
		)
		if output == null:
			return (
				"Cannot write '%s': error %d"
				% [
					destination_file,
					FileAccess.get_open_error(),
				]
			)

		output.store_buffer(data)
		output.close()

	return ""


func _save_active_state(
	package_id: String,
	version: String
) -> void:
	var state: Dictionary = {
		"activeCharacter": {
			"packageId": package_id,
			"version": version,
		}
	}

	DirAccess.make_dir_recursive_absolute(
		"user://runtime"
	)

	var file := FileAccess.open(
		STATE_FILE,
		FileAccess.WRITE
	)
	if file == null:
		push_warning(
			"CharacterPackageInstaller: cannot write state file"
		)
		return

	file.store_string(JSON.stringify(state, "\t"))
	file.close()


func _is_safe_segment(value: String) -> bool:
	if value.is_empty() \
	or value == "." \
	or value == "..":
		return false

	return (
		not value.contains("/")
		and not value.contains("\\")
		and not value.contains(":")
	)


func _remove_dir_recursive(path: String) -> bool:
	var directory := DirAccess.open(path)
	if directory == null:
		return not DirAccess.dir_exists_absolute(path)

	directory.list_dir_begin()
	var name: String = directory.get_next()

	while not name.is_empty():
		if name != "." and name != "..":
			var child_path: String = path.path_join(name)

			if directory.current_is_dir():
				if not _remove_dir_recursive(child_path):
					directory.list_dir_end()
					return false
			else:
				var remove_error: Error = (
					DirAccess.remove_absolute(child_path)
				)
				if remove_error != OK:
					directory.list_dir_end()
					return false

		name = directory.get_next()

	directory.list_dir_end()
	return DirAccess.remove_absolute(path) == OK


func _fail(
	result: InstallResult,
	message: String
) -> InstallResult:
	result.ok = false
	result.error_message = message
	push_warning("CharacterPackageInstaller: " + message)
	return result
