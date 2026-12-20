extends RefCounted
## Detached read-only filesystem probe. Never authorizes an updater command.
## All state transitions remain on the Runtime owner.

func read(job: Dictionary) -> Dictionary:
	var install_root := str(job.get("install_root", ""))
	var updater := str(job.get("updater", ""))
	var artifact := str(job.get("artifact", ""))
	var status_path := str(job.get("status_path", ""))
	var build_info_path := str(job.get("build_info", ""))
	var portable := false
	if not install_root.is_empty():
		var data_path := install_root.path_join("Data")
		portable = FileAccess.file_exists(install_root.path_join("portable.mode")) \
			or DirAccess.dir_exists_absolute(data_path) or FileAccess.file_exists(data_path)
	var version := str(job.get("version", ""))
	if version.is_empty():
		var info: Variant = _read_json(build_info_path)
		if info is Dictionary:
			version = str(info.get("version", ""))
	var parsed: Variant = _read_json(status_path)
	return {
		"generation": job.get("generation", -1),
		"started_ms": job.get("started_ms", 0),
		"install_root": install_root,
		"updater": updater,
		"artifact": artifact,
		"portable": portable,
		"updater_present": not updater.is_empty() and FileAccess.file_exists(updater),
		"artifact_present": not artifact.is_empty() and FileAccess.file_exists(artifact),
		"version": version,
		"status": parsed,
	}


func _read_json(path: String) -> Variant:
	if path.is_empty():
		return null
	var file := FileAccess.open(path, FileAccess.READ)
	if file == null:
		return null
	# Status/build metadata are tiny; never parse an unbounded file on the worker.
	if file.get_length() > 262144:
		file.close()
		return null
	var content := file.get_as_text()
	file.close()
	return JSON.parse_string(content)
