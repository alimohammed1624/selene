# Writes every frame's time in microseconds, for average and 1% low, and
# prints how long the level took to load after Play was clicked.
extends Node
var file: FileAccess
var last := 0
var clicked := 0
var loaded := false
func _ready() -> void:
	process_mode = Node.PROCESS_MODE_ALWAYS
	file = FileAccess.open(OS.get_executable_path().get_base_dir() + "/frames.txt", FileAccess.WRITE)
func _input(event: InputEvent) -> void:
	if not clicked and event is InputEventMouseButton: clicked = Time.get_ticks_msec()
func _process(_delta: float) -> void:
	var now := Time.get_ticks_usec()
	if last: file.store_line(str(now - last))
	last = now
	if not loaded and get_tree().root.find_child("Level", true, false):
		loaded = true
		print("LEVEL loaded after ", Time.get_ticks_msec() - clicked, " ms")
		file.store_line("level")
	if Engine.get_process_frames() % 120 == 0: file.flush()
