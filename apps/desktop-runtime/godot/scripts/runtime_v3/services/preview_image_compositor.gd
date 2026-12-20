extends RefCounted
## Detached image-only operations; no scene objects, service calls or GPU textures.
const EFFECT_PREVIEW_OUTPUT_SIZE := Vector2i(512, 320)
const MAX_PREVIEW_PNG_BYTES := 196_608
const MAX_PREVIEW_BASE64_LENGTH := 262_144

static func render(job: Dictionary) -> Dictionary:
	var started := Time.get_ticks_usec()
	var character_image: Image = job.get("character_image") as Image
	if character_image == null:
		var bytes := Marshalls.base64_to_raw(str(job.get("character_encoded", "")))
		if bytes.is_empty():
			return {}
		character_image = Image.new()
		if character_image.load_png_from_buffer(bytes) != OK or character_image.is_empty() or character_image.get_size() != job.get("character_size", Vector2i.ZERO):
			return {}
		character_image.convert(Image.FORMAT_RGBA8)
	var decode_done := Time.get_ticks_usec()
	var geometry: Dictionary = job["geometry"]
	var display_transform: Dictionary = job["display_transform"]
	var layers: Array[Dictionary] = []
	for layer in job["layers"]:
		layers.append(layer)
	var output := Image.create(EFFECT_PREVIEW_OUTPUT_SIZE.x, EFFECT_PREVIEW_OUTPUT_SIZE.y, false, Image.FORMAT_RGBA8)
	output.fill(Color.TRANSPARENT)
	layers.sort_custom(func(a: Dictionary, b: Dictionary) -> bool: return int(a.get("z", 0)) < int(b.get("z", 0)))
	for layer in layers:
		if int(layer.get("z", 0)) >= 0:
			continue
		_blend_runtime_image_to_preview(
			output,
			layer.get("image") as Image,
			layer.get("position", Vector2i.ZERO) as Vector2i,
			display_transform
		)

	var rendered_character := character_image.duplicate()
	var source_crop_size: Vector2 = geometry.get("source_crop_size", Vector2(character_image.get_size()))
	var runtime_scale := float(geometry.get("runtime_scale", 1.0))
	rendered_character.resize(
		maxi(1, int(round(source_crop_size.x * runtime_scale))),
		maxi(1, int(round(source_crop_size.y * runtime_scale))),
		Image.INTERPOLATE_LANCZOS
	)
	_blend_runtime_image_to_preview(
		output,
		rendered_character,
		geometry.get("character_position", Vector2i.ZERO) as Vector2i,
		display_transform
	)

	for layer in layers:
		if int(layer.get("z", 0)) < 0:
			continue
		_blend_runtime_image_to_preview(
			output,
			layer.get("image") as Image,
			layer.get("position", Vector2i.ZERO) as Vector2i,
			display_transform
		)

	# The output frame is 512x320, but only its central character/FX envelope
	# is visible. Remove transparent framing pixels *after* safe compositing so
	# CSS can use more of the available Preview height without clipping FX.
	# Use the same reference+all-enabled-FX envelope in both tabs to avoid zoom
	# jumps when switching Animation / Effects.
	var cropped := _crop_preview_content(output, display_transform)
	var qa_composite := Time.get_ticks_usec()
	var encoded := _encode_preview_canvas(cropped)
	if not encoded.is_empty():
		encoded["decode_ms"] = (decode_done - started) / 1000.0
		encoded["composite_ms"] = (qa_composite - decode_done) / 1000.0
		encoded["encode_ms"] = (Time.get_ticks_usec() - qa_composite) / 1000.0
	return encoded


static func _blend_runtime_image_to_preview(
	target: Image,
	source: Image,
	runtime_destination: Vector2i,
	display_transform: Dictionary
) -> void:
	if target == null or target.is_empty() or source == null or source.is_empty():
		return
	var display_scale := maxf(0.001, float(display_transform.get("scale", 1.0)))
	var display_origin: Vector2 = display_transform.get("origin", Vector2.ZERO)
	var projected := source.duplicate()
	projected.resize(
		maxi(1, int(round(float(source.get_width()) * display_scale))),
		maxi(1, int(round(float(source.get_height()) * display_scale))),
		Image.INTERPOLATE_LANCZOS
	)
	var projected_destination := display_origin + Vector2(runtime_destination) * display_scale
	_blend_preview_image(
		target,
		projected,
		Vector2i(
			int(round(projected_destination.x)),
			int(round(projected_destination.y))
		)
	)

static func _blend_preview_image(target: Image, source: Image, destination: Vector2i) -> void:
	if source == null or source.is_empty():
		return
	var target_bounds := Rect2i(Vector2i.ZERO, target.get_size())
	var placed := Rect2i(destination, source.get_size())
	var clipped := placed.intersection(target_bounds)
	if clipped.size.x <= 0 or clipped.size.y <= 0:
		return
	var source_offset := clipped.position - placed.position
	target.blend_rect(source, Rect2i(source_offset, clipped.size), clipped.position)

static func _crop_preview_content(canvas: Image, display_transform: Dictionary) -> Image:
	if canvas == null or canvas.is_empty():
		return canvas
	var visible := canvas.get_used_rect()
	if visible.size.x <= 0 or visible.size.y <= 0:
		return canvas
	var bounds: Rect2 = display_transform.get("frameBounds", Rect2())
	var content_rect := visible
	if bounds.size.x > 0.0 and bounds.size.y > 0.0:
		var scale := float(display_transform.get("scale", 1.0))
		var origin: Vector2 = display_transform.get("origin", Vector2.ZERO)
		var projected := Rect2(origin + bounds.position * scale, bounds.size * scale)
		var min_x := floori(projected.position.x)
		var min_y := floori(projected.position.y)
		var max_x := ceili(projected.end.x)
		var max_y := ceili(projected.end.y)
		var stable_rect := Rect2i(min_x, min_y, maxi(1, max_x - min_x), maxi(1, max_y - min_y))
		content_rect = content_rect.merge(stable_rect)
	var padding := 12
	var x0 := maxi(0, content_rect.position.x - padding)
	var y0 := maxi(0, content_rect.position.y - padding)
	var x1 := mini(canvas.get_width(), content_rect.end.x + padding)
	var y1 := mini(canvas.get_height(), content_rect.end.y + padding)
	var aperture := Rect2i(x0, y0, maxi(1, x1 - x0), maxi(1, y1 - y0))
	if aperture.size.x >= canvas.get_width() and aperture.size.y >= canvas.get_height():
		return canvas
	return canvas.get_region(aperture)

static func _encode_preview_canvas(canvas: Image) -> Dictionary:
	if canvas == null or canvas.is_empty():
		return {}
	var qa_profile := OS.get_environment("OCP_QA_BRIDGE_TRACE") == "1"
	var qa_start := Time.get_ticks_usec() if qa_profile else 0
	var png_bytes := canvas.save_png_to_buffer()
	if png_bytes.size() > MAX_PREVIEW_PNG_BYTES:
		_downscale_preview_for_transport(canvas, Vector2i(448, 280))
		png_bytes = canvas.save_png_to_buffer()
	if png_bytes.is_empty() or png_bytes.size() > MAX_PREVIEW_PNG_BYTES:
		_downscale_preview_for_transport(canvas, Vector2i(384, 240))
		png_bytes = canvas.save_png_to_buffer()
	if png_bytes.is_empty() or png_bytes.size() > MAX_PREVIEW_PNG_BYTES:
		_downscale_preview_for_transport(canvas, Vector2i(320, 200))
		png_bytes = canvas.save_png_to_buffer()
	if png_bytes.is_empty() or png_bytes.size() > MAX_PREVIEW_PNG_BYTES:
		return {}
	var qa_png := Time.get_ticks_usec() if qa_profile else 0
	var encoded := Marshalls.raw_to_base64(png_bytes)
	if qa_profile:
		print("[PreviewEncodeQA] png_ms=%.3f base64_ms=%.3f bytes=%d" % [(qa_png-qa_start)/1000.0, (Time.get_ticks_usec()-qa_png)/1000.0, png_bytes.size()])
	if encoded.is_empty() or encoded.length() > MAX_PREVIEW_BASE64_LENGTH:
		return {}
	return {
		"encoded": encoded,
		"width": canvas.get_width(),
		"height": canvas.get_height(),
	}

static func _downscale_preview_for_transport(image: Image, target_size: Vector2i) -> void:
	if image == null or image.is_empty() or target_size.x <= 0 or target_size.y <= 0:
		return
	var ratio := minf(
		float(target_size.x) / float(image.get_width()),
		float(target_size.y) / float(image.get_height())
	)
	if ratio >= 1.0:
		return
	image.resize(
		maxi(1, int(round(float(image.get_width()) * ratio))),
		maxi(1, int(round(float(image.get_height()) * ratio))),
		Image.INTERPOLATE_LANCZOS
	)
