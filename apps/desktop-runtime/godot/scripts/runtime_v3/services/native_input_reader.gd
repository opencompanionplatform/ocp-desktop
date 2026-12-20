extends RefCounted
## Native input transport: a single data-only reader. The owner still validates
## tokens and dispatches all lifecycle, input and physics events on its thread.
const MAX_BYTES := 65536
const MAX_EVENTS := 128
const EVENT_POLL_MS := 15
const HANDOFF_POLL_MS := 30

var _thread: Thread
var _lock := Mutex.new()
var _stopping := false
var _handoff_path := ""
var _event_path := ""
var _token := ""
var _handoff: Dictionary = {}
var _events: Array[Dictionary] = []
var _last_event_sequence := -1
var _last_event_text := ""
var _read_count := 0
var _max_io_ms := 0.0
var _backpressure := 0

func start(handoff_path: String, event_path: String, token: String) -> bool:
	if _thread != null or handoff_path.is_empty() or token.is_empty():
		return false
	_handoff_path = handoff_path
	_event_path = event_path
	_token = token
	_thread = Thread.new()
	if _thread.start(_run) != OK:
		_thread = null
		return false
	return true

func take() -> Dictionary:
	_lock.lock()
	var batch := {"handoff": _handoff, "events": [], "backpressure": _backpressure}
	if not _handoff.is_empty():
		batch["events"] = _events
		_events = []
	_lock.unlock()
	return batch

func status() -> Dictionary:
	_lock.lock()
	var result := {"reads": _read_count, "max_io_ms": _max_io_ms, "backpressure": _backpressure, "queued": _events.size()}
	_lock.unlock()
	return result

func stop() -> void:
	if _thread == null:
		return
	_lock.lock()
	_stopping = true
	_lock.unlock()
	_thread.wait_to_finish()
	_thread = null

func _run() -> void:
	var next_handoff := 0
	while true:
		_lock.lock()
		var stopping := _stopping
		var full := _events.size() >= MAX_EVENTS
		_lock.unlock()
		if stopping:
			return
		var now := Time.get_ticks_msec()
		var started := Time.get_ticks_usec()
		var handoff: Dictionary = {}
		var event: Dictionary = {}
		var reads := 0
		var read_handoff := now >= next_handoff
		if read_handoff:
			handoff = _read(_handoff_path)
			next_handoff = now + HANDOFF_POLL_MS
			reads += 1
		if not full and not _event_path.is_empty():
			event = _read(_event_path)
			reads += 1
		var elapsed := float(Time.get_ticks_usec() - started) / 1000.0
		_lock.lock()
		if read_handoff:
			_handoff = handoff
		if not event.is_empty():
			var sequence := int(event.get("sequence", -1))
			# Native currently provides a latest-value file, not a journal.
			# Preserve every observed distinct event in arrival order.
			var identity := JSON.stringify(event)
			if (sequence >= 0 and sequence != _last_event_sequence) or (sequence < 0 and identity != _last_event_text):
				_events.append(event)
				_last_event_sequence = sequence
				_last_event_text = identity
		if full:
			_backpressure += 1
		_read_count += reads
		_max_io_ms = maxf(_max_io_ms, elapsed)
		_lock.unlock()
		OS.delay_msec(EVENT_POLL_MS)

func _read(path: String) -> Dictionary:
	var file := FileAccess.open(path, FileAccess.READ)
	if file == null:
		return {}
	if file.get_length() > MAX_BYTES:
		file.close()
		return {}
	var parsed: Variant = JSON.parse_string(file.get_as_text())
	file.close()
	if parsed is Dictionary and str(parsed.get("token", "")) == _token:
		return parsed
	return {}
