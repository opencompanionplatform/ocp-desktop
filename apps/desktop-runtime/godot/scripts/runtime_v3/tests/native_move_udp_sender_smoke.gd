extends SceneTree
## Sent by Rust's test-only localhost receiver. No OCP GUI or Native HWND.
func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var port := int(OS.get_environment("OCP_QA_UDP_TEST_PORT"))
	var token := OS.get_environment("OCP_QA_UDP_TEST_TOKEN")
	if port < 1024 or port > 65535 or token.length() < 32:
		push_error("invalid QA transport fixture parameters")
		quit(1)
		return
	var socket := PacketPeerUDP.new()
	if socket.set_dest_address("127.0.0.1", port) != OK:
		push_error("failed to configure QA socket")
		quit(1)
		return
	var count := 0
	for sequence in [100, 102, 101, 104]:
		var packet := {
			"status": "move-request", "token": token,
			"companion_id": "default", "move_epoch": 1,
			"sequence": sequence, "desktop_feet": [160.5 + sequence, 752.0],
			"normalized_anchor": [0.5, 0.8],
			"movement_state": "walking", "attachment_state": "ground",
			"surface_kind": "floor", "visibility_generation": 1,
			"visibility_desired": true,
		}
		if socket.put_packet(JSON.stringify(packet).to_utf8_buffer()) != OK:
			push_error("Godot datagram send failed")
			quit(2)
			return
		count += 1
	# High-sequence bad token must not override authenticated newest.
	var invalid := {
		"status": "move-request", "token": "invalid",
		"companion_id": "default", "move_epoch": 100,
		"sequence": 99999, "desktop_feet": [999.0, 752.0],
		"normalized_anchor": [0.5, 0.8], "movement_state": "walking",
		"attachment_state": "ground", "surface_kind": "floor",
		"visibility_generation": 1, "visibility_desired": true,
	}
	socket.put_packet(JSON.stringify(invalid).to_utf8_buffer())
	# A new character's epoch beats any old character's sequence.
	var newest := {
		"status": "move-request", "token": token,
		"companion_id": "default", "move_epoch": 2,
		"sequence": 1, "desktop_feet": [270.0, 752.0],
		"normalized_anchor": [0.5, 0.8], "movement_state": "walking",
		"attachment_state": "ground", "surface_kind": "floor",
		"visibility_generation": 2, "visibility_desired": true,
	}
	if socket.put_packet(JSON.stringify(newest).to_utf8_buffer()) != OK:
		push_error("Godot new-epoch send failed")
		quit(3)
		return
	count += 1
	socket.close()
	print("[GodotToRustUDP] sent=%d new_epoch=2 ok=true" % count)
	quit(0)
