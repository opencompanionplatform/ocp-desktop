extends SceneTree

const SettingsServiceScript = preload("res://scripts/runtime_v3/services/settings_service.gd")

func _initialize() -> void:
	var service = SettingsServiceScript.new()
	var legacy: Dictionary = service.migrate_presentation_defaults({"progression_aura_enabled": true})
	var migrated_off: bool = not bool(legacy.get("progression_aura_enabled", true)) \
		and int(legacy.get("presentation_defaults_version", 0)) == service.PRESENTATION_DEFAULTS_VERSION
	var opted_in: Dictionary = service.migrate_presentation_defaults({
		"progression_aura_enabled": true,
		"presentation_defaults_version": service.PRESENTATION_DEFAULTS_VERSION,
	})
	var explicit_choice_preserved: bool = bool(opted_in.get("progression_aura_enabled", false))
	var fresh: Dictionary = service.migrate_presentation_defaults({})
	var fresh_off: bool = not bool(fresh.get("progression_aura_enabled", true))
	var legacy_shell: Dictionary = service.normalize_shell_contract_settings({"theme_preset": "auto", "language": "th-TH"})
	var legacy_shell_normalized: bool = legacy_shell.get("theme_preset", "") == "solid" \
		and legacy_shell.get("language", "") == "th"
	var english_shell: Dictionary = service.normalize_shell_contract_settings({"theme_preset": "glass", "language": "en-US"})
	var english_shell_normalized: bool = english_shell.get("theme_preset", "") == "glass" \
		and english_shell.get("language", "") == "en"
	var ok: bool = migrated_off and explicit_choice_preserved and fresh_off and legacy_shell_normalized and english_shell_normalized
	print("[PRESENTATION-DEFAULTS] migrated_off=", migrated_off, " explicit_preserved=", explicit_choice_preserved, " fresh_off=", fresh_off, " legacy_shell_normalized=", legacy_shell_normalized, " english_shell_normalized=", english_shell_normalized, " ok=", ok)
	quit(0 if ok else 1)
