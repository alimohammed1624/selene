"""The command "selene check": looks for everything that can keep Selene from working.
setup/selene loads this file and hands itself over."""
import shutil
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LOW = 5 << 30           # Windows pauses when the drive with its disk is full


def check(selene, machine, _options):
    machine.require("ready", "windows")
    config = machine.config
    off = not machine.pid()
    tests = [
        ("Virtualization", "KVM works", selene.check_kvm),
        ("Graphics card", None, lambda: selene.find_gpu(config["render_node"])[1]),
        ("QEMU", "It can share your graphics card", lambda: selene.check_qemu(config["render_node"])),
        ("Vulkan for virtual machines", "virglrenderer works", selene.check_render_server),
        ("Firmware", "The files that Windows starts with are there", lambda: firmware(selene, config)),
        ("Other programs", "All of them are installed", selene.check_programs),
        ("Single windows", "FreeRDP is installed", lambda: selene.find_freerdp(single=True)),
        ("Disk space", None, lambda: disk(selene, machine)),
    ]
    if off:
        tests.append(("Memory", "Enough is free to start Windows", lambda: selene.check_memory(config["memory"])))
    else:
        tests += [
            ("Windows", "It answers", lambda: answers(selene, machine)),
            ("GPU in Windows", None, lambda: gpu(selene, machine)),
            ("Remote Desktop", "It answers", lambda: remote(selene, machine)),
            ("Unused memory", "Windows gives it back to Linux", lambda: memory(selene, machine)),
        ]
    selene.say("Looking for problems")
    with ThreadPoolExecutor(4) as pool:
        found = list(pool.map(lambda test: one(selene, *test), tests))
    wrong = sum(not entry["ok"] for entry in found)
    if not selene.Output.json:
        for entry in found:
            selene.say(f"{'ok' if entry['ok'] else 'PROBLEM':<8} {entry['name']}: {entry['text']}")
        if off:
            selene.say("Windows is off. Start it to check the rest")
    selene.result("No problems found" if not wrong else f"{wrong} {'problem' if wrong == 1 else 'problems'} found", checks=found, off=off)


def one(selene, name, good, test):
    try:
        answer = test()
        return {"name": name, "ok": True, "text": good or answer, "code": None}
    except selene.Problem as problem:
        return {"name": name, "ok": False, "text": problem.text if selene.Output.json else str(problem), "code": problem.details["code"]}


def firmware(selene, config):
    if missing := [path for path in (config["firmware"][0],) if not Path(path).is_file()]:
        raise selene.Problem(f"{missing[0]} is missing. It belongs to the UEFI firmware for virtual machines (OVMF).", "missing", hint=selene.PACKAGES)


def disk(selene, machine):
    free = shutil.disk_usage(machine.dir).free
    if free < LOW:
        raise selene.Problem(f"Only {selene.size(free)} is free where the VM lives. Windows pauses when that is full.", "disk")
    return f"{selene.size(free)} is free where the VM lives"


def answers(selene, machine):
    if not machine.reachable():
        raise selene.Problem("It doesn't answer. It may still be starting. If that lasts, restart it.", "restart")


def gpu(selene, machine):
    if name := selene.guest_gpu(machine):
        return name
    raise selene.Problem("Programs in Windows can't see your graphics card. Update the drivers.", "drivers")


def remote(selene, machine):
    if not selene.rdp_answers(machine, 3):
        raise selene.Problem("It doesn't answer, so no window can open. Restart Windows.", "restart")


def memory(selene, machine):
    if not selene.gives_back(machine)[0]:
        raise selene.Problem("Windows can't give it back, because the driver for that is missing or doesn't work. Update the drivers.", "drivers")
