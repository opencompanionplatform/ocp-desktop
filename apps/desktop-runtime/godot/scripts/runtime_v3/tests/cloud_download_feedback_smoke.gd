extends SceneTree
const Download = preload("res://scripts/runtime_v3/services/cloud_download_service.gd")
func _initialize() -> void:
	var d := Download.new()
	d.set("_pending", {"packageId": "character.nene", "version": "1.0.1"})
	d.call("_publish", "authorizing")
	var s: Dictionary = d.public_snapshot()
	var auth_ok: bool = s.get("packageId") == "character.nene" and s.get("feedback", {}).get("phase") == "authorizing"
	d.call("_report_progress", 25, 100)
	s = d.public_snapshot()
	var progress_ok: bool = s.get("status") == "downloading" and s.get("feedback", {}).get("bytes") == 25 and s.get("feedback", {}).get("totalBytes") == 100
	d.call("_publish", "downloading", {"phase": "verifying"})
	var verifying_ok: bool = d.public_snapshot().get("feedback", {}).get("phase") == "verifying"
	d.call("_fail", "package-verification-failed", {"error": "trust-validity-rejected"})
	s = d.public_snapshot()
	var fail_ok: bool = s.get("status") == "error" and s.get("packageId") == "character.nene" and s.get("feedback", {}).get("reason") == "trust-validity-rejected"
	d.set("_pending", {"packageId": "character.nene", "version": "1.0.1"})
	d.call("_publish", "installed")
	var installed_ok: bool = d.public_snapshot().get("status") == "installed"
	d.free()
	print("[CLOUD-FEEDBACK] auth=", auth_ok, " progress=", progress_ok, " verifying=", verifying_ok, " failure=", fail_ok, " installed=", installed_ok)
	quit(0 if auth_ok and progress_ok and verifying_ok and fail_ok and installed_ok else 1)
