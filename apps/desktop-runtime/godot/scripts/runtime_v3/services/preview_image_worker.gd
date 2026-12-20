extends RefCounted
const PreviewCompositor = preload("res://scripts/runtime_v3/services/preview_image_compositor.gd")
# One in-flight detached job, one result. No unbounded backlog.
var _thread: Thread
var _lock := Mutex.new()
var _wake := Semaphore.new()
var _job: Dictionary = {}
var _result: Dictionary = {}
var _busy := false
var _stopping := false

func start() -> bool:
	if _thread != null:
		return false
	_stopping = false
	_thread = Thread.new()
	if _thread.start(Callable(self, "_worker")) != OK:
		_thread = null
		return false
	return true

func busy() -> bool:
	_lock.lock()
	var value := _busy
	_lock.unlock()
	return value

func submit(job: Dictionary) -> bool:
	if job.is_empty():
		return false
	_lock.lock()
	if _thread == null or _stopping or _busy:
		_lock.unlock()
		return false
	_busy = true
	_job = job
	_lock.unlock()
	_wake.post()
	return true

func take() -> Dictionary:
	_lock.lock()
	var value := _result
	_result = {}
	if not value.is_empty():
		_busy = false
	_lock.unlock()
	return value

func stop() -> void:
	if _thread == null:
		return
	_lock.lock()
	_stopping = true
	_job = {}
	_result = {}
	_lock.unlock()
	_wake.post()
	_thread.wait_to_finish()
	_thread = null
	_busy = false

func _worker() -> void:
	while true:
		_wake.wait()
		_lock.lock()
		var stopping := _stopping
		var job := _job
		_job = {}
		_lock.unlock()
		if stopping:
			return
		if job.is_empty():
			continue
		var started := Time.get_ticks_usec()
		var output := PreviewCompositor.render(job)
		var result := {"token": job["token"], "generation": job["generation"], "animation": job["animation"], "frame_index": job["frame_index"], "mode": job["mode"], "encoded": output.get("encoded", job["fallback_encoded"]), "width": output.get("width", job["fallback_width"]), "height": output.get("height", job["fallback_height"]), "worker_ms": (Time.get_ticks_usec() - started) / 1000.0, "render_ok": not output.is_empty(), "decode_ms": output.get("decode_ms", 0.0), "composite_ms": output.get("composite_ms", 0.0), "encode_ms": output.get("encode_ms", 0.0)}
		_lock.lock()
		if not _stopping:
			_result = result
		_lock.unlock()
