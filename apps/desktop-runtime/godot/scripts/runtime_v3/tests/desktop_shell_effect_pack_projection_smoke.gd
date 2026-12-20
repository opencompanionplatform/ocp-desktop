extends SceneTree

const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FakeEffectPackService:
	extends Node
	var snapshot_calls := 0
	var slot_read_calls := 0

	func is_slot_enabled(_name: String) -> bool:
		slot_read_calls += 1
		return true
	var progression_keys: Dictionary = {}
	func projection_progression_key(character_id: String) -> Array:
		return progression_keys.get(character_id, [])
	var selected_preview_rank := ""
	var preview_batch_calls := 0
	var preview_single_calls := 0

	func preview_rank() -> String:
		return selected_preview_rank

	func snapshot() -> Dictionary:
		snapshot_calls += 1
		return {
			"installed": [],
			"loadout": {"bodyAura": {"packageId": "effect.video-neon", "version": "1.0.0"}},
			"enabled": {"bodyAura": true, "groundRune": true, "levelUpBurst": true},
			"resolved": {"bodyAura": {"packageId": "effect.video-neon", "version": "1.0.0", "name": "Video Neon FX Pack", "slot": "bodyAura", "config": {"scale": 0.9}}},
			"previewRank": "",
		}

	func resolve_slots_for_preview(character_id: String) -> Dictionary:
		preview_batch_calls += 1
		return {"bodyAura": {
			"packageId": "effect.video-neon", "version": "1.0.0",
			"name": "Video Neon FX Pack", "slot": "bodyAura",
			"path": "user://private/path",
			"config": {"scale": 1.18, "_characterProfile": character_id},
		}}

	func resolve_slot(slot_name: String, _include_disabled: bool = false, character_id: String = "") -> Dictionary:
		preview_single_calls += 1
		if slot_name != "bodyAura":
			return {}
		return {
			"packageId": "effect.video-neon",
			"version": "1.0.0",
			"name": "Video Neon FX Pack",
			"slot": slot_name,
			"path": "user://private/path",
			"config": {"scale": 1.18, "_characterProfile": character_id},
		}


class FakeServices:
	extends Node
	var effect_pack_service: Node


func _initialize() -> void:
	var raw := {
		"installed": [{
			"packageId": "effect.video-neon",
			"version": "1.0.0",
			"name": "Video Neon FX Pack",
			"slots": ["bodyAura", "groundRune", "levelUpBurst"],
			"progression": {},
		}],
		"loadout": {
			"bodyAura": {"packageId": "effect.video-neon", "version": "1.0.0"},
		},
		"enabled": {"bodyAura": true, "groundRune": true, "levelUpBurst": true},
		"resolved": {
			"bodyAura": {
				"packageId": "effect.video-neon",
				"version": "1.0.0",
				"name": "Video Neon FX Pack",
				"path": "user://packages/effects/effect.video-neon/1.0.0",
				"slot": "bodyAura",
				"config": {"renderer": "sprite-sheet-2d", "scale": 1.15},
			},
		},
		"previewRank": "",
	}
	var projected: Dictionary = AdapterScript._project_effect_pack_snapshot(raw)
	var resolved: Dictionary = projected.get("resolved", {})
	var aura: Dictionary = resolved.get("bodyAura", {})
	var projection_ok: bool = projected.has("previewRank") \
		and projected.size() == 5 \
		and aura.size() == 5 \
		and not aura.has("path") \
		and aura.get("packageId", "") == "effect.video-neon" \
		and (aura.get("config", {}) as Dictionary).get("scale", 0.0) == 1.15

	var fake_effect := FakeEffectPackService.new()
	var fake_services := FakeServices.new()
	fake_services.effect_pack_service = fake_effect
	root.add_child(fake_effect)
	root.add_child(fake_services)
	var adapter := AdapterScript.new()
	root.add_child(adapter)
	adapter.services = fake_services
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.sabai-sompoo"
	var preview_snapshot := adapter._effect_pack_snapshot()
	var preview_aura := ((preview_snapshot.get("resolved", {}) as Dictionary).get("bodyAura", {}) as Dictionary)
	var preview_config := preview_aura.get("config", {}) as Dictionary
	var preview_character_ok := is_equal_approx(float(preview_config.get("scale", 0.0)), 1.18) \
		and str(preview_config.get("_characterProfile", "")) == "character.sabai-sompoo" \
		and not preview_aura.has("path")
	# Repeated snapshots must not rescan and verify installed packages. Edits,
	# preview character changes and the rank selector must invalidate the cache.
	var first_call_count := fake_effect.snapshot_calls
	var batch_initial_ok := fake_effect.preview_batch_calls == 1 and fake_effect.preview_single_calls == 0
	var preview_repeat := adapter._effect_pack_snapshot()
	var cache_reused := fake_effect.snapshot_calls == first_call_count \
		and fake_effect.preview_batch_calls == 1 \
		and preview_repeat == preview_snapshot
	adapter._on_effect_pack_changed({})
	var effect_event_reloaded := not adapter._effect_pack_snapshot().is_empty() \
		and fake_effect.snapshot_calls == first_call_count + 1
	adapter.preview_state["packageId"] = "character.bible"
	var character_changed_reloaded := not adapter._effect_pack_snapshot().is_empty() \
		and fake_effect.snapshot_calls == first_call_count + 2
	fake_effect.selected_preview_rank = "friend"
	var rank_changed_reloaded := not adapter._effect_pack_snapshot().is_empty() \
		and fake_effect.snapshot_calls == first_call_count + 3
	adapter._on_cloud_projection_changed({})
	var unrelated_cloud_reuses_cache := not adapter._effect_pack_snapshot().is_empty() \
		and fake_effect.snapshot_calls == first_call_count + 3
	adapter._on_progression_projection_changed({})
	var progression_reloaded := not adapter._effect_pack_snapshot().is_empty() \
		and fake_effect.snapshot_calls == first_call_count + 4
	var effects := adapter._effect_pack_snapshot()
	var aura_alias := adapter._progression_effects_snapshot(effects)
	var alias_reuses_projection := bool(aura_alias.get("auraEnabled", false)) and fake_effect.slot_read_calls == 0
	print("[ProgressionEffectAlias] reused=", alias_reuses_projection)
	var preview_resolution_ok := fake_effect.preview_batch_calls == 5 and fake_effect.preview_single_calls == 0
	# Closing a real preview must switch back to the desktop projection.
	fake_effect.selected_preview_rank = ""
	adapter._close_preview()
	var desktop_snapshot := adapter._effect_pack_snapshot()
	var after_close := fake_effect.snapshot_calls
	var desktop_restored: bool = after_close == first_call_count + 5 and str(desktop_snapshot.get("previewRank", "")) == ""
	# Home/settings leases may repeatedly report owner=none. They must not
	# force another package verification when the desktop key is unchanged.
	adapter._apply_preview_owner({"type":"preview.owner","owner":"none","generation":1})
	var none_snapshot := adapter._effect_pack_snapshot()
	adapter._apply_preview_owner({"type":"preview.owner","owner":"none","generation":2})
	var repeated_none_snapshot := adapter._effect_pack_snapshot()
	var none_lease_reuses: bool = fake_effect.snapshot_calls == after_close and none_snapshot == desktop_snapshot and repeated_none_snapshot == desktop_snapshot
	adapter._on_effect_pack_changed({})
	var mutation_still_invalidates: bool = not adapter._effect_pack_snapshot().is_empty() and fake_effect.snapshot_calls == after_close + 1
	print("[EffectProjectionLease] desktop_restored=%s none_reuses=%s mutation_invalidates=%s" % [desktop_restored,none_lease_reuses,mutation_still_invalidates])
	# A canonical service with a stable level/rank key need not re-verify
	# installed packs on XP-only progression updates.
	fake_effect.progression_keys[""] = [1, "stranger"]
	adapter._on_effect_pack_changed({})
	adapter._effect_pack_snapshot()
	var stable_count := fake_effect.snapshot_calls
	adapter._on_progression_projection_changed({"xp": 50})
	adapter._effect_pack_snapshot()
	var xp_reused := fake_effect.snapshot_calls == stable_count
	fake_effect.progression_keys[""] = [2, "stranger"]
	adapter._on_progression_projection_changed({})
	adapter._effect_pack_snapshot()
	var level_invalidated := fake_effect.snapshot_calls == stable_count + 1
	fake_effect.progression_keys[""] = [2, "friend"]
	adapter._on_progression_projection_changed({})
	adapter._effect_pack_snapshot()
	var bond_invalidated := fake_effect.snapshot_calls == stable_count + 2
	adapter.preview_state["packageId"] = "character.bible"
	fake_effect.progression_keys["character.bible"] = [1, "stranger"]
	adapter._effect_pack_snapshot()
	var preview_count := fake_effect.snapshot_calls
	fake_effect.progression_keys["character.bible"] = [1, "friend"]
	adapter._on_progression_projection_changed({})
	adapter._effect_pack_snapshot()
	var preview_progression_invalidated := fake_effect.snapshot_calls == preview_count + 1
	print("[EffectProjectionProgressionKey] xp_reused=%s level_invalidated=%s bond_invalidated=%s preview_invalidated=%s" % [xp_reused, level_invalidated, bond_invalidated, preview_progression_invalidated])
	var ok := xp_reused and level_invalidated and bond_invalidated and preview_progression_invalidated and alias_reuses_projection and projection_ok and preview_character_ok and batch_initial_ok \
		and preview_resolution_ok and desktop_restored and none_lease_reuses and mutation_still_invalidates \
		and cache_reused and effect_event_reloaded \
		and character_changed_reloaded and rank_changed_reloaded \
		and unrelated_cloud_reuses_cache and progression_reloaded
	print("[DESKTOP-SHELL-EFFECT-PROJECTION] path_stripped=", not aura.has("path"),
		" schema_keys=", projected.size() == 5, " preview_character=", preview_character_ok,
		" cache_reused=", cache_reused, " effect_event_reloaded=", effect_event_reloaded,
		" character_changed_reloaded=", character_changed_reloaded, " rank_changed_reloaded=", rank_changed_reloaded,
		" cloud_reuses_cache=", unrelated_cloud_reuses_cache, " progression_reloaded=", progression_reloaded,
		" ok=", ok)
	quit(0 if ok else 1)
