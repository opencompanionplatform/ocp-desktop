extends SceneTree
# Diagnostic only: actual launcher IPC serialization + local filesystem/UDP.
# Does not measure native HWND rendering or certify production acceptance.
const Lifecycle = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")
const SAMPLES := 120

func _initialize() -> void:
	call_deferred("_run")

func _percentile(values: Array[float], q: float) -> float:
	var sorted := values.duplicate()
	sorted.sort()
	return sorted[clampi(ceili(q * sorted.size()) - 1, 0, sorted.size()-1)]

func _run() -> void:
	var receiver := PacketPeerUDP.new()
	if receiver.bind(0, "127.0.0.1") != OK:
		quit(2)
		return
	var sender := PacketPeerUDP.new()
	if sender.set_dest_address("127.0.0.1", receiver.get_local_port()) != OK:
		quit(2)
		return
	var lifecycle := Lifecycle.new()
	root.add_child(lifecycle)
	var file := ProjectSettings.globalize_path("user://movement-ipc-probe-%d-%d.json" % [OS.get_process_id(), Time.get_ticks_usec()])
	lifecycle.command_path = file
	lifecycle.host_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	lifecycle.movement_udp_enabled = true
	lifecycle.movement_udp_sender = sender
	var file_samples: Array[float] = []
	var udp_samples: Array[float] = []
	var verified := true
	for i in range(SAMPLES + 5):
		var payload := {"status":"move-request","token":lifecycle.host_token,"companion_id":"default","sequence":i*2+1,"move_epoch":1,"desktop_feet":[100.0+i,200.0],"normalized_anchor":[0.5,0.9],"update_kind":"drag-commit","movement_state":"walking","attachment_state":"ground","surface_kind":"desktop_floor","physics_committed":false}
		var t := Time.get_ticks_usec()
		lifecycle._dispatch_movement_request(payload)
		var file_ms := (Time.get_ticks_usec()-t)/1000.0
		var parsed: Variant = JSON.parse_string(FileAccess.get_file_as_string(file))
		verified = verified and parsed is Dictionary and int(parsed.get("sequence",-1)) == i*2+1
		payload["sequence"] = i*2+2
		payload["update_kind"] = "continuous"
		t = Time.get_ticks_usec()
		lifecycle._dispatch_movement_request(payload)
		var udp_ms := (Time.get_ticks_usec()-t)/1000.0
		if i >= 5:
			file_samples.append(file_ms)
			udp_samples.append(udp_ms)
		# Drain packets to avoid receiver saturation; this is not a latency test.
		while receiver.get_available_packet_count() > 0:
			receiver.get_packet()
	var result := {"samples":SAMPLES,"file_p50_ms":_percentile(file_samples,0.5),"file_p95_ms":_percentile(file_samples,0.95),"file_p99_ms":_percentile(file_samples,0.99),"file_max_ms":_percentile(file_samples,1.0),"udp_p50_ms":_percentile(udp_samples,0.5),"udp_p95_ms":_percentile(udp_samples,0.95),"udp_p99_ms":_percentile(udp_samples,0.99),"udp_max_ms":_percentile(udp_samples,1.0),"verified":verified,"native_render_measured":false}
	print("OCP_IPC_PROBE="+JSON.stringify(result))
	receiver.close()
	sender.close()
	lifecycle.free()
	DirAccess.remove_absolute(file)
	quit(0 if verified else 1)
