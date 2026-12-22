[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$GodotExe,
    [string]$GuardSource = (Join-Path $PSScriptRoot 'godot\scripts\runtime_v3\core\runtime_single_instance_guard.gd')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$project = Join-Path ([IO.Path]::GetTempPath()) ('ocp-session-guard-' + [Guid]::NewGuid().ToString('N'))
try {
    New-Item -Path $project -ItemType Directory | Out-Null
    Copy-Item -LiteralPath $GuardSource -Destination (Join-Path $project 'guard.gd')
    [IO.File]::WriteAllText((Join-Path $project 'project.godot'), "config_version=5", [Text.UTF8Encoding]::new($false))
    $test = @'
extends SceneTree
const Guard = preload("res://guard.gd")

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	if OS.get_name() != "Windows":
		push_error("Windows is required")
		quit(2)
		return
	# Simulate a different login (or unrelated listener) owning the legacy
	# port. Use an OS-assigned port to avoid interfering with installed OCP.
	var foreign := TCPServer.new()
	if foreign.listen(0, "127.0.0.1") != OK:
		push_error("Could not create isolated TCP fixture")
		quit(2)
		return
	var occupied := foreign.get_local_port()
	OS.set_environment("OCP_RUNTIME_INSTANCE_SCOPE", "launcher-session-v1")
	OS.set_environment("OCP_IPC_SOCKET", "ocp-runtime-fixture")
	OS.set_environment("OCP_IPC_TOKEN", "test-fixture-not-a-credential")
	var managed := Guard.new()
	root.add_child(managed)
	if not managed.acquire(occupied) or not managed.is_primary():
		push_error("MANAGED_RUNTIME_BLOCKED_BY_FOREIGN_LISTENER")
		quit(1)
		return
	managed.release()
	managed.free()
	if not foreign.is_listening():
		push_error("Managed Runtime interfered with existing listener")
		quit(1)
		return
	# The mode marker alone must not disable the standalone duplicate guard.
	OS.unset_environment("OCP_IPC_TOKEN")
	var standalone := Guard.new()
	root.add_child(standalone)
	if standalone.acquire(occupied):
		push_error("STANDALONE_DUPLICATE_NOT_BLOCKED")
		quit(1)
		return
	standalone.release()
	standalone.free()
	foreign.stop()
	OS.unset_environment("OCP_RUNTIME_INSTANCE_SCOPE")
	OS.unset_environment("OCP_IPC_SOCKET")
	var primary := Guard.new()
	root.add_child(primary)
	if not primary.acquire(occupied):
		push_error("STANDALONE_PRIMARY_COULD_NOT_ACQUIRE")
		quit(1)
		return
	var duplicate := Guard.new()
	root.add_child(duplicate)
	if duplicate.acquire(occupied):
		push_error("STANDALONE_SECOND_INSTANCE_NOT_BLOCKED")
		quit(1)
		return
	duplicate.free()
	primary.free()
	print("SESSION_GUARD_FIXTURE=PASS")
	quit(0)
'@
    [IO.File]::WriteAllText((Join-Path $project 'test.gd'), $test, [Text.UTF8Encoding]::new($false))
    & $GodotExe --headless --path $project --script res://test.gd
    if ($LASTEXITCODE -ne 0) { throw "Session guard fixture failed: $LASTEXITCODE" }
}
finally {
    # Only remove this newly-created, GUID-named temporary fixture.
    if (Test-Path -LiteralPath $project) {
        Remove-Item -LiteralPath $project -Recurse -Force
    }
}
