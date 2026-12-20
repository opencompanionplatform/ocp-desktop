extends RefCounted
## Fixed-cadence workload for the isolated x64 UDP candidate only.
## The launcher sanitizes the flag from the verified BUILD-INFO profile.
## No movement authority is granted here; normal user/physics guards remain.

const PROFILE := "deterministic-v1"
const REST_SECONDS := 3.0
const SEED := 20261126

static func enabled() -> bool:
	return OS.get_environment("OCP_QA_MOVEMENT_WORKLOAD") == PROFILE \
		and OS.get_environment("OCP_QA_PERF_LOG") == "1" \
		and OS.get_environment("OCP_NATIVE_HOST_EMBED") == "1" \
		and OS.get_environment("OCP_MOVEMENT_TRANSPORT") == "udp" \
		and OS.get_environment("OCP_QA_ASYNC_SNAPSHOT_IO") == "1" \
		and OS.get_environment("OCP_SNAPSHOT_PRODUCER_LEASE") == "1"


static func profile(cycle_index: int) -> Dictionary:
	var direction := "left" if posmod(cycle_index, 2) == 0 else "right"
	return {
		"id": "qa-patrol-%s" % direction,
		"direction": direction,
		"walk_seconds": 13.0,
		"rest_seconds": REST_SECONDS,
		"hang_settle_seconds": 1.0,
		"teleport": false,
	}
