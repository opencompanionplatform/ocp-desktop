extends RefCounted
## Conservative per-job working set estimate. Does not bound OS/codec internals.
const SvgBudget = preload("res://scripts/runtime_v3/services/preview_svg_budget.gd")
const MAX_FILE_BYTES := 32 * 1024 * 1024
const MAX_ATLAS_PIXELS := 16 * 1024 * 1024
const MAX_ATLAS_DIMENSION := 16384
const MAX_FRAME_PIXELS := 4 * 1024 * 1024
const MAX_WORKING_BYTES := 320 * 1024 * 1024

static func _be32(data: PackedByteArray, offset: int) -> int:
	return (int(data[offset]) << 24) | (int(data[offset+1]) << 16) | (int(data[offset+2]) << 8) | int(data[offset+3])

static func _tag(data: PackedByteArray, offset: int, length: int) -> String:
	return data.slice(offset, offset + length).get_string_from_ascii()

static func _le24(data: PackedByteArray, offset: int) -> int:
	return int(data[offset]) | (int(data[offset+1]) << 8) | (int(data[offset+2]) << 16)

static func dimensions(data: PackedByteArray, extension: String) -> Vector2i:
	# Reject before passing compressed bytes to the image decoder.
	match extension:
		"png":
			if data.size() < 33 or data.slice(0, 8) != PackedByteArray([137,80,78,71,13,10,26,10]) or _be32(data, 8) != 13 or _tag(data, 12, 4) != "IHDR":
				return Vector2i.ZERO
			var w := _be32(data, 16)
			var h := _be32(data, 20)
			if w > MAX_ATLAS_PIXELS or h > MAX_ATLAS_PIXELS:
				return Vector2i.ZERO
			return Vector2i(w, h)
		"webp":
			return _webp_dimensions(data)
		"jpg", "jpeg":
			return _jpeg_dimensions(data)
		"bmp":
			if data.size() < 54 or _tag(data, 0, 2) != "BM" or data.decode_u32(14) < 40 or data.decode_u32(30) not in [0, 1, 2, 3]:
				return Vector2i.ZERO
			var w := data.decode_s32(18)
			var h := absi(data.decode_s32(22))
			if w > MAX_ATLAS_PIXELS or h > MAX_ATLAS_PIXELS:
				return Vector2i.ZERO
			return Vector2i(w, h)
		"tga":
			if data.size() < 18:
				return Vector2i.ZERO
			return Vector2i(data.decode_u16(12), data.decode_u16(14))
		"svg":
			var prepared := SvgBudget.prepare(data)
			return prepared.get("dimensions", Vector2i.ZERO)
	return Vector2i.ZERO

static func _webp_dimensions(data: PackedByteArray) -> Vector2i:
	if data.size() < 20 or _tag(data, 0, 4) != "RIFF" or _tag(data, 8, 4) != "WEBP" or int(data.decode_u32(4)) + 8 != data.size():
		return Vector2i.ZERO
	var canvas := Vector2i.ZERO
	var raster := Vector2i.ZERO
	var pos := 12
	var chunk_count := 0
	while pos + 8 <= data.size():
		chunk_count += 1
		if chunk_count > 1024:
			return Vector2i.ZERO
		var kind := _tag(data, pos, 4)
		var size := int(data.decode_u32(pos + 4))
		var start := pos + 8
		if size > data.size() - start:
			return Vector2i.ZERO
		match kind:
			"VP8X":
				if size != 10 or canvas != Vector2i.ZERO or (data[start] & 2) != 0:
					return Vector2i.ZERO
				canvas = Vector2i(1 + _le24(data, start + 4), 1 + _le24(data, start + 7))
			"VP8 ":
				if size < 10 or raster != Vector2i.ZERO or data.slice(start + 3, start + 6) != PackedByteArray([157, 1, 42]):
					return Vector2i.ZERO
				raster = Vector2i(data.decode_u16(start + 6) & 16383, data.decode_u16(start + 8) & 16383)
			"VP8L":
				if size < 5 or raster != Vector2i.ZERO or data[start] != 47:
					return Vector2i.ZERO
				var bits := data.decode_u32(start + 1)
				raster = Vector2i(1 + (bits & 16383), 1 + ((bits >> 14) & 16383))
			"ANIM", "ANMF":
				return Vector2i.ZERO
		pos = start + size + (size & 1)
	if pos != data.size() or raster.x <= 0 or raster.y <= 0 or (canvas != Vector2i.ZERO and canvas != raster):
		return Vector2i.ZERO
	return raster

static func _jpeg_dimensions(data: PackedByteArray) -> Vector2i:
	if data.size() < 4 or data[0] != 255 or data[1] != 216:
		return Vector2i.ZERO
	var pos := 2
	var found := Vector2i.ZERO
	var segment_count := 0
	while pos < data.size():
		segment_count += 1
		if segment_count > 4096:
			return Vector2i.ZERO
		if data[pos] != 255:
			return Vector2i.ZERO
		while pos < data.size() and data[pos] == 255:
			pos += 1
		if pos >= data.size():
			return Vector2i.ZERO
		var marker := int(data[pos])
		pos += 1
		if marker == 218:
			return found
		if pos + 2 > data.size():
			return Vector2i.ZERO
		var size := (int(data[pos]) << 8) | int(data[pos+1])
		if size < 2 or size > data.size() - pos:
			return Vector2i.ZERO
		if marker in [192, 193, 194]:
			if size < 8 or found != Vector2i.ZERO or data[pos+2] != 8:
				return Vector2i.ZERO
			found = Vector2i((int(data[pos+5]) << 8) | int(data[pos+6]), (int(data[pos+3]) << 8) | int(data[pos+4]))
		elif marker in [195, 197, 198, 199, 201, 202, 203, 205, 206, 207]:
			return Vector2i.ZERO
		pos += size
	return Vector2i.ZERO

static func check(data: PackedByteArray, extension: String, frame_size: Variant) -> Dictionary:
	if data.is_empty() or data.size() > MAX_FILE_BYTES:
		return {"ok": false, "error": "preview compressed image exceeds byte budget"}
	var svg := {}
	var atlas: Vector2i
	if extension == "svg":
		svg = SvgBudget.prepare(data)
		if not bool(svg.get("ok", false)):
			return svg
		atlas = svg["dimensions"]
	else:
		atlas = dimensions(data, extension)
	var pixels := int(atlas.x) * int(atlas.y)
	if atlas.x <= 0 or atlas.y <= 0 or atlas.x > MAX_ATLAS_DIMENSION or atlas.y > MAX_ATLAS_DIMENSION or pixels > MAX_ATLAS_PIXELS:
		return {"ok": false, "error": "preview raster dimensions unsupported or exceed decoded atlas budget"}
	var frame := atlas
	if frame_size is Array and frame_size.size() >= 2:
		frame = Vector2i(clampi(int(frame_size[0]), 1, atlas.x), clampi(int(frame_size[1]), 1, atlas.y))
	var frame_pixels := int(frame.x) * int(frame.y)
	# Allow for compressed bytes, decoder/atlas temporaries, one source frame
	# and crop/resize workspace, plus 8 MiB of base64 in 4-byte String storage.
	var estimated := data.size() + pixels * 12 + frame_pixels * 16 + 48 * 1024 * 1024
	if frame_pixels > MAX_FRAME_PIXELS or estimated > MAX_WORKING_BYTES:
		return {"ok": false, "error": "preview decoded frame/working memory budget exceeded"}
	var result := {"ok": true, "atlas": atlas, "frame": frame, "estimated_working_bytes": estimated}
	if extension == "svg":
		result["svg_bytes"] = svg["bytes"]
	return result
