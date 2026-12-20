extends SceneTree
## Real Win32 host + Godot HWND; isolated fixture, not the production kernel.
const Lane = preload("res://scripts/runtime_v3/services/native_movement_reliable_lane.gd")
var _path := ""
var _token := ""
var _socket: PacketPeerUDP
var _lane: RefCounted

func _initialize() -> void:
	call_deferred("_run")

func _write_status(status_name: String, hwnd: int = 0) -> bool:
	var doc := {"status":status_name,"token":_token,"physics_committed":false}
	if hwnd != 0:
		doc["godot_hwnd"] = hwnd
	var temp := _path + ".godot.tmp"
	var file := FileAccess.open(temp,FileAccess.WRITE)
	if file == null:
		return false
	file.store_string(JSON.stringify(doc))
	var err := file.get_error()
	file.close()
	return err == OK and DirAccess.rename_absolute(temp,_path) == OK

func _wait_status(expected: String) -> Dictionary:
	var deadline := Time.get_ticks_msec()+8000
	while Time.get_ticks_msec() < deadline:
		if FileAccess.file_exists(_path):
			var value: Variant = JSON.parse_string(FileAccess.get_file_as_string(_path))
			if value is Dictionary and value.get("status") == expected and value.get("token") == _token:
				return value
		await create_timer(0.05).timeout
	return {}

func _move(seq: int, feet: Vector2, status_name: String = "move-request") -> Dictionary:
	return {"status":status_name,"token":_token,"companion_id":"default","sequence":seq,"move_epoch":1,"canonical_sequence":2,"desktop_feet":[feet.x,feet.y],"normalized_anchor":[0.5,0.9],"update_kind":"drag-commit","movement_state":"airborne-falling","attachment_state":"airborne","surface_kind":"desktop_air","visibility_generation":1,"visibility_desired":true,"drag_generation":0}

func _wait_ack(count: int) -> bool:
	var deadline := Time.get_ticks_msec()+2500
	while Time.get_ticks_msec()<deadline:
		if not _lane.pump(Time.get_ticks_msec()):
			return false
		if int(_lane.status()["acked"]) >= count:
			return true
		await process_frame
	return false

func _fail(reason: String) -> void:
	push_error("[NativeReliableHWND] "+reason)
	if _lane != null:
		_lane.close()
	if _socket != null:
		_socket.close()
	quit(1)

func _run() -> void:
	_path = OS.get_environment("OCP_NATIVE_HOST_HANDOFF_PATH")
	_token = OS.get_environment("OCP_NATIVE_HOST_TOKEN")
	var port := int(OS.get_environment("OCP_NATIVE_MOVE_UDP_PORT"))
	if _path.is_empty() or _token.length()<32 or OS.get_environment("OCP_SOURCE_QA_HARNESS")!="1" or OS.get_environment("OCP_NATIVE_MOVE_RELIABLE_V1")!="1":
		_fail("invalid-qa-fixture")
		return
	var hwnd := int(DisplayServer.window_get_native_handle(DisplayServer.WINDOW_HANDLE,root.get_window_id()))
	if hwnd == 0 or not _write_status("godot-ready",hwnd):
		_fail("godot-hwnd-unavailable")
		return
	var embedded := await _wait_status("embedded")
	if embedded.get("movement_control") != "ack-v1":
		_fail("native-capability-missing")
		return
	_socket = PacketPeerUDP.new()
	if _socket.bind(0,"127.0.0.1") != OK or _socket.set_dest_address("127.0.0.1",port) != OK:
		_fail("udp-bind")
		return
	_lane = Lane.new()
	if not _lane.configure(_socket,port,_token):
		_fail("lane-configure")
		return
	var area := DisplayServer.screen_get_usable_rect()
	var a := Vector2(area.position)+Vector2(area.size)*Vector2(0.35,0.6)
	var b := Vector2(area.position)+Vector2(area.size)*Vector2(0.55,0.6)
	var c := Vector2(area.position)+Vector2(area.size)*Vector2(0.65,0.6)
	if not _lane.submit(_move(1,a),true) or not await _wait_ack(1):
		_fail("initial-move-ack")
		return
	if not _lane.submit(_move(2,b),true) or not await _wait_ack(2):
		_fail("second-move-ack")
		return
	if not _lane.submit(_move(100,c,"restore-request"),true) or not await _wait_ack(3):
		_fail("restore-ack")
		return
	# Delayed old stream must not overwrite the restored contact point.
	_socket.put_packet(JSON.stringify(_move(2,a)).to_utf8_buffer())
	await create_timer(0.15).timeout
	if not _lane.submit(_move(3,b),true) or not await _wait_ack(4):
		_fail("post-restore-move-ack")
		return
	print("[NativeReliableHWND] acked=4 restore=true post_restore=true retries=",_lane.status()["retries"])
	_lane.close()
	_socket.close()
	if not _write_status("detach-request") or (await _wait_status("detached")).is_empty():
		_fail("detach")
		return
	if not _write_status("godot-exit-ready") or (await _wait_status("host-closed")).is_empty():
		_fail("host-closed")
		return
	print("[NativeReliableHWND] embedded=true detached=true host_closed=true ok=true")
	quit(0)
