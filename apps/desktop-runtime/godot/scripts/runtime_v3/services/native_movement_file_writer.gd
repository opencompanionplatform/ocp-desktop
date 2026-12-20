extends RefCounted
## Experimental reliable movement file publisher. Single writer, bounded FIFO,
## immutable serialized envelopes. Publication is NOT native receiver ACK.
## Do not enable in live lifecycle until native visibility/sequence handoff
## and receiver acknowledgment contracts have been validated.
const MAX_PENDING := 64
const MAX_BYTES := 65536
const MAX_ATTEMPTS := 3

var _path := ""
var _thread: Thread
var _mutex := Mutex.new()
var _wake := Semaphore.new()
var _queue: Array[Dictionary] = []
var _closing := false
var _busy := false
var _submitted := 0
var _published := 0
var _last_id := 0
var _failed := 0
var _abandoned := 0
var _last_error := OK
var _max_pending := 0

func start(path: String) -> bool:
	if _thread != null or _closing or path.is_empty() or not path.is_absolute_path():
		return false
	_path = path
	_thread = Thread.new()
	if _thread.start(_run) != OK:
		_thread = null
		return false
	return true

func submit(serialized: String, publication_id: int) -> bool:
	if serialized.is_empty() or serialized.to_utf8_buffer().size() > MAX_BYTES:
		return false
	_mutex.lock()
	if _thread == null or _closing or _failed > 0 or publication_id <= _submitted or _queue.size() >= MAX_PENDING:
		_mutex.unlock()
		return false
	var wake := _queue.is_empty()
	_queue.append({"id":publication_id,"document":serialized})
	_submitted = publication_id
	_max_pending = maxi(_max_pending,_queue.size())
	_mutex.unlock()
	if wake:
		_wake.post()
	return true

func status() -> Dictionary:
	_mutex.lock()
	var result := {"submitted_id":_submitted,"published":_published,"last_published_id":_last_id,"pending":_queue.size(),"in_flight":_busy,"failures":_failed,"abandoned":_abandoned,"last_error":_last_error,"peak_pending":_max_pending}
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
		while true:
			_mutex.lock()
			if _queue.is_empty():
				_busy = false
				var closing := _closing
				_mutex.unlock()
				if closing:
					return
				break
			var job: Dictionary = _queue.pop_front()
			_busy = true
			_mutex.unlock()
			var error := FAILED
			for attempt in range(MAX_ATTEMPTS):
				error = _write_document(job["document"])
				if error == OK:
					break
				if attempt + 1 < MAX_ATTEMPTS:
					OS.delay_msec(5)
			_mutex.lock()
			_busy = false
			_last_error = error
			if error == OK:
				_published += 1
				_last_id = int(job["id"])
			else:
				_failed += 1
				_abandoned += _queue.size()
				_queue.clear()
				_closing = true
				_mutex.unlock()
				return
			_mutex.unlock()

func _write_document(document: String) -> Error:
	var temporary := _path + ".runtime.tmp"
	var file := FileAccess.open(temporary, FileAccess.WRITE)
	if file == null:
		return FileAccess.get_open_error()
	file.store_string(document)
	file.flush()
	var error := file.get_error()
	file.close()
	if error == OK:
		# Never delete the last valid checkpoint if replacement fails.
		error = DirAccess.rename_absolute(temporary,_path)
	if error != OK:
		DirAccess.remove_absolute(temporary)
	return error
