extends SceneTree

## Sprint 0.5E regression: semantic bubble ownership stays with active Character,
## including deferred native replay. Legacy chat bubbles remain unaffected.
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := BusScript.new()
	var lifecycle := LifecycleScript.new()
	for node in [context, bus, lifecycle]:
		holder.add_child(node)
	lifecycle.configure(context, bus)
	context.update_runtime_config({"native_presentation_enabled": true})
	context.update_character({"id": "character.nene", "name": "Nene"})

	var nene := {
		"source": "semantic-presenter",
		"characterId": "character.nene",
		"text": "Nene upcoming meeting",
		"durationMs": 4600,
	}
	lifecycle._on_bubble_requested(nene)
	var valid_pending: bool = lifecycle.pending_bubble_payload.get("characterId", "") == "character.nene"

	context.update_character({"id": "character.zhang", "name": "Zhang"})
	var replay_guard: bool = not lifecycle._semantic_bubble_matches_current_character(
		lifecycle.pending_bubble_payload
	)
	lifecycle._on_bubble_requested(nene)
	var stale_rejected: bool = lifecycle.pending_bubble_payload.is_empty()

	var zhang := {
		"source": "semantic-presenter",
		"characterId": "character.zhang",
		"text": "Zhang upcoming meeting",
		"durationMs": 4600,
	}
	lifecycle._on_bubble_requested(zhang)
	var new_character_accepted: bool = lifecycle.pending_bubble_payload.get("characterId", "") == "character.zhang"
	lifecycle._on_bubble_requested(nene)
	var delayed_stale_keeps_new: bool = lifecycle.pending_bubble_payload.get("characterId", "") == "character.zhang"

	# Existing legacy chat/voice bubbles have no Character identity restriction.
	var legacy := {"text": "Normal chat bubble", "durationMs": 3000}
	lifecycle._on_bubble_requested(legacy)
	var legacy_unaffected: bool = lifecycle.pending_bubble_payload.get("text", "") == "Normal chat bubble"
	var empty_semantic := {"source": "semantic-presenter", "characterId": "", "text": "bad"}
	var missing_target_rejected: bool = not lifecycle._semantic_bubble_matches_current_character(empty_semantic)

	var ok: bool = valid_pending and replay_guard and stale_rejected \
		and new_character_accepted and delayed_stale_keeps_new \
		and legacy_unaffected and missing_target_rejected
	print("[SemanticNativeReplay] accepted=", valid_pending,
		" replay_guard=", replay_guard,
		" stale_rejected=", stale_rejected,
		" delayed_safe=", delayed_stale_keeps_new,
		" legacy=", legacy_unaffected,
		" ok=", ok)
	holder.free()
	quit(0 if ok else 1)
