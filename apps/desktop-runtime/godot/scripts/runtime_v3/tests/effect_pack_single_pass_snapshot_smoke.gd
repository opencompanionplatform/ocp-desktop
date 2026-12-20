extends SceneTree
## Snapshot is a projection over one verified installed-package scan and one
## state read. All fixture data is in memory; never mutates user's OCP profile.

const EffectService = preload("res://scripts/runtime_v3/services/effect_pack_service.gd")

class FixtureService:
	extends RuntimeV3EffectPackService
	var state_reads := 0
	var scans := 0
	var progression_reads := 0
	var profile_reads := 0

	func _current_progression(_character_id_override: String = "") -> Dictionary:
		progression_reads += 1
		return {"level": 1, "bondRank": "stranger"}

	func character_profile(_character_id: String) -> Dictionary:
		profile_reads += 1
		return {}
	var fixture_state := {
		"effectLoadout": {
			"bodyAura": {"packageId": "effect.qa", "version": "1.0.0"},
			"groundRune": {"packageId": "effect.qa", "version": "1.0.0"},
			"levelUpBurst": {"packageId": "missing", "version": "99.0.0"},
		},
		"effectSlotEnabled": {"bodyAura": true, "groundRune": false, "levelUpBurst": true},
	}
	var fixture_items := [
		{"packageId": "effect.qa", "version": "1.0.0", "path": "user://qa-fixture",
			"entry": {"name": "QA Effect", "slots": {
				"bodyAura": {"tint": "#22D3EE", "scale": 1.0},
				"groundRune": {"tint": "#38E1FF", "scale": 1.0},
			}}, "manifest": {"type": "effect-pack"}},
	]

	func _read_state() -> Dictionary:
		state_reads += 1
		return fixture_state.duplicate(true)

	func list_installed() -> Array:
		scans += 1
		return fixture_items.duplicate(true)

	func _resolve_preview_item(
		item: Dictionary, slot_name: String, character_id_override: String,
		preview_rank_override: String, apply_profile: bool, _resolution_inputs: Dictionary = {}
	) -> Dictionary:
		var slot: Dictionary = (item.get("entry", {}) as Dictionary).get("slots", {}).get(slot_name, {})
		if slot.is_empty():
			return {}
		return {"packageId": item.get("packageId", ""),
			"version": item.get("version", ""),
			"slot": slot_name, "name": item.get("entry", {}).get("name", ""),
			"config": slot.duplicate(true), "path": item.get("path", "")}

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var service := FixtureService.new()
	get_root().add_child(service)
	var snapshot: Dictionary = service.snapshot()
	var installed: Array = snapshot.get("installed", [])
	var loadout: Dictionary = snapshot.get("loadout", {})
	var enabled: Dictionary = snapshot.get("enabled", {})
	var resolved: Dictionary = snapshot.get("resolved", {})
	var once: bool = service.state_reads == 1 and service.scans == 1
	var installed_ok: bool = installed.size() == 1 and str(installed[0].get("name", "")) == "QA Effect"
	var loadout_ok: bool = loadout.size() == 2 and loadout.has("bodyAura") and loadout.has("groundRune") and not loadout.has("levelUpBurst")
	var enabled_ok: bool = bool(enabled.get("bodyAura", false)) and not bool(enabled.get("groundRune", true)) and bool(enabled.get("levelUpBurst", false))
	var resolved_ok: bool = resolved.size() == 1 and resolved.has("bodyAura") and not resolved.has("groundRune") and str(resolved.get("bodyAura", {}).get("config", {}).get("tint", "")) == "#22D3EE"
	var preview_ok: bool = str(snapshot.get("previewRank", "x")) == ""
	var state_before := service.state_reads
	var scan_before := service.scans
	var preview_resolved: Dictionary = service.resolve_slots_for_preview("character.bible")
	var preview_batch_once: bool = service.state_reads == state_before + 1 and service.scans == scan_before + 1
	var preview_all_enabled_or_disabled: bool = preview_resolved.size() == 2 \
		and preview_resolved.has("bodyAura") and preview_resolved.has("groundRune") \
		and not preview_resolved.has("levelUpBurst")
	var combined_before_reads := service.state_reads
	var combined_before_scans := service.scans
	var combined: Dictionary = service.snapshot_for_preview("character.bible")
	var combined_once := service.state_reads == combined_before_reads + 1 and service.scans == combined_before_scans + 1
	var combined_matches: bool = combined.get("installed") == installed and combined.get("loadout") == loadout \
		and combined.get("enabled") == enabled and combined.get("resolved") == preview_resolved
	print("[EffectCombinedPreview] single_scan=", combined_once, " same_projection=", combined_matches)
	var inputs_once: bool = service.progression_reads == 3 and service.profile_reads == 3
	print("[EffectResolutionInputs] progression_reads=%d profile_reads=%d one_per_snapshot=%s" % [service.progression_reads,service.profile_reads,inputs_once])
	var ok: bool = inputs_once and once and installed_ok and loadout_ok and enabled_ok and resolved_ok and preview_ok \
		and preview_batch_once and preview_all_enabled_or_disabled and combined_once and combined_matches
	print("[EffectSnapshotSinglePass] reads=%d scans=%d installed=%s loadout=%s enabled=%s resolved=%s preview=%s ok=%s" % [
		service.state_reads, service.scans, installed_ok, loadout_ok, enabled_ok, resolved_ok, preview_ok, ok])
	print("[EffectPreviewBatchSinglePass] state_reads=%d scans=%d all_slots=%s ok=%s" % [
		service.state_reads - state_before, service.scans - scan_before, preview_all_enabled_or_disabled, preview_batch_once])
	service.free()
	quit(0 if ok else 1)
