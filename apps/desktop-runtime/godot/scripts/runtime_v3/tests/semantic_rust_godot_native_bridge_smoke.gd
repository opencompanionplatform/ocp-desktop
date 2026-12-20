extends SceneTree

## Rust-generated ocp.presentation/1 -> Godot SDK -> existing Event Bus
## -> NativeHostLifecycle -> native bubble-request JSON file contract.
## Contract E2E only; does not install/use a production Agent event producer.
const ContextScript = preload("res://scripts/runtime_v3/core/runtime_context.gd")
const BusScript = preload("res://scripts/runtime_v3/core/runtime_event_bus.gd")
const SDKScript = preload("res://scripts/runtime_v3/sdk/runtime_sdk.gd")
const LifecycleScript = preload("res://scripts/runtime_v3/services/native_host_lifecycle.gd")

func _initialize() -> void:
	call_deferred("_run")

func _native_file(path: String) -> Dictionary:
	if not FileAccess.file_exists(path):
		return {}
	var value: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	return value if value is Dictionary else {}

func _run() -> void:
	var fixture_path: String = OS.get_environment("OCP_SEMANTIC_E2E_FIXTURE")
	if fixture_path.is_empty() or not FileAccess.file_exists(fixture_path):
		push_error("Rust-generated fixture missing")
		quit(2)
		return
	var values: Variant = JSON.parse_string(FileAccess.get_file_as_string(fixture_path))
	if not (values is Dictionary) or values.get("schema", "") != "ocp.semantic-bridge-fixture/1":
		push_error("Rust fixture schema invalid")
		quit(3)
		return

	var holder := Node.new()
	get_root().add_child(holder)
	var context := ContextScript.new()
	var bus := BusScript.new()
	var sdk := SDKScript.new()
	var lifecycle := LifecycleScript.new()
	for node in [context, bus, sdk, lifecycle]:
		holder.add_child(node)
	sdk.configure(context, bus, null)
	lifecycle.configure(context, bus)
	context.update_runtime_config({"native_presentation_enabled": true})
	context.update_settings({"show_bubbles": true})
	context.update_character({"id": "character.nene", "name": "Nene"})

	var bubble_file: String = ProjectSettings.globalize_path("user://semantic_bridge_native_fixture.json")
	DirAccess.remove_absolute(bubble_file)
	lifecycle.bubble_path = bubble_file
	lifecycle.host_token = "test-token-no-privileges"
	bus.subscribe(&"bubble.requested", Callable(lifecycle, "_on_bubble_requested"))

	var nene_value: Variant = values.get("nene", null)
	var zhang_value: Variant = values.get("zhang", null)
	if not (nene_value is Dictionary) or not (zhang_value is Dictionary):
		push_error("Missing Rust-produced bubble records")
		holder.free()
		quit(4)
		return

	var nene: Dictionary = nene_value
	var zhang: Dictionary = zhang_value
	var first: bool = sdk.show_semantic_presentation(nene)
	var native_nene: Dictionary = _native_file(bubble_file)
	var native_valid: bool = first and native_nene.get("status", "") == "bubble-request" \
		and str(native_nene.get("text", "")).contains("10 นาที") \
		and int(native_nene.get("duration_ms", 0)) == 4600 \
		and native_nene.get("bubble_style", "") != ""

	context.update_character({"id": "character.zhang", "name": "Zhang"})
	var stale_blocked: bool = not sdk.show_semantic_presentation(nene)
	var current: bool = sdk.show_semantic_presentation(zhang)
	var native_zhang: Dictionary = _native_file(bubble_file)
	var switched: bool = current and native_zhang.get("status", "") == "bubble-request" \
		and str(native_zhang.get("text", "")).contains("10 minutes") \
		and not str(native_zhang.get("text", "")).contains("10 นาที")

	lifecycle._on_bubble_requested({
		"source": "semantic-presenter", "characterId": "character.nene",
		"text": "stale from previous Character", "durationMs": 4600
	})
	var after_stale: Dictionary = _native_file(bubble_file)
	var native_stale_blocked: bool = after_stale.get("sequence", -1) == native_zhang.get("sequence", -2)
	var ok: bool = native_valid and stale_blocked and switched and native_stale_blocked
	print("[SemanticRustGodotNativeE2E] native=", native_valid, 
		" switch=", switched, " sdk_stale=", stale_blocked,
		" native_stale=", native_stale_blocked, " ok=", ok)
	DirAccess.remove_absolute(bubble_file)
	holder.free()
	quit(0 if ok else 1)
