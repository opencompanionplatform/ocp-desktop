extends SceneTree

const StudioProjectScript = preload("res://scripts/studio/studio_project.gd")
const StudioValidatorScript = preload("res://scripts/studio/studio_validator.gd")

func _initialize() -> void:
	var project = StudioProjectScript.new()
	project.creator_artist = "QA creator"
	project.animations["idle"] = {"sprite": "idle", "frames": [0], "fps": 2.0, "loop": true}
	project.sheets = [{"id": "idle", "image": Image.create(128, 128, false, Image.FORMAT_RGBA8), "fw": 32, "fh": 32}]
	var ok: Dictionary = StudioValidatorScript.validate(project)
	assert(ok.can_build)
	assert(ok.grid)
	assert(ok.sprite_budget_ok)
	assert(ok.sprite_estimated_bytes == 128 * 128 * 4)
	var wrong_grid = project.sheets[0].duplicate()
	wrong_grid["fw"] = 30
	project.sheets = [wrong_grid]
	var invalid: Dictionary = StudioValidatorScript.validate(project)
	assert(not invalid.grid)
	assert(not invalid.can_build)
	project.sheets = [{"id": "giant", "image": Image.create(8192, 8192, false, Image.FORMAT_RGBA8), "fw": 64, "fh": 64}]
	var giant: Dictionary = StudioValidatorScript.validate(project)
	assert(giant.sprite_estimated_bytes == 256 * 1024 * 1024)
	assert(giant.sprite_budget_ok)
	project.sheets.append({"id": "extra", "image": Image.create(128, 128, false, Image.FORMAT_RGBA8), "fw": 32, "fh": 32})
	var over: Dictionary = StudioValidatorScript.validate(project)
	assert(not over.sprite_budget_ok)
	assert(not over.can_build)
	assert(over.performance_warnings.size() > 0)
	print("STUDIO_PERFORMANCE_BUDGET_SMOKE=PASS")
	quit(0)
