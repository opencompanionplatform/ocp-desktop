extends RefCounted
## Single writer for the native auxiliary v2 latest-by-status file.
## Owner supplies immutable complete snapshots; no scene-tree access.
const MAX_BYTES := 65536
const MAX_ATTEMPTS := 3

var _path := ""
var _thread: Thread
var _mutex := Mutex.new()
var _wake := Semaphore.new()
var _pending := ""
var _pending_seq := 0
var _closing := false
var _submitted := 0
var _completed := 0
var _published := 0
var _errors := 0
var _last_error := OK
var _last_ms := 0.0
var _max_ms := 0.0
var _coalesced := 0

func start(path: String) -> bool:
	if _thread != null or path.is_empty() or not path.is_absolute_path():
		return false
	_path = path
	_thread = Thread.new()
	var error := _thread.start(_run)
	if error != OK:
		_thread = null
		return false
	return true

func submit(serialized: String, sequence: int) -> bool:
	if _thread == null or serialized.is_empty() or serialized.to_utf8_buffer().size() > MAX_BYTES:
		return false
	_mutex.lock()
	if _closing or sequence <= _submitted:
		_mutex.unlock()
		return false
	var wake := _pending.is_empty()
	if not wake:
		_coalesced += 1
	_pending = serialized
	_pending_seq = sequence
	_submitted = sequence
	_mutex.unlock()
	if wake:
		_wake.post()
	return true

func status() -> Dictionary:
	_mutex.lock()
	var result := {
		"submitted": _submitted, "completed": _completed, "published": _published,
		"errors": _errors, "last_error": _last_error, "last_ms": _last_ms,
		"max_ms": _max_ms, "coalesced": _coalesced,
	}
	_mutex.unlock()
	return result

func stop() -> void:
	if _thread == null:
		return
	_mutex.lock()
	_closing = true
	_mutex.unlock()
	_wake.post()
	_thread.wait_to_finish()
	_thread = null

func _run() -> void:
	while true:
		_wake.wait()
		_mutex.lock()
		var payload := _pending
		var sequence := _pending_seq
		_pending = ""
		var closing := _closing
		_mutex.unlock()
		if not payload.is_empty():
			var started := Time.get_ticks_usec()
			var error := FAILED
			for attempt in range(MAX_ATTEMPTS):
				error = _replace(payload)
				if error == OK:
					break
				# Do not retry an obsolete snapshot if a newer one is queued.
				_mutex.lock()
				var superseded := not _pending.is_empty()
				_mutex.unlock()
				if superseded:
					break
				if attempt + 1 < MAX_ATTEMPTS:
					OS.delay_msec(10)
			var elapsed := float(Time.get_ticks_usec() - started) / 1000.0
			_mutex.lock()
			_completed = sequence
			_last_error = error
			_last_ms = elapsed
			_max_ms = maxf(_max_ms, elapsed)
			if error == OK:
				_published = sequence
			else:
				_errors += 1
			_mutex.unlock()
		if closing:
			return

func _replace(payload: String) -> Error:
	var temporary := _path + ".runtime.tmp"
	var file := FileAccess.open(temporary, FileAccess.WRITE)
	if file == null:
		return FileAccess.get_open_error()
	file.store_string(payload)
	var error := file.get_error()
	file.close()
	if error != OK:
		return error
	# Prefer replacement without a read gap, retain existing Windows fallback.
	error = DirAccess.rename_absolute(temporary, _path)
	if error == OK:
		return OK
	if FileAccess.file_exists(_path):
		var removed := DirAccess.remove_absolute(_path)
		if removed != OK and removed != ERR_FILE_NOT_FOUND:
			return removed
	return DirAccess.rename_absolute(temporary, _path)
