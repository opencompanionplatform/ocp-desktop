extends SceneTree
## Regression: signed Skill manifests commonly point to SKILL.md, not JSON.
## Only ZIP manifest.json may select the repository; native trust remains required.
const Download = preload("res://scripts/runtime_v3/services/cloud_download_service.gd")

func _initialize() -> void:
	call_deferred("_run")

func _write_fixture(filename: String, package_id: String, version: String, package_type: String, entry_path: String) -> String:
	var path := ProjectSettings.globalize_path("user://" + filename)
	var writer := ZIPPacker.new()
	assert(writer.open(path) == OK)
	assert(writer.start_file("manifest.json") == OK)
	var header := JSON.stringify({
		"manifestVersion": "0.1",
		"id": package_id,
		"type": package_type,
		"version": version,
		"entry": entry_path
	})
	assert(writer.write_file(header.to_utf8_buffer()) == OK)
	assert(writer.close_file() == OK)
	assert(writer.start_file(entry_path) == OK)
	var data := "# Translator\nThis Skill uses Markdown as its entry."
	assert(writer.write_file(data.to_utf8_buffer()) == OK)
	assert(writer.close_file() == OK)
	assert(writer.close() == OK)
	return path

func _run() -> void:
	var svc := Download.new()
	var skill := _write_fixture("s5-skill-manifest-regression.ocp", "skill.thai-english-translator", "1.0.0", "skill", "assets/skill/SKILL.md")
	var character := _write_fixture("s5-character-manifest-regression.ocp", "character.bible", "1.0.0", "character", "assets/character.json")
	var invalid := _write_fixture("s5-invalid-manifest-regression.ocp", "skill.mismatch", "1.0.0", "mystery", "assets/skill/SKILL.md")
	# The previous character-oriented reader expected JSON at SKILL.md and
	# defaulted to characters. Inspect only the archive manifest instead.
	var ok: bool = svc._archive_package_type(skill, "skill.thai-english-translator", "1.0.0") == "skill"
	ok = ok and svc._archive_package_type(character, "character.bible", "1.0.0") == "character"
	ok = ok and svc._archive_package_type(invalid, "skill.mismatch", "1.0.0").is_empty()
	ok = ok and svc._archive_package_type(skill, "skill.different", "1.0.0").is_empty()
	ok = ok and svc._archive_package_type(skill, "skill.thai-english-translator", "2.0.0").is_empty()
	print("[S5-SKILL-MANIFEST] markdown_entry_routed_to_skills=", svc._archive_package_type(skill, "skill.thai-english-translator", "1.0.0") == "skill", " mismatched_identity_denied=", svc._archive_package_type(skill, "skill.different", "1.0.0").is_empty(), " ok=", ok)
	for path in [skill, character, invalid]:
		DirAccess.remove_absolute(path)
	svc.free()
	quit(0 if ok else 8)
