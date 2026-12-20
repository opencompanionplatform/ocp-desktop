extends RefCounted
## Local embedded Bible repair eligibility, not Store trust. A caller must
## separately establish that native verification classifies the target as local.
const ZipPath = preload("res://scripts/runtime/packages/ocp_zip_path_util.gd")
const ID := "character.bible"
const VERSION := "1.0.0"
const MAX_JSON_BYTES := 4 * 1024 * 1024
const MAX_ASSETS := 1024

static func inspect(root_path: String, canceled: Callable = Callable()) -> String:
	if not DirAccess.dir_exists_absolute(root_path):
		return "unknown"
	if _has_link(root_path):
		return "unknown"
	var manifest_result := _read_json(root_path.path_join("manifest.json"))
	if manifest_result["status"] != "valid":
		return manifest_result["status"]
	var manifest: Dictionary = manifest_result["value"]
	var id := str(manifest.get("packageId", manifest.get("id", "")))
	var version := str(manifest.get("version", ""))
	var kind := str(manifest.get("type", ""))
	# A different valid identity or a possible managed package is never ours
	# to repair. An incomplete/corrupted Bible manifest is repairable.
	if (not id.is_empty() and id != ID) or (not version.is_empty() and version != VERSION) or (not kind.is_empty() and kind != "character"):
		return "unknown"
	if id.is_empty() or version.is_empty() or kind.is_empty():
		return "invalid"
	var entry_path := str(manifest.get("entry", ""))
	if not ZipPath.is_safe_relative_path(entry_path):
		return "invalid"
	var entry_result := _read_json(root_path.path_join(ZipPath.normalize(entry_path)))
	if entry_result["status"] != "valid":
		return entry_result["status"]
	var entry: Dictionary = entry_result["value"]
	var sprites: Variant = entry.get("sprites")
	var animations: Variant = entry.get("animations")
	if not sprites is Array or sprites.is_empty() or not animations is Dictionary or animations.is_empty():
		return "invalid"
	var assets: Variant = manifest.get("assets")
	if not assets is Array or assets.is_empty():
		return "unknown"
	if assets.size() > MAX_ASSETS:
		return "unknown"
	var declared := {}
	var has_unknown := false
	for item in assets:
		if canceled.is_valid() and bool(canceled.call()):
			return "unknown"
		if not item is Dictionary:
			return "invalid"
		var relative := str(item.get("path", ""))
		if not ZipPath.is_safe_relative_path(relative):
			return "invalid"
		relative = ZipPath.normalize(relative)
		if declared.has(relative):
			return "invalid"
		declared[relative] = true
		var asset := root_path.path_join(relative)
		if _has_link(asset):
			return "unknown"
		if not FileAccess.file_exists(asset):
			return "invalid"
		var expected := str(item.get("sha256", "")).strip_edges().to_lower()
		if expected.length() != 64:
			has_unknown = true
			continue
		var actual := FileAccess.get_sha256(asset)
		if actual.is_empty():
			return "unknown"
		if actual != expected:
			return "invalid"
	if not declared.has(ZipPath.normalize(entry_path)):
		has_unknown = true
	for sprite in sprites:
		if not sprite is Dictionary:
			return "invalid"
		var relative := str(sprite.get("path", ""))
		if not ZipPath.is_safe_relative_path(relative):
			return "invalid"
		relative = ZipPath.normalize(relative)
		var sprite_path := root_path.path_join(relative)
		if _has_link(sprite_path):
			return "unknown"
		if not FileAccess.file_exists(sprite_path):
			return "invalid"
		if not declared.has(relative):
			has_unknown = true
	return "unknown" if has_unknown else "valid"

static func _read_json(path: String) -> Dictionary:
	if _has_link(path):
		return {"status": "unknown"}
	if not FileAccess.file_exists(path):
		return {"status": "invalid"}
	var file := FileAccess.open(path, FileAccess.READ)
	if file == null:
		return {"status": "unknown"}
	if file.get_length() > MAX_JSON_BYTES:
		file.close()
		return {"status": "unknown"}
	var length := file.get_length()
	var bytes := file.get_buffer(length)
	file.close()
	if bytes.size() != length:
		return {"status": "unknown"}
	var parsed: Variant = JSON.parse_string(bytes.get_string_from_utf8())
	if not parsed is Dictionary:
		return {"status": "invalid"}
	return {"status": "valid", "value": parsed}

static func _has_link(path: String) -> bool:
	# Never traverse a linked package member or directory during repair.
	var current := ProjectSettings.globalize_path(path)
	while current != current.get_base_dir() and not current.is_empty():
		var parent := DirAccess.open(current.get_base_dir())
		if parent != null and parent.is_link(current.get_file()):
			return true
		current = current.get_base_dir()
	return false
