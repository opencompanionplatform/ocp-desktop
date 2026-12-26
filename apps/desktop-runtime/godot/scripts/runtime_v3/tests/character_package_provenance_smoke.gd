extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")
const StarterIntegrity = preload("res://scripts/runtime/packages/embedded_starter_integrity.gd")

func _initialize() -> void:
	var managed := {"ok": true, "managed": true, "trust_mode": "marketplace-staging", "verified_publisher_id": "ocp.official", "trust_sequence": 4, "revocation_stale": false, "verified_at_unix": 1798190000, "private": "never-project"}
	var projection := Adapter._character_package_provenance({"_verification": managed})
	var success: bool = projection == {"source": "marketplace-staging", "publisherId": "ocp.official", "sequence": 4, "revocationStale": false, "verifiedAtUnix": 1798190000}
	success = success and Adapter._character_package_provenance({"manifest": {"publisher": {"id": "ocp.official"}}})["source"] == "unknown"
	success = success and Adapter._character_package_provenance({"_verification": {"ok": true, "managed": true}})["source"] == "unknown"
	success = success and Adapter._character_package_provenance({"packageId": "character.bible", "version": "1.0.1", "_verification": {"ok": true, "managed": false}, "manifest": {"publisher": {"id": "ocp.official"}}})["source"] == "local-unverified"
	success = success and Adapter._character_package_provenance({"_verification": managed.merged({"trust_sequence": -1}, true)})["source"] == "unknown"
	success = success and Adapter._character_package_provenance({"_verification": managed.merged({"revocation_stale": true}, true)})["revocationStale"] == true
	var fixture_dir := OS.get_environment("OCP_BADGE_STARTER_QA_DIR")
	var starter_verified := false
	if not fixture_dir.is_empty():
		for version in ["1.0.0", "1.0.1"]:
			var package_path := fixture_dir.path_join(version)
			var info := {"packageId": "character.bible", "version": version, "path": package_path, "_verification": {"ok": true, "managed": false}}
			var actual := Adapter._character_package_provenance(info)
			var pinned := StarterIntegrity.matches_pinned_starter(package_path, version)
			print("[TrustBadge] canonical starter ", version, " pinned=", pinned, " source=", actual["source"])
			success = success and pinned and actual["source"] == "starter" and int(actual["verifiedAtUnix"]) > 0
		# This directory is an isolated copy created by the QA runner, never installed user data.
		var suspect := fixture_dir.path_join("tampered")
		success = success and not StarterIntegrity.matches_pinned_starter(suspect, "1.0.1")
		starter_verified = true
	print("[TrustBadge] projection contract=", success, " canonical fixtures=", starter_verified)
	quit(0 if success and starter_verified else 1)
