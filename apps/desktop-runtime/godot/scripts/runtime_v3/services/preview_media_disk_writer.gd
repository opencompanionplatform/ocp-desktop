extends RefCounted
## Single producer, one worker, one pending immutable projection.
## No filesystem operations while holding the producer lock. Media generation
## is also checked by Electron, including during a close/reopen publication race.
const MAX_FRAME_LENGTH := 262144
const MAX_THUMB_LENGTH := 65536
const MAX_THUMBS := 7

var _thread: Thread
var _lock := Mutex.new()
var _wake := Semaphore.new()
var _directory := ""
var _pending: Dictionary = {}
var _stopping := false
var _latest_generation := -1
var _latest_revision := -1
var _written := 0
var _coalesced := 0
var _discarded := 0
var _failures := 0
var _last_error := OK
var _published_revision := -1
var _qa_trace := false

func start(directory: String) -> bool:
	if _thread != null or directory.is_empty():
		return false
	_directory = directory
	_qa_trace = OS.get_environment("OCP_QA_BRIDGE_TRACE") == "1"
	_stopping = false
	_thread = Thread.new()
	if _thread.start(Callable(self, "_worker")) != OK:
		_thread = null
		return false
	return true

func submit(projection: Dictionary) -> bool:
	if _thread == null:
		return false
	var thumbs: Variant = projection.get("clipThumbnailPngBase64", {})
	var frame: Variant = projection.get("framePngBase64", "")
	if not thumbs is Dictionary or thumbs.size() > MAX_THUMBS or not frame is String or frame.length() > MAX_FRAME_LENGTH:
		return false
	for key in thumbs:
		if not key is String or key.length() > 80 or not thumbs[key] is String or thumbs[key].length() > MAX_THUMB_LENGTH:
			return false
	# Only plain strings/numbers and one bounded dictionary; no scene references.
	var detached := projection.duplicate(true)
	var generation := int(detached.get("generation", -1))
	var revision := int(detached.get("revision", -1))
	_lock.lock()
	if _stopping or generation < _latest_generation or revision <= _latest_revision:
		_lock.unlock()
		return false
	_latest_generation = generation
	_latest_revision = revision
	var wake := _pending.is_empty()
	if not wake:
		_coalesced += 1
	_pending = detached
	_lock.unlock()
	if wake:
		_wake.post()
	return true

func stop(drain: bool = true) -> void:
	if _thread == null:
		return
	_lock.lock()
	_stopping = true
	if not drain:
		_pending = {}
	_lock.unlock()
	_wake.post()
	_thread.wait_to_finish()
	_thread = null

func status() -> Dictionary:
	_lock.lock()
	var result := {"written": _written, "coalesced": _coalesced, "discarded": _discarded, "failures": _failures, "last_error": _last_error, "published_revision": _published_revision, "pending": int(not _pending.is_empty())}
	_lock.unlock()
	return result

func _worker() -> void:
	while true:
		_wake.wait()
		_lock.lock()
		var payload := _pending
		_pending = {}
		var stopping := _stopping
		_lock.unlock()
		if not payload.is_empty():
			_publish(payload)
		if stopping:
			return

func _publish(payload: Dictionary) -> void:
	var started := Time.get_ticks_usec()
	var temporary := _directory.path_join("preview-media.json.tmp")
	var destination := _directory.path_join("preview-media.json")
	var error := OK
	var file := FileAccess.open(temporary, FileAccess.WRITE)
	if file == null:
		error = FileAccess.get_open_error()
	else:
		# Stream fields, avoiding a single large serialized JSON allocation.
		file.store_string("{")
		var index := 0
		for key in payload:
			if index > 0:
				file.store_string(",")
			file.store_string(JSON.stringify(key) + ":")
			if key == "clipThumbnailPngBase64":
				file.store_string("{")
				var thumb_index := 0
				var thumbs: Dictionary = payload[key]
				for animation in thumbs:
					if thumb_index > 0:
						file.store_string(",")
					file.store_string(JSON.stringify(animation) + ":")
					file.store_string(JSON.stringify(thumbs[animation]))
					thumb_index += 1
				file.store_string("}")
			else:
				file.store_string(JSON.stringify(payload[key]))
			index += 1
		file.store_string("}")
		file.flush()
		error = file.get_error()
		file.close()
	# Drop superseded generations before publishing when possible; the reader
	# enforces the generation fence even if a new submit races with rename.
	_lock.lock()
	var stale := int(payload["generation"]) != _latest_generation
	_lock.unlock()
	if stale:
		DirAccess.remove_absolute(temporary)
		_lock.lock()
		_discarded += 1
		_lock.unlock()
		return
	if error == OK:
		# Never remove the last complete destination to force a replacement.
		# A transient Windows sharing conflict can recover on the next frame.
		error = DirAccess.rename_absolute(temporary, destination)
		for attempt in range(3):
			if error == OK:
				break
			OS.delay_msec(5)
			error = DirAccess.rename_absolute(temporary, destination)
	if error != OK:
		DirAccess.remove_absolute(temporary)
	_lock.lock()
	_last_error = error
	if error == OK:
		_written += 1
		_published_revision = int(payload["revision"])
	else:
		_failures += 1
	_lock.unlock()
	if _qa_trace:
		print("[PreviewMediaWorkerQA] timestamp_ms=%d generation=%d revision=%d write_ms=%.3f error=%d" % [Time.get_ticks_msec(), int(payload["generation"]), int(payload["revision"]), (Time.get_ticks_usec()-started)/1000.0, error])
