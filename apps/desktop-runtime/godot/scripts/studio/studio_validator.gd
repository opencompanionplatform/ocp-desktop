extends RefCounted
class_name StudioValidator
## Performs validation checks on a StudioProject instance.
## Estimates uncompressed RGBA sprite memory without decoding duplicate textures.

const MAX_SHEET_EDGE_PX := 8192
const MAX_TOTAL_SPRITE_BYTES := 256 * 1024 * 1024
const RECOMMENDED_TOTAL_SPRITE_BYTES := 128 * 1024 * 1024

const StudioProjectClass = preload("res://scripts/studio/studio_project.gd")

static func validate(project: StudioProjectClass) -> Dictionary:
	var has_identity: bool = !project.character_name.strip_edges().is_empty() and \
							 !project.package_id.strip_edges().is_empty() and \
							 !project.version.strip_edges().is_empty()

	var has_artwork: bool = !project.sheets.is_empty()
	var has_grid: bool = has_artwork
	var image_dimensions_valid := has_artwork
	var estimated_sprite_bytes := 0
	var sheet_count := project.sheets.size()
	var warnings: Array[String] = []
	for sheet_value in project.sheets:
		if not (sheet_value is Dictionary):
			has_grid = false
			image_dimensions_valid = false
			continue
		var sheet: Dictionary = sheet_value
		var image_value: Variant = sheet.get("image")
		if not (image_value is Image):
			has_grid = false
			image_dimensions_valid = false
			continue
		var sheet_image: Image = image_value
		var width := sheet_image.get_width()
		var height := sheet_image.get_height()
		var fw := int(sheet.get("fw", 0))
		var fh := int(sheet.get("fh", 0))
		if width <= 0 or height <= 0 or width > MAX_SHEET_EDGE_PX or height > MAX_SHEET_EDGE_PX:
			image_dimensions_valid = false
		if fw <= 0 or fh <= 0 or fw > width or fh > height or width % maxi(fw, 1) != 0 or height % maxi(fh, 1) != 0:
			has_grid = false
		estimated_sprite_bytes += width * height * 4
	var sprite_budget_ok := image_dimensions_valid and estimated_sprite_bytes <= MAX_TOTAL_SPRITE_BYTES
	if not image_dimensions_valid and has_artwork:
		warnings.append("Sprite sheet dimensions invalid or exceed %d px." % MAX_SHEET_EDGE_PX)
	if estimated_sprite_bytes > MAX_TOTAL_SPRITE_BYTES:
		warnings.append("Sprite memory estimate exceeds the %d MiB import limit." % (MAX_TOTAL_SPRITE_BYTES / (1024 * 1024)))
	elif estimated_sprite_bytes > RECOMMENDED_TOTAL_SPRITE_BYTES:
		warnings.append("Sprite memory estimate is over the recommended %d MiB budget." % (RECOMMENDED_TOTAL_SPRITE_BYTES / (1024 * 1024)))

	var has_idle: bool = project.animations.has("idle") and \
						 !project.animations["idle"].get("frames", []).is_empty()
	var has_attribution: bool = !project.creator_artist.strip_edges().is_empty() and \
								 !project.license.strip_edges().is_empty()
	var has_preview: bool = has_idle
	var can_build: bool = has_identity and has_artwork and has_grid and has_idle and has_attribution and sprite_budget_ok
	return {
		"identity": has_identity,
		"artwork": has_artwork,
		"grid": has_grid,
		"animations": has_idle,
		"idle": has_idle,
		"attribution": has_attribution,
		"preview": has_preview,
		"sheet_count": sheet_count,
		"sprite_estimated_bytes": estimated_sprite_bytes,
		"sprite_budget_ok": sprite_budget_ok,
		"performance_warnings": warnings,
		"can_build": can_build
	}
