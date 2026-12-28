"""Tests what setup/selene does on Linux for Windows without test mode: the VM's keys, the policy,
the firmware's variables, and which ISOs work. test-cli.sh runs this. It needs no VM."""
import hashlib, importlib.machinery, importlib.util, json, re, struct, subprocess, sys, tempfile, types
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
loader = importlib.machinery.SourceFileLoader("selene", str(HERE / "selene"))
selene = importlib.util.module_from_spec(importlib.util.spec_from_loader("selene", loader))
sys.modules["selene"] = selene
loader.exec_module(selene)
signing, problems = selene.part("signing"), selene.part("problems")


def refused(function, *arguments):
    try:
        function(*arguments)
    except selene.Problem as problem:
        return problem.text
    raise AssertionError(f"{function.__name__} accepted {arguments}")


def test_keys_and_policy(machine):
    signing.make_keys(selene, machine)
    folder = machine.path("keys")
    assert folder.stat().st_mode & 0o777 == 0o700 and all(path.stat().st_mode & 0o077 == 0 for path in folder.glob("*.key"))
    before = {path.name: path.read_bytes() for path in folder.iterdir()}
    assert sorted(before) == ["driver.crt", "driver.key", "kek.crt", "kek.key", "pk.crt", "pk.key"]
    signing.make_keys(selene, machine)
    assert before == {path.name: path.read_bytes() for path in folder.iterdir()}        # they stay the same

    # openssl accepts the signature, and the policy names this VM's certificates and nothing else changed.
    signed, plain = machine.path("policy.cip"), machine.path("policy.bin")
    signing.write_policy(selene, machine, signed)
    subprocess.run(["openssl", "cms", "-verify", "-binary", "-inform", "DER", "-in", signed, "-CAfile", folder / "kek.crt", "-purpose", "any", "-out", plain],
                   check=True, capture_output=True)
    policy, prepared = plain.read_bytes(), (HERE / "signing/policy.bin").read_bytes()
    for mark, name in ((signing.POLICY_SIGNER, "kek"), (signing.DRIVER_SIGNER, "driver")):
        place = prepared.index(mark)
        assert policy[place:place + 32] == hashlib.sha256(signing.signed_part(signing.certificate(machine, name))).digest()
        prepared = prepared.replace(mark, policy[place:place + 32])
    assert policy == prepared

    # Windows gets the driver's key alone, locked.
    password = signing.driver_key(selene, machine, machine.path("driver.pfx"))
    opened = subprocess.run(["openssl", "pkcs12", "-in", machine.path("driver.pfx"), "-passin", "stdin", "-nodes"], input=password + "\n", capture_output=True, text=True, check=True).stdout
    assert opened.count("BEGIN PRIVATE KEY") == 1 and opened.count("BEGIN CERTIFICATE") == 1 and "Driver Signer" in opened
    (folder / "driver.key").rename(folder / "away")
    assert "backup" in refused(signing.driver_key, selene, machine, machine.path("driver.pfx")) and "driver.key" in refused(problems.keys, selene, machine)
    (folder / "away").rename(folder / "driver.key")
    problems.keys(selene, machine)

    # Damaged keys and those of another VM are noticed, and replaced only before Windows is installed.
    (folder / "driver.key").write_text("garbage")
    assert "damaged" in refused(problems.keys, selene, machine) and "damaged" in refused(signing.driver_key, selene, machine, machine.path("driver.pfx"))
    (folder / "driver.key").write_bytes(before["driver.key"])
    machine.config["driver_certificate"] = "that of another VM"
    assert "another VM" in refused(problems.keys, selene, machine) and "another VM" in refused(signing.driver_key, selene, machine, machine.path("driver.pfx"))
    del machine.config["driver_certificate"]
    (folder / "kek.crt").write_text("garbage")
    (folder / "driver.key").chmod(0o644)
    signing.make_keys(selene, machine)
    problems.keys(selene, machine)
    assert (folder / "driver.key").read_bytes() == before["driver.key"] and (folder / "driver.key").stat().st_mode & 0o777 == 0o600
    assert (folder / "kek.key").read_bytes() != before["kek.key"] and not (folder / "openssl.cnf").exists()


def test_discs(machine):
    """Folders may have any name."""
    folder = machine.path("a=b, c\\d 'ü'")
    folder.mkdir()
    (folder / "file.txt").write_text("text")
    for source, inside in ((folder, ""), (folder / "file.txt", "file.txt")):
        selene.make_disc(folder / "made.iso", "NAME", source, inside)
        assert b"FILE.TXT" in (folder / "made.iso").read_bytes()
        (folder / "made.iso").unlink()


def test_downloads(machine):
    """A full drive ends a download at once, and a server that talks nonsense is asked again."""
    class Answer:
        status = 200

        def __enter__(self):
            return self

        def __exit__(self, *_error):
            pass

        def read(self, _size):
            raise OSError(28, "No space left on device")
    release, waits = {"url": "https://example.invalid/", "size": 9, "sha256": ""}, []
    real = selene.urllib.request.urlopen, selene.time.sleep
    selene.time.sleep = waits.append

    def nonsense(*_arguments, **_options):
        raise selene.http.client.BadStatusLine("nonsense")
    try:
        selene.urllib.request.urlopen = lambda *_arguments, **_options: Answer()
        assert "is full" in refused(selene.download_large, release, machine.path("big")) and not waits
        selene.urllib.request.urlopen = nonsense
        assert "nonsense" in refused(selene.download_large, release, machine.path("big")) and len(waits) == 9
        assert "nonsense" in refused(selene.download, release, machine.path("small"))
    finally:
        selene.urllib.request.urlopen, selene.time.sleep = real


def empty_store(size=0x84000, area=0x40000):
    """An empty variable store as edk2 makes it."""
    head = bytes(16) + signing.NVDATA_VOLUME.bytes_le + struct.pack("<Q", size) + b"_FVH" + bytes(4) + struct.pack("<H", 72) + bytes(22)
    head += signing.AUTH_VARIABLES.bytes_le + struct.pack("<LBB", area - 72, 0x5A, 0xFE) + bytes(6)
    return head.ljust(size, b"\xff")


def variables(store):
    found, place = {}, 100
    while store[place:place + 2] == b"\xaa\x55":
        name, data = struct.unpack_from("<LL", store, place + 36)
        begin = place + 60 + name
        found[store[place + 60:begin - 2].decode("utf-16-le")] = store[begin:begin + data]
        place = begin + data + -(begin + data - place) % 4
    assert not store[place:0x40000].strip(b"\xff")
    return found


def test_variables(machine):
    template, target = machine.path("template"), machine.path("vars.fd")
    template.write_bytes(empty_store())
    signing.write_variables(selene, machine, template, target)
    found = variables(target.read_bytes())
    assert list(found) == ["CustomMode", "KEK", "PK", "SecureBootEnable", "db", "dbx"] and found["SecureBootEnable"] == b"\1"
    assert signing.certificate(machine, "pk") in found["PK"] and signing.certificate(machine, "kek") in found["KEK"]
    assert signing.certificate(machine, "driver") not in b"".join(found.values())
    for name in ("windows-2011", "windows-2023"):
        assert (HERE / f"signing/{name}.der").read_bytes() in found["db"]
    # A store that comes with somebody else's keys gives the same: they are dropped.
    template.write_bytes(target.read_bytes())
    signing.write_variables(selene, machine, template, target)
    assert variables(target.read_bytes()).keys() == found.keys() and target.read_bytes().count(signing.certificate(machine, "kek")) == 1
    for broken in (b"\xff" * 0x84000, empty_store().replace(b"_FVH", b"_XXX"), empty_store(area=0x2000)):
        template.write_bytes(broken)
        assert "doesn't know" in refused(signing.write_variables, selene, machine, template, target)


def iso(path, *images):
    text = "".join(f'<IMAGE INDEX="{number}"><NAME>{name}</NAME><TOTALBYTES>5</TOTALBYTES><WINDOWS><ARCH>9</ARCH><EDITIONID>{edition}</EDITIONID><LANGUAGES><DEFAULT>de-DE</DEFAULT></LANGUAGES>'
                   f"<VERSION><BUILD>{build}</BUILD><SPBUILD>{patch}</SPBUILD></VERSION></WINDOWS></IMAGE>" for number, name, edition, build, patch in images)
    path.write_bytes(b"iso" * 1000 + f"<WIM>{text}</WIM>".encode("utf-16-le"))
    return path


def test_isos(machine):
    def pro(build, patch):
        return iso(machine.path("w.iso"), (1, "Windows 11 Home", "Core", build, patch), (6, "Windows 11 Pro", "Professional", build, patch))
    for build, patch, update in ((26100, 1742, True), (26200, 8037, True), (26200, 8327, True), (26200, 8328, False), (26100, 9000, False), (26300, 9457, False)):
        found = selene.check_iso(pro(build, patch))
        assert (found["index"], found["language"], found["build"], found["update"]) == (6, "de-DE", f"{build}.{patch}", update)
    for build, patch in ((22631, 5000), (26100, 863)):
        assert "too old" in refused(selene.check_iso, pro(build, patch))
    assert "needs Windows 11" in refused(selene.check_iso, pro(19045, 1))
    assert "no Windows 11 Pro" in refused(selene.check_iso, iso(machine.path("h.iso"), (1, "Windows 11 Home", "Core", 26200, 9000)))
    # What the user agrees to names the download only if there is one.
    options = types.SimpleNamespace(update=None)
    assert "4.8 GB" in selene.notice(options, {"update": True}) and "@" not in selene.notice(options, {"update": True})
    assert "GB" not in selene.notice(options, {"update": False}) and "@" not in selene.notice(options, {"update": False})
    options.update = Path("file")
    assert "have already" in selene.notice(options, {"update": True}) and "4.8" not in selene.notice(options, {"update": True})


def test_progress(machine):
    disk = bytearray(selene.progress_disk())
    machine.path("progress.img").write_bytes(disk)
    assert selene.read_progress(machine) == ([], set())
    disk[70000:70000] = b"selene: Copying\r\nselene: Adding\r\n[== 10.0% ]\r\n[=== 12.5% ]"
    machine.path("progress.img").write_bytes(disk)
    steps, percent = selene.read_progress(machine)
    assert steps == ["Copying", "Adding"] and {value for _, value in percent} == {10.0, 12.5}


def test_watching(machine):
    """Setup follows Windows PE to its end, also when QEMU goes away in the middle of an answer."""
    said, moments = [], iter([(b"", True), (b"selene: Copying\r\n", True), (b"selene: Copying\r\n 50.0%", True), (b"selene: Copying\r\n 50.0%selene: done\r\n", False)])

    class Fake:
        on = True
        config = {"computer_start": selene.computer_start()}

        def path(self, name):
            return machine.path(name)

        def pid(self):
            text, self.on = next(moments)
            machine.path("progress.img").write_bytes(text)
            return 1 if self.on else None

        def qmp(self, *_commands):
            raise selene.Problem("QEMU: QEMU closed the connection")
    real, selene.time.sleep = selene.time.sleep, lambda _seconds: None
    detail, selene.detail = selene.detail, lambda text, done, _total: said.append((text, done))
    try:
        selene.watch_copying(Fake(), said.append)
        assert said == ["Copying", ("Copying", 50.0)]
        moments = iter([(b"selene: FAILED: No disk.\r\nError: 112\r\n\r\nThere is not enough space.\r\n", True)])
        Fake.cut_power = lambda _machine: None
        assert "No disk.\nError: 112 There is not enough space.\nThe next try" in refused(selene.watch_copying, Fake(), said.append)
        moments = iter([(b"selene: Copying\r\n", False)])
        assert "stopped during" in refused(selene.watch_copying, Fake(), said.append)
        machine.path("qemu.pid").touch()            # QEMU was killed before Windows PE had turned the VM off
        moments = iter([(b"selene: done\r\n", False)])
        assert "stopped during" in refused(selene.watch_copying, Fake(), said.append)
        machine.path("qemu.pid").unlink()
    finally:
        selene.time.sleep, selene.detail = real, detail


def test_interruptions(machine):
    """What an interrupted installation goes on with, and an ISO that was moved."""
    done = {"stage": "installing", "step": "apply", "computer_start": selene.computer_start()}
    machine.path("progress.img").write_bytes(b"selene: done\r\n")
    for change, killed, again in (({}, False, False), ({}, True, True), ({"computer_start": "earlier"}, False, True), ({"step": "first-start"}, False, False), ({"step": "started"}, False, True)):
        machine.path("config.json").write_text(json.dumps({**done, **change}))
        machine.path("qemu.pid").unlink(missing_ok=True)
        if killed:
            selene.Machine(machine.dir).cut_power()
        assert selene.starts_over(selene.Machine(machine.dir)) == again, change
    machine.path("progress.img").write_bytes(b"selene: Copying\r\n")
    machine.path("config.json").write_text(json.dumps({**done, "iso": str(machine.path("moved.iso"))}))
    moved = selene.Machine(machine.dir)
    assert selene.starts_over(moved) and "isn't in its place" in refused(selene.find_iso, moved, None)
    machine.path("other.iso").write_bytes(b"something")
    assert "doesn't look like" in refused(selene.find_iso, moved, machine.path("other.iso")) and moved.config["iso"].endswith("moved.iso")
    selene.find_iso(moved, iso(machine.path("new.iso"), (6, "Windows 11 Pro", "Professional", 26200, 8037)))
    assert moved.config["iso"].endswith("new.iso") and moved.config["update"] and moved.config["index"] == 6
    for name in ("config.json", "progress.img", "qemu.pid"):
        machine.path(name).unlink(missing_ok=True)


def test_failed_drivers(machine):
    """Why the drivers could not be installed is always told, whatever Windows says afterwards."""
    bundle, sent = machine.path("bundle"), []
    bundle.mkdir()
    machine.path("config.json").write_text(json.dumps({"stage": "windows", "signing": "own", "memory": 4, "ssh_port": 1}))
    signing.make_keys(selene, machine)
    good = {"secure_boot": True, "test_mode": False, "policy": True, "memory_integrity": False, "drivers": {}}
    answers = [json.dumps(good), "", json.dumps({**good, "memory_integrity": True})]
    real = selene.check_bundle, selene.run

    class Fake(selene.Machine):
        def pid(self):
            return 1

        def wait_reachable(self):
            pass

        def ssh(self, command, *_arguments):
            sent.append(command)
            installs = "install-drivers.ps1" in command
            return types.SimpleNamespace(returncode=1 if installs else 0, stdout=answers.pop(0) if "CiTool" in command else "", stderr="There is not enough space on the disk." if installs else "")

    def copy(*command, **options):
        if command[0] != "scp":
            return real[1](*command, **options)
        key = next(path for path in command if str(path).endswith("driver-key.pfx"))
        sent.append(key.with_suffix(".txt").read_text())
        return types.SimpleNamespace(returncode=0)
    selene.check_bundle, selene.run = lambda _bundle: {"version": "1"}, copy
    try:
        texts = [refused(selene.install_drivers, Fake(machine.dir), bundle) for _ in range(3)]
    finally:
        selene.check_bundle, selene.run = real
        machine.path("config.json").unlink()
    assert all("not enough space" in text for text in texts) and "installed." not in texts[0] and "didn't tell" not in texts[1] and "Memory integrity is on" in texts[2]
    assert len(sent[1]) == 48 and not any(sent[1] in command for command in [*sent[:1], *sent[2:]])       # nobody can read the password in a command


def test_answer_files(_machine):
    for name in ("autounattend.xml.in", "unattend.xml.in", "windows-pe.cmd"):
        text = selene.fill_in(name, LANGUAGE="en-US", TIMEZONE="Europe/Paris", PASSWORD="a&b<c", INDEX=6, POLICY=signing.POLICY_ID).decode()
        assert not re.search("@(?!NAMES)[A-Z]+@", text) and text.count("\n") == text.count("\r\n"), name
        if "xml" in name:
            selene.ElementTree.fromstring(text)


def test_windows_answers(_machine):
    good = {"secure_boot": True, "test_mode": False, "policy": True, "memory_integrity": False, "drivers": {"Selene": 0, "SeleneMemory": 0}}
    problems.trusted(selene, good)
    problems.trusted(selene, {**good, "drivers": {"Selene": 0}})
    problems.memory_integrity(selene, good)
    for change, words in (({"secure_boot": False}, "Secure Boot is off"), ({"test_mode": True}, "test mode"), ({"policy": False}, "policy"),
                          ({"drivers": {"Selene": 52, "SeleneMemory": 0}}, "refuses the graphics driver"), ({"drivers": {"Selene": 43, "SeleneMemory": 0}}, "problem 43"), ({"drivers": {"SeleneMemory": 0}}, "isn't installed")):
        assert words in refused(problems.trusted, selene, {**good, **change})
    assert "Core isolation" in refused(problems.memory_integrity, selene, {**good, "memory_integrity": True})


def test_starts(machine):
    """A VM without the field "signing" is one in test mode, and starts as it always did."""
    seen = []

    class Process:
        def __init__(self, command, **_options):
            seen.append(command)

        def poll(self):
            return None
    settings = {"stage": "ready", "firmware": ["code", "qcow2", "vars", "qcow2"], "memory": 1, "cpus": 2, "resolution": [800, 600], "hostmem": 256,
                "render_node": "node", "rdp_listen": "127.0.0.1", "games_disk": "/games.qcow2", "iso": "/w.iso", "update": True}
    real, selene.subprocess.Popen = selene.subprocess.Popen, Process
    selene.Machine.qmp = lambda *_arguments: None
    selene.give_back_options = list
    selene.sound_system = lambda: "none"
    try:
        for change, install in (({}, None), ({"signing": "own"}, None), ({"signing": "own"}, "apply"), ({"signing": "own"}, "first-start")):
            machine.path("config.json").write_text(json.dumps({**settings, **change}))
            selene.Machine(machine.dir).boot(install=install)
    finally:
        selene.subprocess.Popen = real
    old, new, apply, first = (" ".join(command) for command in seen)
    assert "smm=off" in old and "secure" not in old and "usb-storage" not in old and "format=qcow2,file=" in old
    for command in (new, apply, first):
        assert "smm=on" in command and "driver=cfi.pflash01,property=secure,value=on" in command
        assert "if=pflash,format=qcow2,readonly=on" in command and "if=pflash,format=raw,file=" in command      # Fedora and openSUSE
    assert all(word in apply for word in ("answers.iso", "update.iso", "progress.img")) and "games" not in apply
    assert "answers.iso" not in first and "games" in first and "cache=unsafe" in first and "cache=unsafe" not in new


with tempfile.TemporaryDirectory() as scratch:
    for test in [value for name, value in list(globals().items()) if name.startswith("test_")]:
        test(selene.Machine(scratch))
print("setup/signing.py: all checks passed")
