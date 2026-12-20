extends RefCounted
## Source QA opt-in only. Stop-and-wait for critical moves; continuous motion
## is latest-state while a control is outstanding. ACK means the native
## receiver handled the command (placed or superseded by newer authority),
## not a kernel physics ACK. No file fallback on timeout.
const MAX_PENDING := 64
const MAX_PACKET_BYTES := 4096
const RETRY_MS := 50
const TIMEOUT_MS := 1500

var _socket: PacketPeerUDP
var _port := 0
var _token := ""
var _queue: Array[Dictionary] = []
var _latest := PackedByteArray()
var _next_id := 1
var _sent_id := 0
var _sent_at := 0
var _first_sent_at := 0
var _acked := 0
var _retries := 0
var _rejected_acks := 0
var _duplicate_acks := 0
var _recent_acks: Array[Dictionary] = []
var _max_ack_ms := 0
var _stream_sent := 0
var _failed := ""
var _closed := false

func configure(socket: PacketPeerUDP, port: int, token: String) -> bool:
	if _socket != null or _closed or socket == null or port < 1024 or port > 65535 or token.length() < 32:
		return false
	_socket = socket
	_port = port
	_token = token
	return true

func submit(payload: Dictionary, critical: bool) -> bool:
	if _closed or not _failed.is_empty() or _socket == null:
		return false
	var status_name := str(payload.get("status",""))
	if status_name not in ["move-request","restore-request"] or str(payload.get("token","")) != _token or str(payload.get("companion_id","")) != "default":
		_failed = "invalid-control-envelope"
		return false
	if status_name == "restore-request":
		critical = true
	var document := payload.duplicate(true)
	document.erase("reliable_id")
	if critical:
		if _queue.size() >= MAX_PENDING:
			_failed = "critical-queue-full"
			return false
		document["reliable_id"] = _next_id
	var bytes := JSON.stringify(document).to_utf8_buffer()
	if bytes.is_empty() or bytes.size() > MAX_PACKET_BYTES:
		_failed = "invalid-packet-size"
		return false
	if critical:
		# A newer canonical checkpoint replaces any older waiting stream.
		_latest = PackedByteArray()
		_queue.append({"id":_next_id,"epoch":int(document.get("move_epoch",0)),"sequence":int(document.get("sequence",0)),"bytes":bytes})
		_next_id += 1
	elif _queue.is_empty():
		# Continuous UDP is intentionally best effort.
		if _socket.put_packet(bytes) == OK:
			_stream_sent += 1
	else:
		_latest = bytes
	return true

func pump(now_ms: int) -> bool:
	if _closed or not _failed.is_empty() or _socket == null:
		return false
	for i in range(96):
		if _socket.get_available_packet_count() == 0:
			break
		var bytes := _socket.get_packet()
		var ip := _socket.get_packet_ip()
		var port := _socket.get_packet_port()
		if ip != "127.0.0.1" or port != _port or bytes.size() > MAX_PACKET_BYTES:
			_rejected_acks += 1
			continue
		var value: Variant = JSON.parse_string(bytes.get_string_from_utf8())
		if not value is Dictionary or value.get("status") != "move-control-ack" or value.get("token") != _token or value.get("companion_id") != "default":
			_rejected_acks += 1
			continue
		# A retransmitted control can produce another valid ACK after the
		# queue head has advanced. Only exact recent receipts count as duplicates.
		var receipt := {"id":value.get("reliable_id"),"epoch":value.get("move_epoch"),"sequence":value.get("sequence")}
		if _recent_acks.has(receipt):
			_duplicate_acks += 1
			continue
		if _queue.is_empty():
			_rejected_acks += 1
			continue
		var head: Dictionary = _queue[0]
		if receipt["id"] != head["id"] or receipt["epoch"] != head["epoch"] or receipt["sequence"] != head["sequence"] or _sent_id != int(head["id"]):
			_rejected_acks += 1
			continue
		_recent_acks.append(receipt)
		if _recent_acks.size() > MAX_PENDING:
			_recent_acks.pop_front()
		_max_ack_ms = maxi(_max_ack_ms, now_ms - _first_sent_at)
		_queue.pop_front()
		_acked += 1
		_sent_id = 0
		_first_sent_at = 0
	if _queue.is_empty():
		if not _latest.is_empty():
			if _socket.put_packet(_latest) == OK:
				_stream_sent += 1
			_latest = PackedByteArray()
		return true
	var head: Dictionary = _queue[0]
	if _sent_id != int(head["id"]):
		_sent_id = int(head["id"])
		_first_sent_at = now_ms
		_sent_at = now_ms
		_socket.put_packet(head["bytes"])
	elif now_ms - _first_sent_at >= TIMEOUT_MS:
		_failed = "critical-ack-timeout"
		return false
	elif now_ms - _sent_at >= RETRY_MS:
		_sent_at = now_ms
		_retries += 1
		_socket.put_packet(head["bytes"])
	return true

func status() -> Dictionary:
	return {"pending":_queue.size(),"acked":_acked,"retries":_retries,"rejected_acks":_rejected_acks,"duplicate_acks":_duplicate_acks,"max_ack_ms":_max_ack_ms,"stream_sent":_stream_sent,"error":_failed,"closed":_closed}

func close() -> void:
	_closed = true
	_queue.clear()
	_latest = PackedByteArray()
	_socket = null
