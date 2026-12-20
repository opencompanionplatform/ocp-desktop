extends SceneTree

const Installer = preload("res://scripts/runtime/packages/character_package_installer.gd")

class RetryInstaller extends Installer:
	var attempts := 0
	var failures_remaining := 2
	func _rename_staged_directory(source: String, destination: String) -> Error:
		attempts += 1
		if failures_remaining > 0:
			failures_remaining -= 1
			return FAILED
		return super._rename_staged_directory(source, destination)

func _initialize() -> void:
	var fixture := "user://commit-retry-fixture-%d" % Time.get_ticks_usec()
	var installer := RetryInstaller.new()
	var stage := fixture.path_join("stage")
	var target := fixture.path_join("target")
	DirAccess.make_dir_recursive_absolute(stage)
	var f := FileAccess.open(stage.path_join("manifest.json"), FileAccess.WRITE)
	f.store_string("fixture")
	f.close()
	var result: Error = installer._commit_staged_directory(stage, target)
	var retried := result == OK and installer.attempts == 3 and FileAccess.file_exists(target.path_join("manifest.json")) and not DirAccess.dir_exists_absolute(stage)
	DirAccess.make_dir_recursive_absolute(stage)
	var before := installer.attempts
	var collision := installer._commit_staged_directory(stage, target) != OK and installer.attempts == before and DirAccess.dir_exists_absolute(stage)
	var exhausted_target := fixture.path_join("uncommitted")
	installer.failures_remaining = 20
	before = installer.attempts
	var exhausted := installer._commit_staged_directory(stage, exhausted_target) != OK and installer.attempts == before + 6 and DirAccess.dir_exists_absolute(stage) and not DirAccess.dir_exists_absolute(exhausted_target)
	installer._remove_dir_recursive(fixture)
	var ok := retried and collision and exhausted
	print("[CharacterPackageCommitRetry] retried=%s collision_safe=%s exhausted=%s ok=%s" % [retried, collision, exhausted, ok])
	quit(0 if ok else 1)
