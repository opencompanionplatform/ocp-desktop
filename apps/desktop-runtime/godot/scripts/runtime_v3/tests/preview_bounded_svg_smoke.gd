extends SceneTree

const Service = preload("res://scripts/runtime_v3/services/character_service.gd")
const Budget = preload("res://scripts/runtime_v3/services/preview_decode_budget.gd")
const Svg = preload("res://scripts/runtime_v3/services/preview_svg_budget.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	OS.set_environment("OCP_PREVIEW_PAYLOAD_DISK_CACHE", "0")
	var dir := "user://g4-svg-preview"
	DirAccess.make_dir_recursive_absolute(dir)
	var service := Service.new()
	root.add_child(service)
	var info := {"packageId": "character.svg-budget-fixture", "version": "1.0.0"}
	var entry := {"sprites": [{"id": "idle", "path": "sheet.svg", "frameSize": [2,2]}], "animations": {"idle": {"sprite": "idle", "frames": [0], "fps": 8, "loop": true}}}
	var prepared := {"ok": true, "package_root": dir, "entry": entry, "managed": false}
	var svg := '<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#ff0000"/></svg>'
	var file := FileAccess.open(dir.path_join("sheet.svg"), FileAccess.WRITE)
	file.store_string(svg)
	file.close()
	var actual := service.build_preview_animation_payload(info, "idle", prepared)
	var source_image := Image.new()
	var legacy_ok := source_image.load_svg_from_buffer(svg.to_utf8_buffer()) == OK
	var frame_bytes := Marshalls.base64_to_raw(str(actual.get("encoded_frames", [""])[0]))
	var rendered := Image.new()
	var decoded := rendered.load_png_from_buffer(frame_bytes) == OK
	var parity := legacy_ok and decoded and rendered.get_size() == source_image.get_size() and rendered.get_data() == source_image.get_data()
	var positive := [
		svg,
		'<svg viewBox="0 0 32 32"><g transform="translate(1 1)"><path d="M0 0 L10 0 L10 10 Z" style="fill:#123456;stroke:none"/></g></svg>',
		'<?xml version="1.0" encoding="UTF-8"?><svg width="16px" height="16px"><circle cx="8" cy="8" r="4" fill="blue"/></svg>',
	]
	var good := 0
	for vector in positive:
		var budget := Budget.check(vector.to_utf8_buffer(), "svg", [])
		if bool(budget.get("ok", false)):
			var image := Image.new()
			if image.load_svg_from_buffer(budget["svg_bytes"]) == OK and image.get_size() == budget["atlas"]:
				good += 1
			else:
				print("[SvgFixture] decode mismatch ", vector)
		else:
			print("[SvgFixture] rejected ", budget)
	var negative := [
		'<svg width="99999" height="2"><rect width="2" height="2"/></svg>',
		'<svg width="4096" height="4096"/>',
		'<svg width="2" height="2" viewBox="0 0 0.00001 1"/>',
		'<svg width="2" height="2"><image href="https://example.invalid/image.png"/></svg>',
		'<svg width="2" height="2"><script>bad</script></svg>',
		'<svg width="2" height="2"><rect filter="url(#f)"/></svg>',
		'<svg width="2" height="2"><rect fill="url(https://example.invalid/a)"/></svg>',
		'<svg width="2" height="2"><use href="#recursive"/></svg>',
		'<!DOCTYPE svg [<!ENTITY a "xx">]><svg width="2" height="2"/>',
		'<svg width="2" height="2"><rect width="2" height="2" transform="scale(1000)"/></svg>',
		'<svg width="2" height="2"><path d="M0 0 L1e99 2"/></svg>',
		'<svg width="2" height="2"><g>'.repeat(9) + '</g></svg>'.repeat(9),
		'<svg width="2" height="2">' + '<rect width="2" height="2"/>'.repeat(257) + '</svg>',
		'<svg width="2" height="2"><rect></svg>',
		'<svg width="2" height="2"/><svg width="2" height="2"/>',
		'<svg width="2" height="2" width="4"/>',
	]
	var denied := 0
	for vector in negative:
		var result := Budget.check(vector.to_utf8_buffer(), "svg", [])
		if not bool(result.get("ok", true)) and str(result.get("error", "")).contains("PNG or WebP"):
			denied += 1
		else:
			print("[SvgFixture] unexpected acceptance ", vector.substr(0, 120), " ", result)
	var ok: bool = bool(actual.get("ok", false)) and parity and good == positive.size() and denied == negative.size()
	print("[BoundedSvgPreview] service=", actual.get("ok", false), " pixel_parity=", parity, " positive=", good, "/", positive.size(), " rejected=", denied, "/", negative.size(), " ok=", ok)
	quit(0 if ok else 1)
