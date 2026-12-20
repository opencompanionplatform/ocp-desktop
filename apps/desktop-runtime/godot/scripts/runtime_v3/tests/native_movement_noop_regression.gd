extends SceneTree
const Controller = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const Context = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const Bus = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
var context_changes := 0
var click_refreshes := 0

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var controller := Controller.new()
	var ctx := Context.new()
	var bus := Bus.new()
	var host := Control.new()
	root.add_child(host)
	controller.context = ctx
	controller.event_bus = bus
	controller.host = host
	ctx.runtime_config["native_presentation_enabled"] = true
	ctx.character["position"] = Vector2.ZERO
	ctx.character["desktop_position"] = Vector2(100, 200)
	ctx.character["presentation_mode"] = ctx.window.get("presentation_mode", "debug")
	controller.last_presentation_state = {"accepted": true}
	controller.last_canonical_desktop_feet = Vector2(100, 200)
	ctx.context_changed.connect(func(topic: StringName):
		if topic == &"character":
			context_changes += 1
	)
	bus.subscribe(&"click_through.refresh_requested", func(_payload: Dictionary): click_refreshes += 1)
	for i in range(120):
		controller.physics_target_position = Vector2.ZERO
		controller.physics_target_active = true
		controller._advance_physics_target(1.0 / 60.0)
	var noop: bool = context_changes == 0 and click_refreshes == 0 and not controller.physics_target_active
	controller.last_canonical_desktop_feet = Vector2(100, 210)
	controller.physics_target_active = true
	controller._advance_physics_target(1.0 / 60.0)
	var native_position: bool = context_changes == 1 and click_refreshes == 0 and ctx.character["desktop_position"] == Vector2(100, 210)
	controller.physics_target_position = Vector2(20, 10)
	controller.physics_target_active = true
	controller._advance_physics_target(1.0)
	var local_move: bool = host.position == Vector2(20, 10) and context_changes == 2 and click_refreshes == 1
	ctx.runtime_config["native_presentation_enabled"] = false
	controller.physics_target_active = true
	controller._advance_physics_target(1.0 / 60.0)
	var legacy: bool = context_changes == 3 and click_refreshes == 2
	print("[NativeMovementNoop] noop=%s canonical_position=%s local_move=%s legacy=%s context_changes=%d refreshes=%d" % [noop, native_position, local_move, legacy, context_changes, click_refreshes])
	controller.free()
	ctx.free()
	bus.free()
	host.free()
	quit(0 if noop and native_position and local_move and legacy else 1)
