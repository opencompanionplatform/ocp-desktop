extends RefCounted
## Background discovery and optional bounded command-file I/O. The owner
## retains envelope authentication, deduplication and ordered dispatch.
const COMMAND_POLL_MS := 30
const RESULT_POLL_MS := 150

var _thread: Thread
var _lock := Mutex.new()
var _stopping := false
var _commands := ""
var _results := ""
var _command_names := PackedStringArray()
var _preload_commands := false
var _max_command_bytes := 16384
var _command_packets: Array = []
const MAX_COMMAND_PACKETS := 4
var _result_names := PackedStringArray()
var _commands_ready := false
var _results_ready := false
var _scans := 0
var _max_io_ms := 0.0

func start(commands: String, results: String, preload_commands: bool = false, max_command_bytes: int = 16384) -> bool:
	if _thread != null or commands.is_empty() or results.is_empty():
		return false
	_commands = commands
	_results = results
	_preload_commands = preload_commands
	_max_command_bytes = maxi(1, max_command_bytes)
	_thread = Thread.new()
	if _thread.start(_run) != OK:
		_thread = null
		return false
	return true

func take() -> Dictionary:
	_lock.lock()
	var batch := {}
	if _preload_commands:
		if not _command_packets.is_empty():
			# At most one ordered command per owner poll, no unbounded burst.
			batch["command_packet"] = _command_packets.pop_front()
	elif _commands_ready:
		batch["commands"] = _command_names
		_commands_ready = false
	if _results_ready:
		batch["results"] = _result_names
		_results_ready = false
	_lock.unlock()
	return batch

func stop() -> void:
	if _thread == null:
		return
	_lock.lock()
	_stopping = true
	_lock.unlock()
	_thread.wait_to_finish()
	_thread = null

func status() -> Dictionary:
	_lock.lock()
	var result := {"scans": _scans, "max_io_ms": _max_io_ms}
	_lock.unlock()
	return result

func _run() -> void:
	var next_results := 0
	while true:
		_lock.lock()
		var stopping := _stopping
		var can_preload := _command_packets.is_empty()
		_lock.unlock()
		if stopping:
			return
		var now := Time.get_ticks_msec()
		var started := Time.get_ticks_usec()
		var commands := PackedStringArray()
		var packets: Array = []
		if _preload_commands:
			if can_preload:
				packets = _read_command_packets()
		else:
			commands = _scan(_commands)
		var results := PackedStringArray()
		var scan_results := now >= next_results
		if scan_results:
			results = _scan(_results)
			next_results = now + RESULT_POLL_MS
		var elapsed := float(Time.get_ticks_usec() - started) / 1000.0
		_lock.lock()
		if _preload_commands:
			_command_packets.append_array(packets)
		else:
			_command_names = commands
			_commands_ready = true
		if scan_results:
			_result_names = results
			_results_ready = true
		_scans += 2 if scan_results else 1
		_max_io_ms = maxf(_max_io_ms, elapsed)
		_lock.unlock()
		OS.delay_msec(COMMAND_POLL_MS)

func _read_command_packets() -> Array:
	var packets: Array = []
	var inspected := 0
	for name in _scan(_commands):
		if not name.ends_with(".json"):
			continue
		inspected += 1
		if inspected > MAX_COMMAND_PACKETS:
			break
		var path := _commands.path_join(name)
		var file := FileAccess.open(path, FileAccess.READ)
		if file == null:
			# A transient sharing violation must not lose the command or reorder it.
			break
		var parsed: Variant = null
		if file.get_length() <= _max_command_bytes:
			parsed = JSON.parse_string(file.get_as_text())
		file.close()
		# The previous owner protocol consumed files before dispatch. Preserve
		# that rule, but only transfer a packet once the file is removed.
		if DirAccess.remove_absolute(path) != OK:
			break
		if parsed is Dictionary:
			packets.append(parsed)
		if packets.size() >= MAX_COMMAND_PACKETS:
			break
	return packets


func _scan(path: String) -> PackedStringArray:
	var directory := DirAccess.open(path)
	if directory == null:
		return PackedStringArray()
	var names := directory.get_files()
	names.sort()
	return names
