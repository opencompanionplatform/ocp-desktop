extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Probe = preload("res://scripts/runtime_v3/services/skill_projection_probe.gd")

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var base := ProjectSettings.globalize_path("user://skill-probe-smoke-%d" % Time.get_ticks_usec())
	var marker_dir := base.path_join(".store-sources")
	var manifest_dir := base.path_join("skill.probe-fixture/1.0.0")
	DirAccess.make_dir_recursive_absolute(marker_dir)
	DirAccess.make_dir_recursive_absolute(manifest_dir)
	var marker := marker_dir.path_join("fixture.json")
	var manifest := manifest_dir.path_join("manifest.json")
	_write(marker, JSON.stringify({"schema": "ocp.store-installed-skill/1", "packageId": "skill.probe-fixture", "version": "1.0.0"}))
	_write(manifest, "{}")
	var adapter := Adapter.new()
	root.add_child(adapter)
	var started := _start_probe(adapter, base)
	await _finish_probe(adapter)
	var projected: Array = adapter._skill_package_snapshot()
	var projection_ok: bool = projected.size() == 1 and projected[0] == {"packageId": "skill.probe-fixture", "version": "1.0.0"}
	# A previously queued result must not resurrect a removed skill.
	var persistent_worker: RefCounted = adapter.skill_probe_worker
	var second_started := _start_probe(adapter, base)
	adapter._invalidate_skill_projection()
	adapter.skill_probe_next_ms = Time.get_ticks_msec() + 10000
	await _finish_probe(adapter)
	var stale_rejected: bool = adapter._skill_package_snapshot().is_empty()
	DirAccess.remove_absolute(manifest)
	var third_started := _start_probe(adapter, base)
	await _finish_probe(adapter)
	var removal_ok: bool = adapter._skill_package_snapshot().is_empty()
	var fourth_started := _start_probe(adapter, base)
	var same_worker: bool = adapter.skill_probe_worker == persistent_worker
	var bounded: bool = not adapter.skill_probe_worker.submit(base, adapter.skill_probe_generation, Time.get_ticks_msec())
	await _finish_probe(adapter)
	# Same fixture, same read function; compare owner-side scheduling and
	# collection only (worker execution/wait time is deliberately excluded).
	var legacy_times: Array[float] = []
	var persistent_times: Array[float] = []
	var reuse_ok := true
	for i in range(40):
		var legacy_worker := Probe.new()
		var legacy_thread := Thread.new()
		var started_us := Time.get_ticks_usec()
		var legacy_started := legacy_thread.start(legacy_worker.read.bind(base), Thread.PRIORITY_LOW) == OK
		var legacy_us := Time.get_ticks_usec() - started_us
		if not legacy_started:
			reuse_ok = false
			break
		while legacy_thread.is_alive():
			await process_frame
		started_us = Time.get_ticks_usec()
		var legacy_result: Variant = legacy_thread.wait_to_finish()
		legacy_us += Time.get_ticks_usec() - started_us
		legacy_times.append(float(legacy_us) / 1000.0)
		started_us = Time.get_ticks_usec()
		var submitted: bool = _start_probe(adapter, base)
		var persistent_us := Time.get_ticks_usec() - started_us
		if not submitted:
			reuse_ok = false
			break
		var deadline := Time.get_ticks_msec() + 3000
		while adapter.skill_probe_worker.is_busy() and Time.get_ticks_msec() < deadline:
			started_us = Time.get_ticks_usec()
			adapter._poll_skill_projection()
			persistent_us += Time.get_ticks_usec() - started_us
			await process_frame
		persistent_times.append(float(persistent_us) / 1000.0)
		reuse_ok = reuse_ok and not adapter.skill_probe_worker.is_busy() and legacy_result == adapter._skill_package_snapshot() and adapter.skill_probe_worker == persistent_worker
	legacy_times.sort()
	persistent_times.sort()
	if legacy_times.size() == 40 and persistent_times.size() == 40:
		print("[SkillProjectionOwnerAB] samples=40 legacy_p95_ms=%.3f persistent_p95_ms=%.3f same_worker=%s" % [legacy_times[37], persistent_times[37], reuse_ok])
	else:
		reuse_ok = false
	adapter._join_skill_probe()
	var joined: bool = adapter.skill_probe_worker == null and not persistent_worker.submit(base, 0, 0)
	adapter.free()
	DirAccess.remove_absolute(marker)
	DirAccess.remove_absolute(manifest_dir)
	DirAccess.remove_absolute(base.path_join("skill.probe-fixture"))
	DirAccess.remove_absolute(marker_dir)
	DirAccess.remove_absolute(base)
	var ok: bool = started and second_started and third_started and fourth_started and projection_ok and stale_rejected and removal_ok and joined and same_worker and bounded and reuse_ok
	print("[SkillProjectionProbe] projection=", projection_ok, " stale_rejected=", stale_rejected, " removal=", removal_ok, " joined=", joined, " persistent=", same_worker, " bounded=", bounded, " ok=", ok)
	quit(0 if ok else 1)


func _start_probe(adapter: Node, base: String) -> bool:
	var started: bool = adapter._start_skill_probe(base, Time.get_ticks_msec())
	adapter.skill_probe_next_ms = Time.get_ticks_msec() + 10000
	return started


func _finish_probe(adapter: Node) -> void:
	# A persistent worker remains alive after a read; wait until it has
	# published/been consumed using a test-only bounded readiness probe.
	var deadline := Time.get_ticks_msec() + 3000
	while adapter.skill_probe_worker != null and adapter.skill_probe_worker.is_busy() and Time.get_ticks_msec() < deadline:
		adapter._poll_skill_projection()
		await process_frame
	if adapter.skill_probe_worker != null and adapter.skill_probe_worker.is_busy():
		push_error("skill probe did not finish before deadline")


func _write(path: String, value: String) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	if file != null:
		file.store_string(value)
		file.close()
