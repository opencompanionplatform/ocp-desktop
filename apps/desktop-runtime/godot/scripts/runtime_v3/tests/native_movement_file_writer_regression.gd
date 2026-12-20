extends SceneTree
const Writer = preload("res://scripts/runtime_v3/services/native_movement_file_writer.gd")
const SAMPLES := 120

class RecordingWriter extends Writer:
	var recorded: Array[int] = []
	func _write_document(document: String) -> Error:
		var result := super._write_document(document)
		if result == OK:
			var payload: Dictionary = JSON.parse_string(document)
			recorded.append(int(payload["sequence"]))
		return result

class HeldWriter extends Writer:
	var gate := Semaphore.new()
	func _write_document(document: String) -> Error:
		gate.wait()
		return super._write_document(document)

class FailingWriter extends Writer:
	func _write_document(_document: String) -> Error:
		return ERR_CANT_CREATE

func _initialize() -> void:
	call_deferred("_run")

func _percentile(values: Array[float], q: float) -> float:
	var sorted := values.duplicate()
	sorted.sort()
	return sorted[clampi(ceili(q * sorted.size())-1,0,sorted.size()-1)]

func _document(sequence: int) -> Dictionary:
	return {"status":"move-request","token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","companion_id":"default","sequence":sequence,"move_epoch":1,"desktop_feet":[100.0+sequence,200.0],"normalized_anchor":[0.5,0.9],"update_kind":"drag-commit","movement_state":"walking","attachment_state":"ground","surface_kind":"desktop_floor","physics_committed":false}

func _run() -> void:
	var path := ProjectSettings.globalize_path("user://move-writer-%d-%d.json" % [OS.get_process_id(),Time.get_ticks_usec()])
	var writer := RecordingWriter.new()
	if not writer.start(path):
		quit(2)
		return
	var samples: Array[float] = []
	var accepted := true
	var last := 0
	for i in range(1,SAMPLES+1):
		# Backpressure wait is test-only and excluded from the owner submit
		# sample; it models a paced producer, not live frame performance.
		while int(writer.status()["pending"]) >= Writer.MAX_PENDING:
			if int(writer.status()["failures"]) > 0:
				break
			await create_timer(0.002).timeout
		var start := Time.get_ticks_usec()
		var queued := writer.submit(JSON.stringify(_document(i)),i)
		var elapsed := (Time.get_ticks_usec()-start)/1000.0
		accepted = accepted and queued
		if not queued:
			break
		samples.append(elapsed)
		last = i
	var duplicate_rejected := not writer.submit(JSON.stringify(_document(last)),last)
	writer.stop()
	var state := writer.status()
	var ordered := writer.recorded.size() == SAMPLES
	for i in range(writer.recorded.size()):
		ordered = ordered and writer.recorded[i] == i+1
	var final: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	var final_ok := final is Dictionary and int(final.get("sequence",-1)) == SAMPLES
	var drained: bool = int(state["published"]) == SAMPLES and int(state["pending"]) == 0 and not state["in_flight"] and int(state["failures"]) == 0
	var stopped_reject := not writer.submit(JSON.stringify(_document(SAMPLES+1)),SAMPLES+1)
	DirAccess.remove_absolute(path)

	# Force queue pressure deterministically; no publication ID may be lost
	# silently or accepted beyond capacity. The held worker is always released.
	var held := HeldWriter.new()
	var held_ok := held.start(path)
	if held_ok:
		held_ok = held.submit(JSON.stringify(_document(1)),1)
		var deadline := Time.get_ticks_msec()+2000
		while not held.status()["in_flight"] and Time.get_ticks_msec()<deadline:
			await create_timer(0.002).timeout
		held_ok = held_ok and held.status()["in_flight"]
		for i in range(2,Writer.MAX_PENDING+2):
			held_ok = held.submit(JSON.stringify(_document(i)),i) and held_ok
		held_ok = held_ok and not held.submit(JSON.stringify(_document(Writer.MAX_PENDING+2)),Writer.MAX_PENDING+2)
		held_ok = held_ok and int(held.status()["pending"]) == Writer.MAX_PENDING
		for i in range(Writer.MAX_PENDING+2):
			held.gate.post()
		held.stop()
		held_ok = held_ok and int(held.status()["published"]) == Writer.MAX_PENDING+1
	DirAccess.remove_absolute(path)

	var failed := FailingWriter.new()
	var fail_closed := failed.start(path)
	if fail_closed:
		fail_closed = failed.submit(JSON.stringify(_document(1)),1)
		failed.stop()
		fail_closed = fail_closed and int(failed.status()["failures"]) == 1 and int(failed.status()["published"]) == 0 and not failed.submit(JSON.stringify(_document(2)),2)
	var ok: bool = accepted and ordered and final_ok and drained and duplicate_rejected and stopped_reject and held_ok and fail_closed
	var result := {"samples":samples.size(),"submit_p95_ms":_percentile(samples,0.95) if not samples.is_empty() else -1.0,"submit_p99_ms":_percentile(samples,0.99) if not samples.is_empty() else -1.0,"ordered":ordered,"final":final_ok,"drained":drained,"duplicate_rejected":duplicate_rejected,"bounded":held_ok,"failure_closed":fail_closed,"native_receiver_ack_tested":false,"live_enabled":false,"verified":ok}
	print("OCP_MOVE_WRITER_PROBE="+JSON.stringify(result))
	quit(0 if ok else 1)
