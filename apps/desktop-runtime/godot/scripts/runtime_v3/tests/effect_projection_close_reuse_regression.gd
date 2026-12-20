extends SceneTree
const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const Effects = preload("res://scripts/runtime_v3/services/effect_pack_service.gd")
class FixtureContext extends Node:
	var character := {"id":"character.bible"}
class FixtureServices extends Node:
	var effect_pack_service: Node
func _initialize() -> void:
	var context := FixtureContext.new()
	var service := Effects.new()
	service.context = context
	var services := FixtureServices.new()
	services.effect_pack_service = service
	var adapter := Adapter.new()
	adapter.context = context
	adapter.services = services
	adapter.preview_state = adapter._idle_preview_state()
	var desktop: Dictionary = Adapter._project_effect_pack_snapshot(service.snapshot())
	adapter.preview_state["packageId"] = "character.bible"
	var preview: Dictionary = adapter._effect_pack_snapshot()
	var fixture_ok: bool = not (desktop.get("installed", []) as Array).is_empty() and not (preview.get("resolved", {}) as Dictionary).is_empty() and not bool(preview.get("enabled", {}).get("groundRune",true)) and preview.get("resolved", {}).has("groundRune") and not desktop.get("resolved", {}).has("groundRune")
	var original_ms: int = adapter.effect_pack_snapshot_built_at_ms
	var started_us := Time.get_ticks_usec()
	adapter._close_preview()
	var restored: Dictionary = adapter._effect_pack_snapshot()
	var owner_ms := (Time.get_ticks_usec()-started_us)/1000.0
	var parity: bool = restored == desktop and adapter.effect_pack_snapshot_built_at_ms == original_ms and adapter.effect_pack_snapshot_preview_character_id.is_empty()
	var private_cleared: bool = not adapter.effect_preview_render_snapshot_valid and adapter.effect_preview_render_resolved.is_empty()
	adapter.preview_state["packageId"] = "character.bible"
	adapter._effect_pack_snapshot()
	var reopened: bool = adapter.effect_preview_render_snapshot_valid and adapter.effect_pack_snapshot_preview_character_id == "character.bible"
	adapter.effect_pack_snapshot_built_at_ms = Time.get_ticks_msec()-6000
	var aged_rejected: bool = not adapter._restore_desktop_effect_projection_from_active_preview()
	adapter.effect_pack_snapshot_built_at_ms = Time.get_ticks_msec()
	adapter.effect_pack_snapshot_dirty = true
	var dirty_rejected: bool = not adapter._restore_desktop_effect_projection_from_active_preview()
	adapter._effect_pack_snapshot()
	service.set_preview_rank("friend")
	adapter._effect_pack_snapshot()
	var rank_rejected: bool = not adapter._restore_desktop_effect_projection_from_active_preview()
	service.set_preview_rank("")
	adapter.preview_state["packageId"] = "character.qa-other"
	adapter._effect_pack_snapshot()
	var different_rejected: bool = not adapter._restore_desktop_effect_projection_from_active_preview()
	var ok: bool = fixture_ok and parity and private_cleared and reopened and aged_rejected and dirty_rejected and rank_rejected and different_rejected
	print("[EffectProjectionCloseReuse] fixture=%s parity=%s private_cleared=%s reopened=%s aged_rejected=%s dirty_rejected=%s rank_rejected=%s different_rejected=%s close_owner_ms=%.3f ok=%s" % [fixture_ok,parity,private_cleared,reopened,aged_rejected,dirty_rejected,rank_rejected,different_rejected,owner_ms,ok])
	adapter.free()
	services.free()
	service.free()
	context.free()
	quit(0 if ok else 1)
