extends SceneTree
## Deterministic source-level QA for 30/60 frame budget hysteresis.
## No interactive window, engine render, or native host is launched.

const CharacterController = preload("res://scripts/runtime_v3/controllers/character_controller.gd")
const ResourceMonitor = preload("res://scripts/runtime_v3/services/resource_monitor_service.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var cap := CharacterController.resolve_runtime_frame_budget
	var hysteresis_ok: bool = (
		cap.call(false, -1, 100) == 30
		and cap.call(true, -1, 100) == 60
		and cap.call(false, 100, 900) == 60
		and cap.call(false, 100, 1599) == 60
		and cap.call(false, 100, 1600) == 60
		and cap.call(false, 100, 38100) == 60
		and cap.call(false, 100, 45099) == 60
		and cap.call(false, 100, 45100) == 30
		and cap.call(true, 100, 45101) == 60
		and cap.call(false, 45101, 90100) == 60
		and cap.call(false, 45101, 90101) == 30
	)
	var controller := CharacterController.new()
	var idle_ok := not controller._runtime_render_active()
	controller.native_drag_visual_active = true
	var native_drag_ok := controller._runtime_render_active()
	controller.native_drag_visual_active = false
	controller.presentation_drag_commit_pending = true
	var commit_ok := controller._runtime_render_active()
	controller.presentation_drag_commit_pending = false
	controller.drag_finish_in_progress = true
	var release_ok := controller._runtime_render_active()
	controller.drag_finish_in_progress = false
	var returned_idle := not controller._runtime_render_active()
	controller.teleport_visual_pending = true
	var teleport_ok := controller._runtime_render_active()
	controller.teleport_visual_pending = false
	controller.free()
	var interaction_ok := idle_ok and native_drag_ok and commit_ok and release_ok and returned_idle and teleport_ok
	var monitor = ResourceMonitor.new()
	get_root().add_child(monitor)
	monitor.set_process(false)
	# Both are expected normal frame intervals for their own budgets.
	for i in range(8):
		monitor._record_frame_with_cap(1.0 / 60.0, 60)
		monitor._record_frame_with_cap(1.0 / 30.0, 30)
	var before := monitor._performance_snapshot()
	var normal_ok: bool = (
		int(before.get("active_frame_sample_count", 0)) == 8
		and int(before.get("idle_frame_sample_count", 0)) == 8
		and int(before.get("long_frame_count", -1)) == 0
		and is_equal_approx(float(before.get("active_frame_p95_ms", 0.0)), 1000.0 / 60.0)
		and is_equal_approx(float(before.get("idle_frame_p95_ms", 0.0)), 1000.0 / 30.0)
	)
	# A pathological active frame is counted separately, not conflated
	# with 30 FPS idle. Likewise a 50ms idle frame exceeds 42ms margin.
	monitor._record_frame_with_cap(0.042, 60)
	monitor._record_frame_with_cap(0.050, 30)
	var after := monitor._performance_snapshot()
	var outlier_ok: bool = (
		int(after.get("long_frame_count", -1)) == 2
		and int(after.get("active_long_frame_count", -1)) == 1
		and int(after.get("idle_long_frame_count", -1)) == 1
		and int(after.get("active_frame_sample_count", -1)) == 9
		and int(after.get("idle_frame_sample_count", -1)) == 9
	)
	var ok: bool = hysteresis_ok and normal_ok and outlier_ok and interaction_ok
	print("[NativeDragFrameBudget] drag/commit/release=", interaction_ok)
	print("[NativeSmoothFrameBudget] hysteresis=%s normal_30_60=%s long_frame_modes=%s ok=%s" % [
		hysteresis_ok, normal_ok, outlier_ok, ok
	])
	monitor.free()
	quit(0 if ok else 1)
