extends SceneTree
const Lane = preload("res://scripts/runtime_v3/services/native_movement_reliable_lane.gd")
const COUNT := 120

func _initialize() -> void:
	call_deferred("_run")

func _p(values: Array[float], q: float) -> float:
	values.sort()
	return values[clampi(ceili(q*values.size())-1,0,values.size()-1)]

func _run() -> void:
	var token := OS.get_environment("OCP_QA_UDP_TEST_TOKEN")
	var port := int(OS.get_environment("OCP_QA_UDP_TEST_PORT"))
	print("[ReliableCrossRuntime] start port=",port)
	var socket := PacketPeerUDP.new()
	if socket.bind(0,"127.0.0.1") != OK or socket.set_dest_address("127.0.0.1",port) != OK:
		quit(2)
		return
	var lane := Lane.new()
	if not lane.configure(socket,port,token):
		quit(2)
		return
	print("[ReliableCrossRuntime] configured=true")
	var submit_ms: Array[float] = []
	var pump_ms: Array[float] = []
	var ok := true
	for i in range(1,COUNT+1):
		var restore := i%10 == 0
		var payload := {"status":"restore-request" if restore else "move-request","token":token,"companion_id":"default","sequence":i,"move_epoch":1,"canonical_sequence":i,"desktop_feet":[100,200],"normalized_anchor":[0.5,0.9],"movement_state":"walking","attachment_state":"ground","surface_kind":"desktop_floor","visibility_generation":i,"visibility_desired":true}
		var started := Time.get_ticks_usec()
		ok = lane.submit(payload,true) and ok
		submit_ms.append((Time.get_ticks_usec()-started)/1000.0)
		var deadline := Time.get_ticks_msec()+2000
		while int(lane.status()["acked"]) < i and Time.get_ticks_msec()<deadline:
			started = Time.get_ticks_usec()
			var pumped := lane.pump(Time.get_ticks_msec())
			if i == 1 and pump_ms.size() < 4:
				print("[ReliableCrossRuntime] first-pump ",lane.status())
			pump_ms.append((Time.get_ticks_usec()-started)/1000.0)
			if not pumped:
				ok = false
				break
			await create_timer(0.001).timeout
		if int(lane.status()["acked"]) != i:
			ok = false
			break
	var result := {"controls":int(lane.status()["acked"]),"retries":int(lane.status()["retries"]),"submit_p95_ms":_p(submit_ms,0.95),"submit_p99_ms":_p(submit_ms,0.99),"pump_p95_ms":_p(pump_ms,0.95) if not pump_ms.is_empty() else -1.0,"pump_p99_ms":_p(pump_ms,0.99) if not pump_ms.is_empty() else -1.0,"native_hwnd_measured":false,"ok":ok}
	print("OCP_RELIABLE_CROSS_RUNTIME="+JSON.stringify(result))
	lane.close()
	socket.close()
	quit(0 if ok else 1)
