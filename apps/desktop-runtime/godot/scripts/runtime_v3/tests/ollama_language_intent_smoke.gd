extends SceneTree

const Adapter = preload("res://scripts/runtime_v3/services/ollama_ai_provider_adapter.gd")

func _initialize() -> void:
    var adapter = Adapter.new()
    var thai = adapter._chat_messages("ช่วยอธิบาย Agent Delegation เป็นภาษาไทย 3 ประโยค")
    var translation = adapter._chat_messages("Translate this sentence into Thai: Good morning")
    var english = adapter._chat_messages("Explain how agents work in English")
    var ok = "Answer in Thai" in thai[0]["content"] and "translation into Thai" in translation[0]["content"] and not "translation into Thai" in english[0]["content"]
    adapter.free()
    print("S7_OLLAMA_LANGUAGE_INTENT=" + ("PASS" if ok else "FAIL"))
    quit(0 if ok else 1)
