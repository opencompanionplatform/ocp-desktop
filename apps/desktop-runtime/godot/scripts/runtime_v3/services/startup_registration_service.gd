extends "res://scripts/runtime_v3/services/runtime_service.gd"
class_name RuntimeV3StartupRegistrationService

## Per-user Windows startup registration. Uses HKCU so no administrator rights
## are required. Development runs register the G12 launcher; exported builds
## register the application executable itself.

const RUN_KEY := "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run"
const VALUE_NAME := "OpenCompanionPlatform"
const DEV_VALUE_NAME := "OpenCompanionPlatformDev"

var last_error := ""


func _is_managed_dev() -> bool:
	return OS.is_debug_build() and OS.get_environment("OCP_MANAGED_DEV") == "1"


func set_enabled(enabled: bool) -> bool:
	last_error = ""
	if _is_managed_dev():
		last_error = "Start with Windows is disabled in the isolated DEV profile"
		return not enabled
	if OS.get_name() != "Windows":
		last_error = "Start with Windows is only supported on Windows"
		return false
	# Portable QA builds must never change the installed application's HKCU Run
	# value or register a launcher that later opens a different, non-QA profile.
	if _is_portable_packaged_runtime():
		if enabled:
			last_error = "Start with Windows requires an installed OCP build, not a portable QA candidate"
			return false
		return true
	var command := startup_command() if enabled else ""
	if enabled and command.is_empty():
		last_error = "Unable to determine the OCP startup command"
		return false
	# A Run value can exist but still point to an old version, a removed folder,
	# or ocp-runtime.exe instead of the launcher. Only skip a write if its full
	# command matches the current installed launcher. An absent value is already
	# disabled, while a stale one must still be removed when disabling.
	var registered := registered_command()
	if enabled and _registered_command_matches(registered, command):
		return true
	if not enabled and registered.is_empty():
		return true

	# Some managed Windows environments block reg.exe writes while still allowing
	# the current user to update HKCU through the PowerShell Registry provider.
	# Prefer that API and retain reg.exe as a compatibility fallback.
	var powershell_output: Array = []
	var powershell_exit := _set_enabled_with_powershell(enabled, command, powershell_output)
	if powershell_exit == 0 and _registration_matches(enabled, command):
		return true

	var reg_output: Array = []
	var reg_exit := _set_enabled_with_reg(enabled, command, reg_output)
	if reg_exit == 0 and _registration_matches(enabled, command):
		return true
	last_error = "Startup registration failed (PowerShell code %d: %s; reg.exe code %d: %s)" % [
		powershell_exit,
		" ".join(powershell_output),
		reg_exit,
		" ".join(reg_output),
	]
	push_warning("StartupRegistrationService: " + last_error)
	return false


func _registration_matches(enabled: bool, command: String) -> bool:
	var actual := registered_command()
	return _registered_command_matches(actual, command) if enabled else actual.is_empty()


func is_enabled() -> bool:
	if _is_managed_dev() or OS.get_name() != "Windows" or _is_portable_packaged_runtime():
		return false
	var command := startup_command()
	return not command.is_empty() and _registered_command_matches(registered_command(), command)


func _value_name() -> String:
	# Editing/testing the source runtime must not remove or replace the installed
	# product's login entry. Both variants remain current-user only.
	return DEV_VALUE_NAME if OS.get_executable_path().get_file().to_lower().contains("godot") else VALUE_NAME


func registered_command() -> String:
	if _is_managed_dev() or OS.get_name() != "Windows" or _is_portable_packaged_runtime():
		return ""
	var output: Array = []
	var reg := _reg_executable()
	if not reg.is_empty() and OS.execute(reg, ["query", RUN_KEY, "/v", _value_name()], output, true, false) == 0:
		# reg query: OpenCompanionPlatform    REG_SZ    "C:\\...\\ocp-launcher.exe"
		for line in str(output[0] if not output.is_empty() else "").split("\n"):
			var type_index := line.find("REG_SZ")
			if type_index >= 0:
				return line.substr(type_index + "REG_SZ".length()).strip_edges()
	# Some managed desktops block reg.exe queries; use the user-scoped
	# PowerShell registry provider as a read-only fallback.
	output.clear()
	var powershell := _powershell_executable()
	if not powershell.is_empty():
		var script := "$v=Get-ItemPropertyValue -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run' -Name '%s' -ErrorAction SilentlyContinue; if ($null -ne $v) { Write-Output $v }" % _ps_single_quote(_value_name())
		if OS.execute(powershell, ["-NoProfile", "-NonInteractive", "-Command", script], output, true, false) == 0:
			return str(output[0] if not output.is_empty() else "").strip_edges()
	return ""


func _registered_command_matches(registered: String, expected: String) -> bool:
	return not expected.is_empty() and registered.strip_edges().replace("/", "\\").to_lower() == expected.strip_edges().replace("/", "\\").to_lower()


func _is_portable_packaged_runtime() -> bool:
	return _is_portable_packaged_path(OS.get_executable_path(), OS.get_environment("LOCALAPPDATA"))


func _is_portable_packaged_path(executable_path: String, local_appdata: String) -> bool:
	var normalized_exe := executable_path.replace("\\", "/").simplify_path().to_lower()
	var name := normalized_exe.get_file()
	if name.contains("godot"):
		return false
	# Only the exact installed per-user launcher is eligible for HKCU Run.
	# This matches the native launcher's installed-path reconciliation.
	if local_appdata.strip_edges().is_empty():
		return true
	var installed_path := local_appdata.replace("\\", "/").path_join("Programs/Open Companion Platform/ocp-runtime.exe").simplify_path().to_lower()
	return normalized_exe != installed_path


func startup_command() -> String:
	if _is_portable_packaged_runtime():
		return ""
	var override := OS.get_environment("OCP_STARTUP_COMMAND").strip_edges()
	if not override.is_empty():
		return override
	var executable := OS.get_executable_path()
	var executable_name := executable.get_file().to_lower()
	if not executable.is_empty() and not executable_name.contains("godot"):
		# Packaged installs must start the native launcher, not ocp-runtime.exe
		# directly, so Kernel, native host, Desktop Shell and proxy bootstrap all
		# come up through the same authority used by Start Menu/Desktop shortcuts.
		var packaged_launcher := executable.get_base_dir().path_join("ocp-launcher.exe")
		if FileAccess.file_exists(packaged_launcher):
			return _quote(packaged_launcher.replace("/", "\\"))
		last_error = "Installed OCP launcher was not found: %s" % packaged_launcher
		return ""
	# Development runtime: res:// is .../apps/desktop-runtime/godot.
	var launcher := ProjectSettings.globalize_path("res://../../../start_g12_real_character_native_runtime.ps1").simplify_path()
	if not FileAccess.file_exists(launcher):
		last_error = "Development startup launcher was not found: %s" % launcher
		return ""
	return "powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File %s" % _quote(launcher)


func _set_enabled_with_powershell(enabled: bool, command: String, output: Array) -> int:
	var powershell := _powershell_executable()
	if powershell.is_empty():
		output.append("powershell.exe was not found")
		return -1
	var key := "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run"
	var script := ""
	if enabled:
		script = "$ErrorActionPreference='Stop'; New-ItemProperty -Path '%s' -Name '%s' -PropertyType String -Value ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('%s'))) -Force | Out-Null" % [
			_ps_single_quote(key),
			_ps_single_quote(_value_name()),
			Marshalls.utf8_to_base64(command),
		]
	else:
		script = "$ErrorActionPreference='Stop'; if (Get-ItemProperty -Path '%s' -Name '%s' -ErrorAction SilentlyContinue) { Remove-ItemProperty -Path '%s' -Name '%s' -ErrorAction Stop }" % [
			_ps_single_quote(key),
			_ps_single_quote(_value_name()),
			_ps_single_quote(key),
			_ps_single_quote(_value_name()),
		]
	return OS.execute(powershell, ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script], output, true, false)


func _set_enabled_with_reg(enabled: bool, command: String, output: Array) -> int:
	var reg := _reg_executable()
	if reg.is_empty():
		output.append("reg.exe was not found")
		return -1
	if enabled:
		return OS.execute(reg, ["add", RUN_KEY, "/v", _value_name(), "/t", "REG_SZ", "/d", command, "/f"], output, true, false)
	return OS.execute(reg, ["delete", RUN_KEY, "/v", _value_name(), "/f"], output, true, false)


func _powershell_executable() -> String:
	var system_root := OS.get_environment("SystemRoot")
	if not system_root.is_empty():
		var candidate := system_root.path_join("System32/WindowsPowerShell/v1.0/powershell.exe")
		if FileAccess.file_exists(candidate):
			return candidate
	return "powershell.exe"


func _ps_single_quote(value: String) -> String:
	return value.replace("'", "''")


func _reg_executable() -> String:
	var system_root := OS.get_environment("SystemRoot")
	if not system_root.is_empty():
		var candidate := system_root.path_join("System32/reg.exe")
		if FileAccess.file_exists(candidate):
			return candidate
	return "reg.exe"


func _quote(value: String) -> String:
	return "\"%s\"" % value.replace("\"", "\\\"")
