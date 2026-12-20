extends SceneTree
## Sprint 5 Native ARM64 preview integration smoke.
## Checks the actual GDExtension API. Does NOT install a package or mint consent.
func _initialize() -> void:
    call_deferred("_run")

func _run() -> void:
    var bridge := OcpRuntimeBridge.new()
    get_root().add_child(bridge)
    var native_methods := bridge.has_method("install_cloud_agent_pack") and bridge.has_method("inspect_cloud_agent_packs")
    if not native_methods:
        push_error("S5 native Agent Pack preview methods are absent")
        quit(3)
        return
    var root := ProjectSettings.globalize_path("user://s5-agent-pack-smoke-does-not-exist")
    var inspect_result: Dictionary = bridge.inspect_cloud_agent_packs(root, "{}")
    var install_result: Dictionary = bridge.install_cloud_agent_pack(
        "Z:/s5-synthetic-missing.ocp", root,
        "0".repeat(64), "qa-invalid-key", "qa-invalid-signature", "{}"
    )
    var denied := not bool(inspect_result.get("ok", false)) and not bool(install_result.get("ok", false))
    print("[S5-NATIVE-PREVIEW] methods=", native_methods, " invalid_inventory_denied=", not bool(inspect_result.get("ok", false)), " unsigned_install_denied=", not bool(install_result.get("ok", false)))
    bridge.queue_free()
    quit(0 if denied else 4)
