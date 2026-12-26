#!/usr/bin/env python3
"""Tests setup/programs.py without a VM: what it says about programs and the GPU, and what
it remembers. Windows' answers are made up here."""
import argparse, importlib.machinery, importlib.util, json, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
loader = importlib.machinery.SourceFileLoader("selene", str(HERE / "selene"))
selene = importlib.util.module_from_spec(importlib.util.spec_from_loader("selene", loader))
sys.modules["selene"] = selene
loader.exec_module(selene)
programs = selene.part("programs")
selene.part = lambda name: programs
selene.start_if_off = lambda machine: None
selene.direct3d = lambda machine, path, action=None: done.append((path, action))
results, done, answers = [], [], {}
selene.result = lambda text, /, **fields: results.append((text, fields))
selene.say = lambda *_: None
programs.windows = lambda selene, machine, name, *words, seconds=60: answers[name]

directory = Path(tempfile.mkdtemp())
(directory / "config.json").write_text('{"stage": "ready"}')
APPS = [{"id": "app:draw", "name": "Draw", "kind": "program", "target": "C:\\Draw\\draw.exe"},
        {"id": "app:help", "name": "Draw Helper", "kind": "program", "target": "C:\\draw\\helper.exe"},
        {"id": "app:note", "name": "Notepad", "kind": "program", "target": "C:\\WINDOWS\\system32\\notepad.exe"},
        {"id": "app:doc", "name": "Manual", "kind": "program", "target": ""},
        {"id": "app:s!App", "name": "Calculator", "kind": "store", "target": ""},
        {"id": "steam:1", "name": "Game", "kind": "game", "target": "C:\\Games\\Game", "prepared": True}]
(directory / "apps.json").write_text(json.dumps(APPS))
machine = selene.Machine(directory)
GOOD = {"path": "C:\\Draw\\draw.exe", "folder": "C:\\Draw", "missing": False, "place": "", "bits": "x64", "draws": ["DirectX 11"], "complete": True, "writable": True, "running": []}
USE = {"files": "in place", "running": 1, "readable": True, "layers": ["d3d11.dll"], "driver": True, "closed": False, "age": 10, "others": 0}


def gpu(app="app:draw", **options):
    results.clear()
    done.clear()
    try:
        programs.gpu(selene, machine, argparse.Namespace(**{"app": app, "undo": False, "status": False, "wait": 0, "anyway": False, **options}))
    except selene.Problem as problem:
        assert "selene " not in problem.text, problem.text      # a hint for terminals comes apart from it
        return problem.details["code"]
    return results[-1]


def states():
    return {app["id"]: app["gpu"] for app in selene.known_apps(machine)}


# Windows' own programs, Store apps and links without a program are not offered.
assert states() == {"app:draw": "off", "app:help": "off", "app:note": None, "app:doc": None, "app:s!App": None, "steam:1": "ready"}
assert gpu("app:note") == gpu("app:s!App") == "protected"

# What can't work is refused, and nothing is copied.
for change, code in (({"missing": True}, "gone"), ({"place": "windows"}, "protected"), ({"place": "shared"}, "shared-folder"), ({"bits": "x86"}, "not-64-bit"), ({"bits": "arm64"}, "not-64-bit"),
                     ({"draws": ["OpenGL"]}, "no-directx"), ({"draws": []}, "no-directx"), ({"draws": ["Direct2D", "DirectX 11"]}, "direct2d"), ({"writable": False}, "read-only")):
    answers["Inspect"] = {**GOOD, **change}
    assert gpu() == code and not done, code
answers.update(Inspect={**GOOD, "draws": []}, States=["in place"])
assert gpu(anyway=True)[1]["running"] is False and done == [("C:\\Draw\\draw.exe", None)]
answers["Inspect"] = {**GOOD, "draws": [], "complete": False}      # nothing is claimed after half a look
assert gpu()[1]["id"] == "app:draw"

# The files count for every program in the folder. Success means that they are really there.
answers["Inspect"] = GOOD
assert gpu()[1]["others"] == ["Draw Helper"] and states()["app:draw"] == states()["app:help"] == "ready"
answers["States"] = ["none"]
assert gpu() == "not-in-place"

# Only a measurement says that the GPU is used, and not being able to look says nothing.
CLOSED, NOTHING = {"running": 0, "readable": False, "layers": [], "driver": False}, {"layers": [], "driver": False}
for change, found, used, state in (
        ({}, [(9, 1.5)], True, "used"), (CLOSED, [], None, "used"), ({**NOTHING, "readable": False}, [], None, "used"), (NOTHING, [], False, "unused"),
        ({}, [(9, 0)], False, "unused"), ({}, [], None, "unused"),           # no context, or a computer that doesn't count
        ({}, [(99, 5)], False, "unused"),                                    # it began before the program did
        ({"others": 1}, [(9, 5)], None, "unused"), ({"others": 1}, [(9, 5), (8, 2)], True, "used"), ({"files": "replaced"}, [], None, "replaced")):
    answers["Use"] = {**USE, **change}
    programs.contexts = lambda machine: found
    text, fields = gpu(status=True)
    assert fields["used"] is used and states()["app:draw"] == state, (change, text, states())
    assert ("uses your GPU:" in text) == (used is True), text
# A program that closes at once is news, unless the GPU worked for it before.
answers["Use"] = {**USE, **CLOSED, "closed": True}
programs.note(selene, machine, [APPS[0]], files="in place", seen="used")
assert gpu(status=True)[1]["closed"] and states()["app:draw"] == "used"
programs.note(selene, machine, [APPS[0]], seen=None)
assert "may be the reason" in gpu(status=True)[0] and states()["app:draw"] == "closed"
# An answer can take long to arrive. The program's context is as old by then.
assert programs.worked([(20, 1.5)], {"age": 1, "others": 0}, 19) == 1.5 and programs.worked([(20, 1.5)], {"age": 1, "others": 0}, 0) == 0

# After an update, the list tells that the files are gone, until they are added again or removed.
answers.update(States=["none", "in place"])
programs.look(selene, machine)
assert states()["app:draw"] == "replaced" and states()["app:help"] == "ready"
answers.update(Use=USE)
assert gpu(undo=True) == "still-open" and not done
answers.update(Use={**USE, "running": 0})
assert gpu(undo=True)[1]["id"] == "app:draw" and done == [("C:\\Draw\\draw.exe", "Remove")] and states()["app:draw"] == states()["app:help"] == "off"
assert not json.loads((directory / "gpu.json").read_text())
for path in directory.iterdir():
    path.unlink()
directory.rmdir()
print("setup/programs.py: all checks passed")
