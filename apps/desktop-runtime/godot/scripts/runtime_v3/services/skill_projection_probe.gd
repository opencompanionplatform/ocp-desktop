extends RefCounted
## Display-only marker discovery on a detached worker; Kernel remains authoritative.
## One persistent thread per adapter lifetime. At most one job/result outstanding.
var _thread: Thread
var _mutex := Mutex.new()
var _wake := Semaphore.new()
var _job: Dictionary = {}
var _result: Dictionary = {}
var _busy := false
var _closing := false

func start() -> bool:
	if _thread != null or _closing:
		return false
	_thread = Thread.new()
	if _thread.start(_run, Thread.PRIORITY_LOW) != OK:
		_thread = null
		return false
	return true

func submit(path: String, generation: int, started_ms: int) -> bool:
	_mutex.lock()
	if _thread == null or _closing or _busy:
		_mutex.unlock()
		return false
	_busy = true
	_job = {"path":path,"generation":generation,"started_ms":started_ms}
	_mutex.unlock()
	_wake.post()
	return true

func is_busy() -> bool:
	_mutex.lock()
	var busy := _busy
	_mutex.unlock()
	return busy


func take() -> Dictionary:
	_mutex.lock()
	var result := _result
	if not result.is_empty():
		_result = {}
		_busy = false
	_mutex.unlock()
	return result

func stop() -> void:
	if _thread == null:
		return
	_mutex.lock()
	_closing = true
	_job = {}
	_result = {}
	_mutex.unlock()
	_wake.post()
	_thread.wait_to_finish()
	_thread = null
	_busy = false

func _run() -> void:
	while true:
		_wake.wait()
		_mutex.lock()
		if _closing:
			_mutex.unlock()
			return
		var job := _job
		_job = {}
		_mutex.unlock()
		var rows := read(str(job["path"]))
		_mutex.lock()
		if not _closing:
			_result = {"generation":job["generation"],"started_ms":job["started_ms"],"rows":rows}
		_mutex.unlock()

func read(skills_root: String) -> Array:
	var result: Array = []
	var marker_root := skills_root.path_join(".store-sources")
	var directory := DirAccess.open(marker_root)
	if directory == null:
		return result
	directory.list_dir_begin()
	var file_name := directory.get_next()
	while not file_name.is_empty():
		if not directory.current_is_dir() and file_name.ends_with(".json"):
			var marker_path := marker_root.path_join(file_name)
			var file := FileAccess.open(marker_path, FileAccess.READ)
			if file != null:
				var parsed: Variant = JSON.parse_string(file.get_as_text()) if file.get_length() <= 65536 else null
				file.close()
				if parsed is Dictionary:
					var marker := parsed as Dictionary
					var package_id := str(marker.get("packageId", "")).strip_edges()
					var version := str(marker.get("version", "")).strip_edges()
					var package_manifest := skills_root.path_join(package_id).path_join(version).path_join("manifest.json")
					if marker.get("schema", "") == "ocp.store-installed-skill/1" \
					and package_id.begins_with("skill.") \
					and package_id.length() <= 160 \
					and not version.is_empty() \
					and version.length() <= 64 \
					and FileAccess.file_exists(package_manifest):
						result.append({"packageId": package_id, "version": version})
		file_name = directory.get_next()
	directory.list_dir_end()
	result.sort_custom(func(left: Dictionary, right: Dictionary) -> bool:
		return str(left.get("packageId", "")) < str(right.get("packageId", ""))
	)
	return result
