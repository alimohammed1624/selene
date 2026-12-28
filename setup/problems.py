"""The command "selene check": looks for everything that can keep Selene from working.
setup/selene loads this file and hands itself over."""
import json, shutil
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LOW = 5 << 30           # Windows pauses when the drive with its disk is full

# What decides whether Windows loads our drivers. CiTool lists the policies that say which drivers it trusts.
DRIVERS = r"""
$guard = Get-CimInstance -Namespace root/Microsoft/Windows/DeviceGuard Win32_DeviceGuard
$policy = ((CiTool.exe --list-policies -json | Out-String | ConvertFrom-Json).Policies | Where-Object { "{$($_.PolicyID)}" -eq '@POLICY@' })
$drivers = @{}
foreach ($device in Get-PnpDevice -PresentOnly -InstanceId 'PCI\VEN_1AF4*' -ErrorAction SilentlyContinue) {
    $service = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName DEVPKEY_Device_Service).Data
    if ($service) { $drivers[$service] = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName DEVPKEY_Device_ProblemCode).Data }
}
try { $secure = Confirm-SecureBootUEFI } catch { $secure = $false }      # firmware without Secure Boot gives an error
@{ secure_boot = $secure
   test_mode = (Get-ItemProperty HKLM:\SYSTEM\CurrentControlSet\Control).SystemStartOptions -match 'TESTSIGNING'
   policy = [bool]($policy.IsEnforced -and $policy.IsAuthorized)
   memory_integrity = $guard.SecurityServicesRunning -contains 2
   drivers = $drivers } | ConvertTo-Json -Compress
"""


def check(selene, machine, _options):
    machine.require("ready", "windows", "installing")
    config = machine.config
    installing = config["stage"] == "installing"        # there is no Windows to ask yet
    off = not machine.pid()
    tests = [
        ("Virtualization", "KVM works", selene.check_kvm),
        ("Graphics card", None, lambda: selene.find_gpu(config["render_node"])[1]),
        ("QEMU", "It can share your graphics card", lambda: selene.check_qemu(config["render_node"], machine.own_key())),
        ("Vulkan for virtual machines", "virglrenderer works", selene.check_render_server),
        ("Firmware", "The files that Windows starts with are there", lambda: firmware(selene, machine)),
        ("Other programs", "All of them are installed", selene.check_programs),
        ("Single windows", "FreeRDP is installed", lambda: selene.find_freerdp(single=True)),
        ("Disk space", None, lambda: disk(selene, machine)),
    ]
    if machine.own_key() and not installing:
        tests.append(("Keys", "The keys of this VM are there", lambda: keys(selene, machine)))
    if off:
        tests.append(("Memory", "Enough is free to start Windows", lambda: selene.check_memory(config["memory"])))
    elif not installing:
        tests += [
            ("Windows", "It answers", lambda: answers(selene, machine)),
            ("GPU in Windows", None, lambda: gpu(selene, machine)),
            ("Memory integrity", "It is off, as Selene's drivers need it", lambda: memory_integrity(selene, ask_about_drivers(selene, machine))),
            ("Remote Desktop", "It answers", lambda: remote(selene, machine)),
            ("Unused memory", "Windows gives it back to Linux", lambda: memory(selene, machine)),
        ]
        if machine.own_key():
            tests.append(("Selene's drivers", "Windows trusts them, with Secure Boot on and without test mode", lambda: trusted(selene, ask_about_drivers(selene, machine))))
    selene.say("Looking for problems")
    with ThreadPoolExecutor(4) as pool:
        found = list(pool.map(lambda test: one(selene, *test), tests))
    if any(entry["name"] == "Memory integrity" and not entry["ok"] for entry in found):
        for entry in found:                 # an update of the drivers would not help
            if entry["code"] == "drivers":
                entry |= {"text": "It doesn't work while memory integrity is on.", "code": None}
    wrong = sum(not entry["ok"] for entry in found)
    if not selene.Output.json:
        for entry in found:
            selene.say(f"{'ok' if entry['ok'] else 'PROBLEM':<8} {entry['name']}: {entry['text']}")
        if off and not installing:
            selene.say("Windows is off. Start it to check the rest")
    selene.result("No problems found" if not wrong else f"{wrong} {'problem' if wrong == 1 else 'problems'} found", checks=found, off=off and not installing)


def one(selene, name, good, test):
    try:
        answer = test()
        return {"name": name, "ok": True, "text": good or answer, "code": None}
    except selene.Problem as problem:
        return {"name": name, "ok": False, "text": problem.text if selene.Output.json else str(problem), "code": problem.details["code"]}


def firmware(selene, machine):
    code, games = machine.config["firmware"][0], machine.config.get("games_disk")
    if not Path(code).is_file():
        raise selene.Problem(f"{code} is missing. It belongs to the UEFI firmware for virtual machines (OVMF).", "missing", hint=selene.PACKAGES)
    if machine.config["stage"] == "installing":         # setup makes the others
        return
    if missing := [name for name in ("disk.qcow2", "vars.fd") if not machine.path(name).is_file()]:
        raise selene.Problem(f"Files of this VM are missing in {machine.dir}: {', '.join(missing)}. Windows can't start without them. Put them back from your backup.")
    if games and not Path(games).is_file():
        raise selene.Problem(f"The disk for games is missing: {games}. Windows can't start without it. If it is on another drive, connect that drive.")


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


def keys(selene, machine):
    folder = machine.path("keys")
    if missing := [name for name in ("driver.key", "driver.crt", "kek.key", "kek.crt", "pk.key", "pk.crt") if not (folder / name).is_file()]:
        raise selene.Problem(f"{', '.join(missing)} is missing in {folder}. Without this VM's own keys, its drivers can't be updated. Put them back from your backup.")
    signing = selene.part("signing")
    if wrong := [name for name in signing.NAMES if signing.damaged(selene, machine, name)]:
        raise selene.Problem(f"In {folder}, these keys are damaged or don't match their certificates: {', '.join(wrong)}. Without this VM's own keys, its drivers can't be updated. Put them back from your backup.")
    if machine.config.get("driver_certificate", signing.fingerprint(machine)) != signing.fingerprint(machine):
        raise selene.Problem(f"The driver key in {folder} belongs to another VM, so Windows would refuse updated drivers. Put this VM's own keys back from your backup.")


def ask_about_drivers(selene, machine):
    """What Windows says about everything that decides whether our drivers may load."""
    answer = machine.ssh(DRIVERS.replace("@POLICY@", selene.part("signing").POLICY_ID), 90)
    try:
        return json.loads(answer.stdout)
    except ValueError:
        raise selene.Problem(f"Windows didn't tell which drivers it trusts. {selene.windows_error(answer)}", "restart") from None


def trusted(selene, found):
    """Whether Windows loads our drivers as setup arranged it, without test mode."""
    wrong = []
    if not found["secure_boot"]:
        wrong.append("Secure Boot is off.")
    if found["test_mode"]:
        wrong.append("Windows runs in test mode.")
    if not found["policy"]:
        wrong.append("Windows doesn't use the policy that names this VM's key.")
    for service, name in (("Selene", "The graphics driver"), ("SeleneMemory", "The driver that gives memory back")):
        problem = found["drivers"].get(service, 0 if service == "SeleneMemory" else "missing")      # older bundles have none
        if problem == "missing":
            wrong.append(f"{name} isn't installed.")
        elif problem in (39, 52):
            wrong.append(f"Windows refuses {name[0].lower()}{name[1:]}, because it doesn't trust its signature.")
        elif problem:
            wrong.append(f"{name} doesn't start (problem {problem} in Windows' Device Manager).")
    if wrong:
        raise selene.Problem(" ".join(wrong), "drivers")


def memory_integrity(selene, found):
    if found["memory_integrity"]:
        raise selene.Problem("Memory integrity is on in Windows. With it, Windows refuses Selene's drivers, or programs get wrong results from your graphics card. "
                             "In Windows, open Windows Security, Device security, Core isolation details, turn it off and restart Windows.")
