extends SceneTree

const AdapterScript = preload("res://scripts/runtime_v3/services/desktop_shell_functional_adapter.gd")


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var holder := Node.new()
	get_root().add_child(holder)
	var adapter := AdapterScript.new()
	holder.add_child(adapter)

	var local_urls_ok := adapter._ollama_base_url_is_local("http://127.0.0.1:11434") \
		and adapter._ollama_base_url_is_local("http://localhost:11434/") \
		and adapter._ollama_base_url_is_local("http://[::1]:11434")
	var remote_urls_rejected := not adapter._ollama_base_url_is_local("https://ollama.example.test") \
		and not adapter._ollama_base_url_is_local("http://10.0.0.8:11434")
	var model_contract_ok := adapter.VOICE_MODEL_ID == "qwen3.5:2b" \
		and adapter.OLLAMA_SERVER_START_TIMEOUT_MS >= 10_000 \
		and adapter.VOICE_MODEL_INSTALL_TIMEOUT_MS >= 10 * 60 * 1000 \
		and adapter.VOICE_MODEL_WARMUP_TIMEOUT_MS >= 30_000
	var bypass_empty := adapter._merge_no_proxy_local_bypass("")
	var bypass_existing := adapter._merge_no_proxy_local_bypass("corp.local,localhost")
	var proxy_bypass_ok := bypass_empty.contains("localhost") \
		and bypass_empty.contains("127.0.0.1") \
		and bypass_empty.contains("::1") \
		and bypass_existing.contains("corp.local") \
		and bypass_existing.count("localhost") == 1 \
		and bypass_existing.contains("127.0.0.1") \
		and bypass_existing.contains("::1")
	var previous_host := OS.get_environment("OLLAMA_HOST")
	OS.set_environment("OLLAMA_HOST", "0.0.0.0")
	adapter._ensure_ollama_local_bypass()
	var cli_loopback_ok := OS.get_environment("OLLAMA_HOST") == "http://127.0.0.1:11434"
	OS.set_environment("OLLAMA_HOST", previous_host)
	var idle_ok := adapter.pending_ai_voice_model_install.is_empty()
	var ok := local_urls_ok and remote_urls_rejected and model_contract_ok and proxy_bypass_ok and cli_loopback_ok and idle_ok
	print("[VOICE-MODEL-PROVISIONING] local=", local_urls_ok,
		" remote_rejected=", remote_urls_rejected,
		" model=", model_contract_ok,
		" proxy_bypass=", proxy_bypass_ok,
		" cli_loopback=", cli_loopback_ok,
		" idle=", idle_ok,
		" ok=", ok)
	adapter.queue_free()
	holder.queue_free()
	await process_frame
	quit(0 if ok else 1)
