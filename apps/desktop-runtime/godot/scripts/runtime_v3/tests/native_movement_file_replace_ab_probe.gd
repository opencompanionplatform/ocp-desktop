extends SceneTree
# Controlled A/B on the actual Windows filesystem. Both paths write identical
# JSON envelopes; alternate order to reduce short-term load bias.
const SAMPLES := 80

func _initialize() -> void:
	call_deferred("_run")

func _write(path: String, content: String, prefer_replace: bool) -> Error:
	var temporary := path + ".runtime.tmp"
	var file := FileAccess.open(temporary, FileAccess.WRITE)
	if file == null:
		return FileAccess.get_open_error()
	file.store_string(content)
	var error := file.get_error()
	file.close()
	if error != OK:
		return error
	if prefer_replace:
		error = DirAccess.rename_absolute(temporary, path)
		if error == OK:
			return OK
	if FileAccess.file_exists(path):
		error = DirAccess.remove_absolute(path)
		if error != OK:
			return error
	return DirAccess.rename_absolute(temporary,path)

func _percentile(values: Array[float], q: float) -> float:
	var sorted := values.duplicate()
	sorted.sort()
	return sorted[clampi(ceili(q * sorted.size())-1,0,sorted.size()-1)]

func _run() -> void:
	var path := ProjectSettings.globalize_path("user://move-file-ab-%d-%d.json" % [OS.get_process_id(),Time.get_ticks_usec()])
	var legacy: Array[float] = []
	var replacement: Array[float] = []
	var verified := true
	for i in range(SAMPLES+5):
		var payload := JSON.stringify({"status":"move-request","token":"0123456789abcdef0123456789abcdef","companion_id":"default","sequence":i,"move_epoch":1,"desktop_feet":[100.0+i,200.0],"normalized_anchor":[0.5,0.9],"update_kind":"continuous","movement_state":"climbing","attachment_state":"ground","surface_kind":"monitor_edge","physics_committed":false})
		var order := [false,true] if i%2==0 else [true,false]
		for replace in order:
			var start := Time.get_ticks_usec()
			var error := _write(path,payload,replace)
			var elapsed := (Time.get_ticks_usec()-start)/1000.0
			verified = verified and error == OK and FileAccess.get_file_as_string(path)==payload
			if i>=5:
				if replace:
					replacement.append(elapsed)
				else:
					legacy.append(elapsed)
	var result := {"samples_per_variant":SAMPLES,"legacy_p50_ms":_percentile(legacy,0.5),"legacy_p95_ms":_percentile(legacy,0.95),"legacy_p99_ms":_percentile(legacy,0.99),"replace_p50_ms":_percentile(replacement,0.5),"replace_p95_ms":_percentile(replacement,0.95),"replace_p99_ms":_percentile(replacement,0.99),"verified":verified,"native_render_measured":false}
	print("OCP_FILE_REPLACE_AB="+JSON.stringify(result))
	DirAccess.remove_absolute(path)
	quit(0 if verified else 1)
