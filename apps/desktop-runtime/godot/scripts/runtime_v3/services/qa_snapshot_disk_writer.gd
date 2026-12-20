extends RefCounted
## Bounded, two-stage snapshot pipeline. GDScript serializes detached owner
## projections on its worker. Only the owner calls GDExtension, passing the
## immutable serialized payload to a pure Rust disk worker. No worker creates
## heartbeat authority or accesses Runtime nodes.
const MAX_QA_SNAPSHOT_BYTES := 4 * 1024 * 1024

var _thread: Thread
var _lock := Mutex.new()
var _wake := Semaphore.new()
var _native_writer: Object
var _active := false
var _stop_requested := false
var _pending: Variant = ""
var _has_pending := false
var _ready := ""
var _serialization_error: int = OK
var _submit_error: int = OK
var _coalesced := 0


func start(directory: String) -> bool:
	if _active or directory.is_empty() or not ClassDB.class_exists("OcpSnapshotFilePublisher"):
		return false
	_native_writer = ClassDB.instantiate("OcpSnapshotFilePublisher")
	if not is_instance_valid(_native_writer) or not bool(_native_writer.call("start_worker", directory)):
		_native_writer = null
		return false
	_stop_requested = false
	_pending = ""
	_has_pending = false
	_ready = ""
	_serialization_error = OK
	_submit_error = OK
	_coalesced = 0
	_thread = Thread.new()
	var error := _thread.start(Callable(self, "_worker"))
	if error != OK:
		_thread = null
		_serialization_error = error
		_native_writer.call("stop_worker")
		_native_writer = null
		return false
	_active = true
	return true


func submit(payload: String) -> bool:
	if payload.is_empty() or payload.to_utf8_buffer().size() > MAX_QA_SNAPSHOT_BYTES:
		return false
	return _submit_owned(payload)


func submit_projection(projection: Dictionary) -> bool:
	if projection.is_empty():
		return false
	return _submit_owned(projection.duplicate(true))


func _submit_owned(payload: Variant) -> bool:
	if not _active:
		return false
	_lock.lock()
	if _stop_requested:
		_lock.unlock()
		return false
	var must_wake := not _has_pending
	if _has_pending:
		_coalesced += 1
	_pending = payload
	_has_pending = true
	_lock.unlock()
	if must_wake:
		_wake.post()
	return true


## Owner thread only. No filesystem operations or waiting for worker completion.
func pump() -> void:
	if not _active:
		return
	_lock.lock()
	var ready := _ready
	_ready = ""
	_lock.unlock()
	if not ready.is_empty():
		_submit_error = OK if bool(_native_writer.call("submit", ready)) else ERR_CANT_CREATE


func stop() -> void:
	if not _active:
		return
	_lock.lock()
	_stop_requested = true
	_lock.unlock()
	_wake.post()
	_thread.wait_to_finish()
	_thread = null
	# Drain the final serialized generation before joining the sole disk writer.
	pump()
	_native_writer.call("stop_worker")
	_active = false


func status() -> Dictionary:
	_lock.lock()
	var serialization_error := _serialization_error
	var coalesced := _coalesced
	_lock.unlock()
	var value: Dictionary = _native_writer.call("worker_status") if is_instance_valid(_native_writer) else {}
	var error := serialization_error if serialization_error != OK else _submit_error
	if error != OK:
		value["last_error"] = error
	value["coalesced"] = int(value.get("coalesced", 0)) + coalesced
	return value


func _worker() -> void:
	while true:
		_wake.wait()
		_lock.lock()
		var pending: Variant = _pending
		var has_pending := _has_pending
		_has_pending = false
		_pending = ""
		var should_stop := _stop_requested
		_lock.unlock()
		if has_pending:
			var serialized: String = JSON.stringify(pending) if pending is Dictionary else str(pending)
			var valid := not serialized.is_empty() and serialized.to_utf8_buffer().size() <= MAX_QA_SNAPSHOT_BYTES
			_lock.lock()
			if valid:
				if not _ready.is_empty():
					_coalesced += 1
				_ready = serialized
				_serialization_error = OK
			else:
				# Never send a stale ready generation after rejecting a newer one.
				_ready = ""
				_serialization_error = ERR_INVALID_DATA
			_lock.unlock()
		if should_stop:
			return


## Owner-only legacy/terminal publication, after the active writer has joined.
static func publish_state(directory: String, payload: String, attempts: int = 1) -> Error:
	if payload.is_empty() or payload.to_utf8_buffer().size() > MAX_QA_SNAPSHOT_BYTES:
		return ERR_INVALID_DATA
	if not ClassDB.class_exists("OcpSnapshotFilePublisher"):
		return ERR_UNAVAILABLE
	var publisher: Object = ClassDB.instantiate("OcpSnapshotFilePublisher")
	if not is_instance_valid(publisher):
		return ERR_UNAVAILABLE
	var os_error := int(publisher.call("publish_sync", directory, payload, attempts))
	if os_error == 0:
		return OK
	if OS.get_environment("OCP_QA_BRIDGE_TRACE") == "1":
		print("[DesktopShellSnapshotQA] native-publish-failed os_error=%d" % os_error)
	return ERR_CANT_CREATE
