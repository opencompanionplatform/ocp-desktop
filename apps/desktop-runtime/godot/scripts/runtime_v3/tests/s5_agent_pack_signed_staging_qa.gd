extends SceneTree
## Local signed QA Marketplace integration on Godot ARM64.
## NO network, real user grants, production trust, or MCP actions.
const Reader = preload("res://scripts/runtime/packages/ocp_package_reader.gd")
func _initialize() -> void:
    call_deferred("_run")
func _check(value: bool, reason: String) -> bool:
    if value:
        print("[S5-SIGNED-QA] ",reason," PASS")
    else:
        push_error("[S5-SIGNED-QA] " + reason + " FAIL")
    return value
func _run() -> void:
    var fixture := OS.get_environment("OCP_S5_QA_FIXTURE_DIR")
    if fixture.is_empty():
        push_error("S5 QA fixture path missing")
        quit(8)
        return
    var root := fixture.path_join("installed").path_join("packs")
    DirAccess.make_dir_recursive_absolute(root)
    var trust_json := FileAccess.get_file_as_string(fixture.path_join("qa-staging-bundle.json"))
    var bridge := OcpRuntimeBridge.new()
    get_root().add_child(bridge)
    if not _check(bridge.has_method("install_cloud_agent_pack") and bridge.has_method("inspect_cloud_agent_packs"),"native-preview-methods"):
        quit(9)
        return
    var stages := ["1.0.0","1.0.1"]
    var passed := true
    for version in stages:
        var source := fixture.path_join("qa-pack-v1.ocp" if version=="1.0.0" else "qa-pack-v2.ocp")
        var loaded = Reader.new().read(source)
        if not _check(loaded.ok,"parse-signed-"+version):
            passed=false
            break
        var signature: Dictionary = loaded.manifest.get("signature", {})
        var key_id := str(signature.get("keyId",""))
        var signed_value := str(signature.get("value",""))
        loaded.close()
        var hash := FileAccess.get_sha256(source)
        if version=="1.0.0":
            var bad: Dictionary = bridge.install_cloud_agent_pack(source,root,hash,key_id,"wrong-signature",trust_json)
            passed=passed and _check(not bool(bad.get("ok",false)),"detached-signature-denial")
        var result: Dictionary=bridge.install_cloud_agent_pack(source,root,hash,key_id,signed_value,trust_json)
        passed=passed and _check(bool(result.get("ok",false)),"signed-install-"+version)
        if not bool(result.get("ok",false)):
            print("[S5-SIGNED-QA] install-error=",result.get("error","unknown"))
            break
        passed=passed and _check(not bool(result.get("execution_enabled",true)) and not bool(result.get("routing_enabled",true)),"default-disabled-"+version)
        var inventory: Dictionary=bridge.inspect_cloud_agent_packs(root,trust_json)
        passed=passed and _check(bool(inventory.get("ok",false)) and str(inventory.get("pack_ids_json","")).contains("plugin.qa-pack"),"restart-inventory-"+version)
    print("[S5-SIGNED-QA] completed=",passed," fixture_root=",fixture)
    bridge.queue_free()
    quit(0 if passed else 10)
