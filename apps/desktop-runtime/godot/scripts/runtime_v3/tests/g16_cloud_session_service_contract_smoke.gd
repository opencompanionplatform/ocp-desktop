extends SceneTree

const ServiceScript = preload("res://scripts/runtime_v3/services/cloud_session_service.gd")

class FakeBus:
	extends Node
	var published: Array[Dictionary] = []
	func publish(topic: StringName, payload: Dictionary) -> void:
		published.append({"topic": topic, "payload": payload.duplicate(true)})


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var service := ServiceScript.new()
	var context := Node.new()
	var bus := FakeBus.new()
	for node in [service, context, bus]:
		holder.add_child(node)
	service.configure(context, bus)
	var invalidations: Array[int] = []
	var saw_access_token_on_revoke := [false]
	service.agent_authorization_invalidated.connect(func(generation: int) -> void:
		invalidations.append(generation)
		if service.is_signed_in() or not service.access_token().is_empty():
			saw_access_token_on_revoke[0] = true
	)
	var result: Dictionary = service.establish("secret-access-token", "user-1", "", "User@Example.com")
	var snapshot: Dictionary = service.snapshot()
	var no_token_leak: bool = not snapshot.has("access_token") and not JSON.stringify(bus.published).contains("secret-access-token")
	var session_ok: bool = bool(result.get("ok", false)) and bool(snapshot.get("signed_in", false)) \
		and snapshot.get("user_id") == "user-1" and snapshot.get("email") == "user@example.com"
	var device_ok: bool = service.set_device_id("device-1") and service.snapshot().get("device_id") == "device-1"
	var initial_epoch_ok: bool = service.agent_authorization_generation() == 1 and invalidations == [1]
	var failed: Dictionary = service.establish("", "forged-user")
	var failed_unchanged: bool = not bool(failed.get("ok", false)) and invalidations == [1] \
		and service.snapshot().get("user_id") == "user-1"
	var rotated: Dictionary = service.establish("secret-access-token-rotated", "user-1")
	var rotation_ok: bool = bool(rotated.get("ok", false)) and invalidations == [1, 2]
	var switched: Dictionary = service.establish("account-b-token-private", "user-2")
	var switch_ok: bool = bool(switched.get("ok", false)) and invalidations == [1, 2, 3] \
		and service.snapshot().get("user_id") == "user-2"
	service.clear()
	var cleared_ok: bool = not service.is_signed_in() and service.access_token().is_empty() \
		and invalidations == [1, 2, 3, 4]
	service.clear()
	var repeated_logout_ok: bool = invalidations == [1, 2, 3, 4, 5]
	service.establish("stop-token-sensitive", "user-3")
	service.stop()
	var shutdown_ok: bool = not service.is_signed_in() and service.access_token().is_empty() \
		and invalidations == [1, 2, 3, 4, 5, 6, 7]
	var no_new_leak: bool = not JSON.stringify(bus.published).contains("stop-token-sensitive") \
		and not JSON.stringify(bus.published).contains("secret-access-token-rotated") \
		and not JSON.stringify(bus.published).contains("account-b-token-private") \
		and not service.snapshot().has("generation")
	var ok: bool = no_token_leak and session_ok and device_ok and cleared_ok \
		and initial_epoch_ok and failed_unchanged and rotation_ok and switch_ok and repeated_logout_ok and shutdown_ok and no_new_leak \
		and not saw_access_token_on_revoke[0]
	print("[G16.4] session=%s device=%s no_token_leak=%s cleared=%s agent_epoch=%s rotation=%s switch=%s revoke=%s" % [
		str(session_ok).to_lower(), str(device_ok).to_lower(), str(no_token_leak and no_new_leak).to_lower(), str(cleared_ok).to_lower(),
		str(initial_epoch_ok and failed_unchanged).to_lower(), str(rotation_ok).to_lower(), str(switch_ok).to_lower(), str(repeated_logout_ok).to_lower(),
	])
	holder.queue_free()
	await process_frame
	quit(0 if ok else 1)
