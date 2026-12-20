extends Node
class_name RuntimeV3EventBus

signal event_published(topic: StringName, payload: Dictionary)

var _subscriptions: Dictionary = {}


func subscribe(topic: StringName, callback: Callable) -> void:
	if not callback.is_valid():
		push_warning("RuntimeV3EventBus: invalid callback for %s" % topic)
		return

	var listeners: Array = _subscriptions.get(topic, [])
	if not listeners.has(callback):
		listeners.append(callback)
		_subscriptions[topic] = listeners


func subscribe_first(topic: StringName, callback: Callable) -> void:
	# Explicit owner-first phase for canonical presentation; default subscribers
	# retain their existing registration order.
	if not callback.is_valid():
		push_warning("RuntimeV3EventBus: invalid callback for %s" % topic)
		return
	var listeners: Array = _subscriptions.get(topic, [])
	listeners.erase(callback)
	listeners.push_front(callback)
	_subscriptions[topic] = listeners


func unsubscribe(topic: StringName, callback: Callable) -> void:
	var listeners: Array = _subscriptions.get(topic, [])
	var index: int = listeners.find(callback)
	if index >= 0:
		listeners.remove_at(index)

	if listeners.is_empty():
		_subscriptions.erase(topic)
	else:
		_subscriptions[topic] = listeners


func publish(topic: StringName, payload: Dictionary = {}) -> void:
	# Profile only this low-frequency event, without changing subscriber ordering.
	var profile := topic == &"animation.started" and OS.get_environment("OCP_QA_DEEP_PROFILE") == "1"
	var started := Time.get_ticks_usec() if profile else 0
	event_published.emit(topic, payload)
	var signal_us := Time.get_ticks_usec() - started if profile else 0

	var listeners: Array = _subscriptions.get(topic, []).duplicate()
	var stages: PackedStringArray = []
	for listener_value in listeners:
		var listener: Callable = listener_value
		if listener.is_valid():
			var listener_started := Time.get_ticks_usec() if profile else 0
			listener.call(payload)
			if profile:
				var elapsed := Time.get_ticks_usec() - listener_started
				var owner := listener.get_object()
				var owner_script: Script = owner.get_script() if is_instance_valid(owner) else null
				var label := owner_script.resource_path.get_file() if owner_script != null else "callable"
				stages.append("%s:%s=%.3f" % [label, listener.get_method(), elapsed / 1000.0])
	if profile:
		print("[AnimationSubscriberQA] name=%s signal_ms=%.3f %s" % [payload.get("name", ""), signal_us / 1000.0, " ".join(stages)])


func clear() -> void:
	_subscriptions.clear()
