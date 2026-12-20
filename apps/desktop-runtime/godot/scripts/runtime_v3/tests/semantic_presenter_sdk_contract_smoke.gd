extends SceneTree

const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const SDKScript = preload("res://scripts/runtime_v3/sdk/runtime_sdk.gd")


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := BusScript.new()
	var sdk := SDKScript.new()
	for node in [context, bus, sdk]:
		holder.add_child(node)
	sdk.configure(context, bus, null)
	context.update_character({"id": "character.nene", "name": "Nene"})

	var bubbles: Array = []
	bus.subscribe(&"bubble.requested", func(payload: Dictionary):
		bubbles.append(payload.duplicate(true))
	)
	var valid := {
		"schema": "ocp.presentation/1",
		"characterId": "character.nene",
		"locale": "th",
		"text": "อีก 10 นาทีมีประชุมแล้วนะ ให้ช่วยเตรียมโน้ตไหม",
		"durationMs": 4600,
		"mood": "attentive",
	}
	var passed: bool = sdk.show_semantic_presentation(valid)
	var existing_bubble_path: bool = bubbles.size() == 1 \
		and str(bubbles[0].get("text", "")).contains("10 นาที") \
		and str(bubbles[0].get("source", "")) == "semantic-presenter" \
		and int(bubbles[0].get("durationMs", -1)) == 4600 \
		and is_equal_approx(float(bubbles[0].get("duration", 0.0)), 4.6)
	var parsed_json: Variant = JSON.parse_string(JSON.stringify(valid))
	var json_roundtrip: bool = parsed_json is Dictionary \
		and sdk.show_semantic_presentation(parsed_json) \
		and bubbles.size() == 2

	context.update_character({"id": "character.zhang", "name": "Zhang"})
	var suppressed_stale: bool = not sdk.show_semantic_presentation(valid) and bubbles.size() == 2
	var current: Dictionary = valid.duplicate(true)
	current["characterId"] = "character.zhang"
	current["locale"] = "en"
	current["text"] = "Your meeting starts in 10 minutes. Want to prepare notes?"
	var switched_character: bool = sdk.show_semantic_presentation(current) and bubbles.size() == 3

	var invalid: Dictionary = current.duplicate(true)
	invalid["schema"] = "unknown"
	var rejected_schema: bool = not sdk.show_semantic_presentation(invalid)
	invalid = current.duplicate(true)
	invalid["text"] = "<script>bad</script>"
	var rejected_markup: bool = not sdk.show_semantic_presentation(invalid)
	invalid = current.duplicate(true)
	invalid["durationMs"] = 25000
	var rejected_duration: bool = not sdk.show_semantic_presentation(invalid)
	invalid = current.duplicate(true)
	invalid["text"] = ""
	var rejected_empty: bool = not sdk.show_semantic_presentation(invalid)
	invalid = current.duplicate(true)
	invalid["locale"] = "unknown"
	var rejected_locale: bool = not sdk.show_semantic_presentation(invalid)
	var no_spurious_event: bool = bubbles.size() == 3

	var ok: bool = passed and existing_bubble_path and json_roundtrip and suppressed_stale \
		and switched_character and rejected_schema and rejected_markup \
		and rejected_duration and rejected_empty and rejected_locale and no_spurious_event
	print("[SemanticPresenterSDK] path=", existing_bubble_path,
		" stale=", suppressed_stale,
		" switch=", switched_character,
		" validation=", rejected_schema and rejected_markup and rejected_duration \
			and rejected_empty and rejected_locale,
		" ok=", ok)
	holder.free()
	quit(0 if ok else 1)
