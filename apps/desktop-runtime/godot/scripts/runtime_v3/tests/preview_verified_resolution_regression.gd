extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")

class FixtureEffectService extends Node:
	var scans := 0
	var single_calls := 0
	var rank := ""
	var body_enabled := true
	var available := true

	func preview_rank() -> String:
		return rank

	func set_preview_rank(value: String) -> bool:
		rank = value
		return true

	func _fixture(slot: String, character_id: String) -> Dictionary:
		if not available or slot == "levelUpBurst":
			return {}
		return {"packageId": "effect.qa", "version": "1.0.0", "slot": slot, "name": "QA", "path": "user://verified-preview-fixture", "config": {"renderer": "procedural-rings-v1", "tint": "#22D3EE" if rank.is_empty() else "#FACC15", "intensity": 70, "scale": 1.0, "character": character_id}}

	func snapshot() -> Dictionary:
		return snapshot_for_preview("")

	func snapshot_for_preview(character_id: String) -> Dictionary:
		scans += 1
		var resolved := {}
		for slot in ["bodyAura", "groundRune"]:
			var item := _fixture(slot, character_id)
			if not item.is_empty():
				resolved[slot] = item
		return {"installed": [], "loadout": {}, "enabled": {"bodyAura": body_enabled, "groundRune": false, "levelUpBurst": true}, "resolved": resolved, "previewRank": rank}

	func resolve_slot_for_preview(slot: String, include_disabled: bool, character_id: String) -> Dictionary:
		single_calls += 1
		if slot == "groundRune" and not include_disabled or slot == "bodyAura" and not body_enabled and not include_disabled:
			return {}
		return _fixture(slot, character_id)

class FixtureServices extends Node:
	var effect_pack_service: Node

func _initialize() -> void:
	var adapter := Adapter.new()
	var fake := FixtureEffectService.new()
	var services := FixtureServices.new()
	services.effect_pack_service = fake
	adapter.services = services
	adapter.preview_state = adapter._idle_preview_state()
	adapter.preview_state["packageId"] = "character.qa"
	var rect := Rect2(100, 80, 80, 160)
	var surface := Vector2(384, 384)
	var visible := true
	var disabled := true
	for i in range(5):
		var aura: Dictionary = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0)
		var ground: Dictionary = adapter._effect_preview_layer("groundRune", rect, surface, 1.0)
		visible = visible and not aura.is_empty()
		disabled = disabled and ground.is_empty()
		adapter._effect_preview_layer("levelUpBurst", rect, surface, 1.0)
	var one_scan: bool = fake.scans == 1 and fake.single_calls == 0
	var projected: Dictionary = adapter._effect_pack_snapshot()
	var private_path: bool = not (projected.get("resolved", {}).get("bodyAura", {}) as Dictionary).has("path")
	adapter.effect_preview_mode = "groundRune"
	var inspect_disabled: bool = not adapter._effect_preview_layer("groundRune", rect, surface, 1.0).is_empty()
	fake.rank = "friend"
	adapter._effect_preview_layer("bodyAura", rect, surface, 1.0)
	var rank_refresh: bool = fake.scans == 2
	fake.body_enabled = false
	adapter._on_effect_pack_changed({})
	var enabled_refresh: bool = adapter._effect_preview_layer("bodyAura", rect, surface, 1.0).is_empty() and fake.scans == 3
	fake.available = false
	adapter._on_effect_pack_changed({})
	var removed: bool = adapter._effect_preview_layer("groundRune", rect, surface, 1.0).is_empty() and fake.scans == 4
	adapter._close_preview()
	var closed: bool = not adapter.effect_preview_render_snapshot_valid and adapter.effect_preview_render_resolved.is_empty() and adapter.effect_preview_render_enabled.is_empty()
	fake.available = true
	fake.body_enabled = true
	adapter.preview_state["packageId"] = "character.qa"
	var reopened: bool = not adapter._effect_preview_layer("bodyAura", rect, surface, 1.0).is_empty() and fake.scans == 5
	print("[PreviewVerifiedResolution] visible=%s disabled=%s one_scan=%s private=%s inspect_disabled=%s rank=%s enabled=%s removed=%s closed=%s reopened=%s scans=%d single_calls=%d" % [visible,disabled,one_scan,private_path,inspect_disabled,rank_refresh,enabled_refresh,removed,closed,reopened,fake.scans,fake.single_calls])
	# A replayed off command must preserve verified resolution and avoid a
	# synchronous refresh. An actual transition from an FX mode still resets.
	adapter.effect_preview_mode = ""
	var token_before: int = adapter.preview_image_token
	var scans_before: int = fake.scans
	var off_result: Dictionary = adapter._preview_effect_pack({"type":"effect-pack.preview","mode":"off"})
	var repeated_off_ok: bool = off_result.get("status") == "succeeded" and adapter.preview_image_token == token_before and adapter.effect_preview_render_snapshot_valid and not adapter.effect_pack_snapshot_dirty
	adapter._effect_preview_layer("bodyAura", rect, surface, 1.0)
	repeated_off_ok = repeated_off_ok and fake.scans == scans_before
	adapter.effect_preview_mode = "bodyAura"
	var transition_result: Dictionary = adapter._preview_effect_pack({"type":"effect-pack.preview","mode":"off"})
	var transition_ok: bool = transition_result.get("status") == "succeeded" and adapter.effect_preview_mode.is_empty() and adapter.preview_image_token > token_before and adapter.effect_pack_snapshot_dirty
	print("[EffectPreviewOffRegression] repeated_noop=%s real_transition=%s" % [repeated_off_ok,transition_ok])
	adapter.free()
	services.free()
	fake.free()
	quit(0 if repeated_off_ok and transition_ok and visible and disabled and one_scan and private_path and inspect_disabled and rank_refresh and enabled_refresh and removed and closed and reopened else 1)
