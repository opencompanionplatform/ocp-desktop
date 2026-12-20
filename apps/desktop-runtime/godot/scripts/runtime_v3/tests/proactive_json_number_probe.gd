extends SceneTree
func _initialize() -> void:
	var decoded: Variant = JSON.parse_string('{"minutes":30,"start":1320,"end":420}')
	if not decoded is Dictionary:
		push_error("PROBE_FAILED_JSON")
		quit(1)
		return
	var values: Dictionary = decoded
	print("JSON_NUMBER_TYPES=",typeof(values.get("minutes")),",",typeof(values.get("start")),",",typeof(values.get("end")))
	print("TYPE_INT=",TYPE_INT," TYPE_FLOAT=",TYPE_FLOAT)
	quit(0)
