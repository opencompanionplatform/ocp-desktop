extends SceneTree
## Invoked only by the native integration test with an isolated APPDATA.
const Lease = preload("res://scripts/runtime/packages/embedded_starter_lease.gd")
const Service = preload("res://scripts/runtime_v3/services/package_service.gd")

class Context extends Node:
	var package: Dictionary = {}
	func update_package(value: Dictionary) -> void:
		package = value.duplicate(true)

class Bus extends Node:
	func publish(_topic: StringName, _payload: Dictionary) -> void:
		pass

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var mode := OS.get_environment("OCP_G4_LEASE_MODE")
	var expected := OS.get_environment("OCP_G4_LEASE_ROOT").replace("\\", "/").simplify_path()
	var actual := ProjectSettings.globalize_path(Lease.BASE_DIR).replace("\\", "/").simplify_path()
	if expected.is_empty() or expected.to_lower() != actual.to_lower():
		print("[CrossProcessLease] profile mismatch expected=", expected, " actual=", actual)
		quit(2)
		return
	var lease := Lease.new()
	if mode == "hold":
		if not lease.acquire():
			quit(3)
			return
		var marker := FileAccess.open(OS.get_environment("OCP_G4_LEASE_READY"), FileAccess.WRITE)
		if marker == null:
			lease.release()
			quit(4)
			return
		marker.store_string(actual)
		marker.close()
		var deadline := Time.get_ticks_msec() + 20000
		while not FileAccess.file_exists(OS.get_environment("OCP_G4_LEASE_RELEASE")) and Time.get_ticks_msec() < deadline:
			await process_frame
		var released := FileAccess.file_exists(OS.get_environment("OCP_G4_LEASE_RELEASE"))
		lease.release()
		print("[CrossProcessLease] godot-held released=", released)
		quit(0 if released and not DirAccess.dir_exists_absolute(Lease.LOCK_PATH) else 5)
	elif mode == "deny":
		var context := Context.new()
		var bus := Bus.new()
		var service := Service.new()
		root.add_child(context)
		root.add_child(bus)
		root.add_child(service)
		service.configure(context, bus)
		var denied_lease := not lease.acquire()
		lease.release()
		var result: Dictionary = await service.recover_to_embedded_starter()
		var denied := denied_lease and not bool(result.get("ok", true)) and str(result.get("error", "")).contains("already owned") and DirAccess.dir_exists_absolute(Lease.LOCK_PATH)
		print("[CrossProcessLease] native-held godot-recovery-denied=", denied)
		quit(0 if denied else 6)
	elif mode == "allow":
		var acquired := lease.acquire()
		lease.release()
		print("[CrossProcessLease] post-release acquired=", acquired)
		quit(0 if acquired and not DirAccess.dir_exists_absolute(Lease.LOCK_PATH) else 7)
	else:
		quit(8)
