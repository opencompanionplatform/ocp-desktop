extends SceneTree
const NativeReader = preload("res://scripts/runtime_v3/services/native_input_reader.gd")
const InboxScanner = preload("res://scripts/runtime_v3/services/desktop_inbox_scanner.gd")
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Lifecycle = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")

func _initialize() -> void:
	call_deferred("_run")

func _write(path: String, data: Dictionary) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	file.store_string(JSON.stringify(data))
	file.close()

func _until(check: Callable) -> bool:
	var deadline := Time.get_ticks_msec() + 4000
	while Time.get_ticks_msec() < deadline:
		if check.call():
			return true
		await create_timer(0.02).timeout
	return false

func _run() -> void:
	var folder := ProjectSettings.globalize_path("user://async-input-smoke-%d" % Time.get_ticks_usec())
	DirAccess.make_dir_recursive_absolute(folder)
	var handoff := folder.path_join("handoff.json")
	var event := folder.path_join("event.json")
	var token := "fixture-only"
	_write(handoff, {"token": token, "status": "embedded"})
	var reader := NativeReader.new()
	var started := reader.start(handoff, event, token)
	var handoff_ok := await _until(func() -> bool:
		return reader.take().get("handoff", {}).get("status") == "embedded")
	_write(event, {"token":token, "sequence":1, "status":"drag-begin"})
	var q1 := await _until(func() -> bool: return int(reader.status()["queued"]) == 1)
	_write(event, {"token":token, "sequence":2, "status":"drag-probe", "desktop_feet_x":300, "desktop_feet_y":70})
	var q2 := await _until(func() -> bool: return int(reader.status()["queued"]) == 2)
	_write(event, {"token":token, "sequence":3, "status":"hover-leave"})
	var q3 := await _until(func() -> bool: return int(reader.status()["queued"]) == 3)
	await create_timer(0.12).timeout
	var batch := reader.take()
	var events: Array = batch.get("events", [])
	var order_ok := q1 and q2 and q3 and events.size() == 3
	if order_ok:
		order_ok = int(events[0]["sequence"]) == 1 and int(events[1]["sequence"]) == 2 and int(events[2]["sequence"]) == 3
	# Actual owner dispatch of the queued events, not worker-side scene access.
	var holder := Node.new()
	root.add_child(holder)
	var bus := Bus.new()
	var lifecycle := Lifecycle.new()
	holder.add_child(bus)
	holder.add_child(lifecycle)
	lifecycle.set_process(false)
	lifecycle.event_bus = bus
	lifecycle.host_token = token
	var topics: Array[StringName] = []
	bus.event_published.connect(func(topic: StringName, _payload: Dictionary) -> void: topics.append(topic))
	lifecycle.native_input_reader = reader
	lifecycle.native_input_batch = batch
	lifecycle._process_native_event()
	var dispatch_ok := lifecycle.native_dragging and topics == [&"character.drag_started", &"character.drag_probe", &"character.hover_exited"]
	_write(event, {"token":"wrong", "sequence":4,"status":"drag-end"})
	await create_timer(0.12).timeout
	var auth_ok: bool = reader.take().get("events", []).is_empty()
	_write(handoff, {"token":"wrong","status":"host-closed"})
	var invalid_ok := await _until(func() -> bool: return reader.take().get("handoff", {}).is_empty())
	_write(event, {"token":token,"sequence":5,"status":"hover-enter"})
	var buffered_ok := await _until(func() -> bool: return int(reader.status()["queued"]) == 1)
	var withheld_ok: bool = reader.take().get("events", []).is_empty()
	_write(handoff, {"token":token,"status":"embedded"})
	var restored_events: Array = []
	var restore_ok := await _until(func() -> bool:
		var pending := reader.take()
		restored_events.append_array(pending.get("events", []))
		return restored_events.size() == 1)
	restore_ok = restore_ok and int(restored_events[0].get("sequence", -1)) == 5
	lifecycle._stop_native_input_reader()
	var stopped := int(reader.status()["backpressure"]) == 0
	holder.free()

	var commands := folder.path_join("commands")
	var results := folder.path_join("results")
	DirAccess.make_dir_recursive_absolute(commands)
	DirAccess.make_dir_recursive_absolute(results)
	_write(commands.path_join("002.json"), {})
	_write(commands.path_join("001.json"), {})
	_write(results.path_join("result.json"), {})
	var scanner := InboxScanner.new()
	var scan_started := scanner.start(commands, results)
	var observed := {}
	var discovered := await _until(func() -> bool:
		observed.merge(scanner.take(), true)
		return observed.has("commands") and observed.has("results"))
	var discovery_ok: bool = discovered and observed.get("commands", PackedStringArray()) == PackedStringArray(["001.json","002.json"]) and observed.get("results", PackedStringArray()) == PackedStringArray(["result.json"])
	DirAccess.remove_absolute(commands.path_join("001.json"))
	DirAccess.remove_absolute(commands.path_join("002.json"))
	DirAccess.remove_absolute(results.path_join("result.json"))
	var emptied := await _until(func() -> bool:
		observed.merge(scanner.take(), true)
		return observed["commands"].is_empty() and observed["results"].is_empty())
	scanner.stop()
	var scan_ok: bool = scan_started and discovery_ok and emptied and int(scanner.status()["scans"]) > 0
	# Real asynchronous command I/O, owner-side token/dedup/order and size guard.
	for index in range(6):
		_write(commands.path_join("%03d.json" % index), {"id":"id-%d" % index, "token":token if index != 2 else "wrong", "command":{"type":"shell.preview-owner","owner":"none","generation":index+1}})
	var oversized := FileAccess.open(commands.path_join("006.json"), FileAccess.WRITE)
	oversized.store_string("x".repeat(20000))
	oversized.close()
	_write(commands.path_join("007.json"), {"id":"id-5","token":token,"command":{"type":"shell.preview-owner","owner":"none","generation":99}})
	var packet_scanner := InboxScanner.new()
	var packet_started := packet_scanner.start(commands, results, true, 16384)
	var adapter := Adapter.new()
	root.add_child(adapter)
	adapter.token = token
	var packet_ids: Array = []
	var valid_ids: Array = []
	var packet_deadline := Time.get_ticks_msec() + 4000
	while Time.get_ticks_msec() < packet_deadline and packet_ids.size() < 7:
		var packet: Variant = packet_scanner.take().get("command_packet", null)
		if packet is Dictionary:
			packet_ids.append(packet.get("id"))
			var validated := adapter._validate_command_envelope(packet)
			if not validated.is_empty():
				valid_ids.append(validated.get("id"))
		await create_timer(0.02).timeout
	packet_scanner.stop()
	var packet_ok := packet_started and packet_ids == ["id-0","id-1","id-2","id-3","id-4","id-5","id-5"] and valid_ids == ["id-0","id-1","id-3","id-4","id-5"] and DirAccess.get_files_at(commands).is_empty()
	print("[DesktopInboxPacketRegression] ordered_auth_dedup_size=%s" % packet_ok)
	adapter.free()
	for path in [handoff,event,commands,results,folder]:
		DirAccess.remove_absolute(path)
	var ok: bool = started and handoff_ok and order_ok and dispatch_ok and auth_ok and invalid_ok and buffered_ok and withheld_ok and restore_ok and stopped and scan_ok and packet_ok
	print("[AsyncNativeInputInbox] handoff=", handoff_ok," order=", order_ok," dispatch=",dispatch_ok," token=",auth_ok," invalid_handoff=",invalid_ok," buffered=",buffered_ok and withheld_ok and restore_ok," stop=",stopped," inbox=",scan_ok," ok=",ok)
	quit(0 if ok else 1)
