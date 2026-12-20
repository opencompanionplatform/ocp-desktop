extends RefCounted
## CPU-only sprite sheet decoder. Never touches SceneTree, Nodes, or GPU.
## Called on one low-priority Thread by CharacterService, with an immutable
## job snapshot. All Resource/SpriteFrames/AtlasTexture operations stay on main.

func decode(job: Dictionary) -> Dictionary:
	var path: String = str(job.get("path", ""))
	var normalized: String = str(job.get("relative_path", ""))
	var managed: bool = bool(job.get("managed", false))
	var digest: String = str(job.get("sha256", "")).to_lower()
	var started := Time.get_ticks_usec()
	if path.is_empty() or normalized.is_empty() or not FileAccess.file_exists(path):
		return {"ok": false, "reason": "missing-file"}
	var bytes := FileAccess.get_file_as_bytes(path)
	if bytes.is_empty():
		return {"ok": false, "reason": "empty-file"}
	if managed:
		if digest.length() != 64:
			return {"ok": false, "reason": "missing-verified-digest"}
		var hasher := HashingContext.new()
		if hasher.start(HashingContext.HASH_SHA256) != OK:
			return {"ok": false, "reason": "hash-init"}
		hasher.update(bytes)
		if hasher.finish().hex_encode() != digest:
			return {"ok": false, "reason": "hash-mismatch"}
	var image := Image.new()
	var status: Error = ERR_FILE_UNRECOGNIZED
	match normalized.get_extension().to_lower():
		"png": status = image.load_png_from_buffer(bytes)
		"webp": status = image.load_webp_from_buffer(bytes)
		"jpg", "jpeg": status = image.load_jpg_from_buffer(bytes)
	if status != OK or image.is_empty():
		return {"ok": false, "reason": "decode-failed"}
	var frame_size: Vector2i = job.get("frame_size", Vector2i.ZERO)
	var frame_width: int = clampi(frame_size.x, 1, image.get_width()) if frame_size.x > 0 else image.get_width()
	var frame_height: int = clampi(frame_size.y, 1, image.get_height()) if frame_size.y > 0 else image.get_height()
	var columns: int = maxi(1, image.get_width() / frame_width)
	var rows: int = maxi(1, image.get_height() / frame_height)
	var alpha: Array[Rect2i] = []
	for index in range(columns * rows):
		var region := Rect2i(
			(index % columns) * frame_width,
			(index / columns) * frame_height,
			frame_width, frame_height
		)
		var frame_image := image.get_region(region)
		var used := frame_image.get_used_rect()
		if used.size != Vector2i.ZERO:
			used = used.grow(6).intersection(Rect2i(Vector2i.ZERO, Vector2i(frame_width, frame_height)))
		alpha.append(used)
	return {
		"ok": true,
		"relative_path": normalized,
		"image": image,
		"alpha": alpha,
		"frame_width": frame_width,
		"frame_height": frame_height,
		"decode_alpha_ms": float(Time.get_ticks_usec() - started) / 1000.0,
	}
