extends SceneTree
const Lane = preload("res://scripts/runtime_v3/services/native_movement_reliable_lane.gd")
const TOKEN := "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

func _initialize() -> void:
	call_deferred("_run")

func _payload(seq: int, status_name: String = "move-request") -> Dictionary:
	return {"status":status_name,"token":TOKEN,"companion_id":"default","sequence":seq,"move_epoch":1,"desktop_feet":[100,200],"normalized_anchor":[0.5,0.9],"movement_state":"walking","attachment_state":"ground","surface_kind":"desktop_floor","visibility_generation":1,"visibility_desired":true}

func _receive(socket: PacketPeerUDP) -> Dictionary:
	var deadline := Time.get_ticks_msec()+500
	while socket.get_available_packet_count() == 0 and Time.get_ticks_msec()<deadline:
		await create_timer(0.001).timeout
	if socket.get_available_packet_count() == 0:
		return {}
	var parsed: Variant = JSON.parse_string(socket.get_packet().get_string_from_utf8())
	return parsed if parsed is Dictionary else {}

func _ack(server: PacketPeerUDP, client: PacketPeerUDP, id: int, seq: int, token: String = TOKEN) -> void:
	server.set_dest_address("127.0.0.1",client.get_local_port())
	server.put_packet(JSON.stringify({"status":"move-control-ack","token":token,"companion_id":"default","reliable_id":id,"move_epoch":1,"sequence":seq}).to_utf8_buffer())

func _run() -> void:
	var server := PacketPeerUDP.new()
	var client := PacketPeerUDP.new()
	var spoof := PacketPeerUDP.new()
	if server.bind(0,"127.0.0.1") != OK or client.bind(0,"127.0.0.1") != OK or spoof.bind(0,"127.0.0.1") != OK:
		quit(2)
		return
	client.set_dest_address("127.0.0.1",server.get_local_port())
	var lane := Lane.new()
	if not lane.configure(client,server.get_local_port(),TOKEN):
		quit(2)
		return
	var enqueue := lane.submit(_payload(10),true)
	enqueue = lane.submit(_payload(11),false) and enqueue
	enqueue = lane.submit(_payload(12,"restore-request"),true) and enqueue
	enqueue = lane.submit(_payload(13),false) and enqueue
	lane.pump(100)
	var first := await _receive(server)
	var first_ok := int(first.get("reliable_id",0)) == 1 and int(first.get("sequence",0)) == 10 and server.get_available_packet_count() == 0
	_ack(spoof,client,1,10)
	_ack(server,client,1,10,"wrong-token")
	await create_timer(0.01).timeout
	lane.pump(110)
	var auth_ok := int(lane.status()["acked"]) == 0 and int(lane.status()["rejected_acks"]) == 2
	# Drop the first real ACK. Sender resends the identical publication.
	lane.pump(160)
	var retry := await _receive(server)
	var retry_ok := retry == first and int(lane.status()["retries"]) == 1
	_ack(server,client,1,10)
	await create_timer(0.01).timeout
	lane.pump(170)
	var second := await _receive(server)
	var order_ok: bool = int(second.get("reliable_id",0)) == 2 and int(second.get("sequence",0)) == 12 and second.get("status") == "restore-request"
	_ack(server,client,1,10)
	_ack(server,client,1,999) # authenticated but wrong sequence is NOT a duplicate
	_ack(server,client,2,12)
	_ack(server,client,2,12) # valid duplicate when queue is now empty
	await create_timer(0.01).timeout
	lane.pump(180)
	var duplicates_ok: bool = int(lane.status()["duplicate_acks"]) == 2 and int(lane.status()["rejected_acks"]) == 3 and int(lane.status()["max_ack_ms"]) == 70
	print("[NativeReliableAckClassification] duplicate=%s rejected=%s max_ms=%s ok=%s" % [lane.status()["duplicate_acks"],lane.status()["rejected_acks"],lane.status()["max_ack_ms"],duplicates_ok])
	var last := await _receive(server)
	var stream_ok := not last.has("reliable_id") and int(last.get("sequence",0)) == 13 and int(lane.status()["acked"]) == 2 and int(lane.status()["pending"]) == 0
	lane.submit(_payload(14),true)
	lane.pump(190)
	var timeout_ok: bool = not lane.pump(190+Lane.TIMEOUT_MS) and lane.status()["error"] == "critical-ack-timeout" and not lane.submit(_payload(15),false)
	lane.close()
	var closed_ok := not lane.submit(_payload(15),true)
	var bounded := Lane.new()
	var bounded_ok := bounded.configure(client,server.get_local_port(),TOKEN)
	for i in range(Lane.MAX_PENDING):
		bounded_ok = bounded.submit(_payload(i+1),true) and bounded_ok
	bounded_ok = bounded_ok and not bounded.submit(_payload(100),true) and bounded.status()["error"] == "critical-queue-full"
	bounded.close()
	client.close()
	server.close()
	spoof.close()
	var ok: bool = enqueue and first_ok and auth_ok and retry_ok and order_ok and stream_ok and timeout_ok and closed_ok and bounded_ok and duplicates_ok
	print("[NativeReliableLane] enqueue=%s first=%s authenticated_ack=%s retry=%s restore_order=%s latest_stream=%s timeout=%s closed=%s bounded=%s ok=%s" % [enqueue,first_ok,auth_ok,retry_ok,order_ok,stream_ok,timeout_ok,closed_ok,bounded_ok,ok])
	quit(0 if ok else 1)
