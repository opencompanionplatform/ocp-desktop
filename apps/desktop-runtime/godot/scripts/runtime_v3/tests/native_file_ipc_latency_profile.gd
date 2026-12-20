extends SceneTree
## Safe QA-only file IPC microbenchmark. No Native Host/Physics or GUI is started.
## Reproduces the on-disk remove + rename strategy for motion messages.
## Real Runtime cost may differ: this only isolates filesystem timing.

const ITERATIONS := 360

func _initialize() -> void:
	call_deferred("_run")


func _percentile(samples: PackedFloat64Array, p: float) -> float:
	var copy := samples.duplicate()
	copy.sort()
	if copy.is_empty():
		return 0.0
	return copy[clampi(int(ceil(float(copy.size() - 1) * p)), 0, copy.size() - 1)]


func _run() -> void:
	var base := ProjectSettings.globalize_path("user://ocp-ipc-io-bench")
	DirAccess.make_dir_recursive_absolute(base)
	var target := base.path_join("native-move-command.json")
	var tmp := target + ".runtime.tmp"
	var results := PackedFloat64Array()
	var encodes := PackedFloat64Array()
	var opens := PackedFloat64Array()
	var writes := PackedFloat64Array()
	var closes := PackedFloat64Array()
	var removes := PackedFloat64Array()
	var renames := PackedFloat64Array()
	var fail := 0
	var max_error := ""
	for index in range(ITERATIONS):
		var payload := {
			"status": "move-request",
			"token": "qa-synthetic-no-secrets",
			"companion_id": "default",
			"sequence": index + 1,
			"desktop_feet": [640.0 + float(index) * 0.25, 752.0],
			"normalized_anchor": [0.5, 0.85],
			"movement_state": "walking",
			"attachment_state": "grounded",
			"surface_kind": "floor",
			"physics_committed": false,
		}
		var encoded_at := Time.get_ticks_usec()
		var data := JSON.stringify(payload)
		encodes.append(float(Time.get_ticks_usec() - encoded_at) / 1000.0)
		var started := Time.get_ticks_usec()
		var file := FileAccess.open(tmp, FileAccess.WRITE)
		var at_open := Time.get_ticks_usec()
		opens.append(float(at_open - started) / 1000.0)
		if file == null:
			fail += 1
			max_error = "open-error:%d" % FileAccess.get_open_error()
			continue
		file.store_string(data)
		var at_write := Time.get_ticks_usec()
		writes.append(float(at_write - at_open) / 1000.0)
		file.close()
		var at_close := Time.get_ticks_usec()
		closes.append(float(at_close - at_write) / 1000.0)
		DirAccess.remove_absolute(target)
		var at_remove := Time.get_ticks_usec()
		removes.append(float(at_remove - at_close) / 1000.0)
		var rename_error := DirAccess.rename_absolute(tmp, target)
		var at_rename := Time.get_ticks_usec()
		renames.append(float(at_rename - at_remove) / 1000.0)
		var elapsed := float(Time.get_ticks_usec() - started) / 1000.0
		results.append(elapsed)
		if rename_error != OK:
			fail += 1
			max_error = "rename-error:%d" % rename_error
		# Similar cadence to 60Hz physics, allowing endpoint security to
		# inspect successive file events between writes.
		OS.delay_msec(16)
	DirAccess.remove_absolute(tmp)
	DirAccess.remove_absolute(target)
	DirAccess.remove_absolute(base)
	# Control: a loopback-only UDP datagram with identical JSON payload.
	# Measures transport send cost, not a fully integrated Native Host.
	var udp_receiver := PacketPeerUDP.new()
	var udp_fail := 0
	var udp_samples := PackedFloat64Array()
	var bind_error := udp_receiver.bind(0, "127.0.0.1")
	if bind_error == OK:
		var udp_sender := PacketPeerUDP.new()
		udp_sender.set_dest_address("127.0.0.1", udp_receiver.get_local_port())
		for index in range(ITERATIONS):
			var udp_payload := {
				"status": "move-request",
				"token": "qa-synthetic-no-secrets",
				"companion_id": "default",
				"sequence": index + 1,
				"desktop_feet": [640.0 + float(index) * 0.25, 752.0],
				"normalized_anchor": [0.5, 0.85],
				"movement_state": "walking",
				"attachment_state": "grounded",
				"surface_kind": "floor",
				"physics_committed": false,
			}
			var bytes := JSON.stringify(udp_payload).to_utf8_buffer()
			var udp_at := Time.get_ticks_usec()
			if udp_sender.put_packet(bytes) != OK:
				udp_fail += 1
			udp_samples.append(float(Time.get_ticks_usec() - udp_at) / 1000.0)
			while udp_receiver.get_available_packet_count() > 0:
				udp_receiver.get_packet()
			OS.delay_msec(16)
		udp_sender.close()
		udp_receiver.close()
	else:
		udp_fail += 1
	var maximum := 0.0
	for value in results:
		maximum = maxf(maximum, value)
	var ok := fail == 0 and results.size() == ITERATIONS and udp_fail == 0 and udp_samples.size() == ITERATIONS
	print("OCP_IPC_BENCH=", JSON.stringify({
		"writes": results.size(),
		"failures": fail,
		"error": max_error,
		"write_p50_ms": snappedf(_percentile(results, 0.5), 0.001),
		"write_p95_ms": snappedf(_percentile(results, 0.95), 0.001),
		"write_max_ms": snappedf(maximum, 0.001),
		"json_p95_ms": snappedf(_percentile(encodes, 0.95), 0.001),
		"open_p95_ms": snappedf(_percentile(opens, 0.95), 0.001),
		"write_p95_component_ms": snappedf(_percentile(writes, 0.95), 0.001),
		"close_p95_ms": snappedf(_percentile(closes, 0.95), 0.001),
		"remove_p95_ms": snappedf(_percentile(removes, 0.95), 0.001),
		"rename_p95_ms": snappedf(_percentile(renames, 0.95), 0.001),
		"cadence_ms": 16,
		"udp_sent": udp_samples.size(),
		"udp_failures": udp_fail,
		"udp_send_p50_ms": snappedf(_percentile(udp_samples, 0.5), 0.001),
		"udp_send_p95_ms": snappedf(_percentile(udp_samples, 0.95), 0.001),
		"ok": ok,
	}))
	quit(0 if ok else 1)
