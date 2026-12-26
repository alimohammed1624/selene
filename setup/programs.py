"""Any program with your GPU, and choosing a program by looking through Windows: the
commands "selene gpu" and "selene browse". setup/selene loads this file and hands itself over."""
import argparse, base64, json, os, re, time
from pathlib import Path

STATE = "gpu.json"      # for each program: files (in place, replaced) and seen (used, unused, closed)


def windows(selene, machine, name, *words, seconds=60):
    """Call a function of guest/selene-programs.cs, as administrator."""
    selene.ensure_helper(machine)
    given = ", ".join(f"[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{base64.b64encode(word.encode()).decode()}'))" for word in words)
    answer = machine.ssh("$ErrorActionPreference = 'Stop'; $null = [Reflection.Assembly]::LoadFrom(\"$env:ProgramFiles\\Selene\\selene-apps.exe\"); "
                         f"try {{ [Console]::Out.Write([SelenePrograms]::{name}({given})) }} catch {{ $e = $_.Exception; while ($e.InnerException) {{ $e = $e.InnerException }}; "
                         "[Console]::Error.Write($e.Message); exit 8 }", seconds)
    if answer.returncode == 8:
        raise selene.Problem(f"Windows says: {answer.stderr.strip()}", "windows")
    try:
        return json.loads(answer.stdout)
    except ValueError:
        raise selene.Problem(f"Windows did not answer: {selene.windows_error(answer)}", "no-answer") from None


# --- Which programs are set up -------------------------------------------------

def offered(app):
    """Whether files may go beside this program. Windows' own programs and Store apps are protected."""
    target = app.get("target", "").casefold()
    return app["kind"] == "game" or (app["kind"] == "program" and target.endswith(".exe") and target[1:3] == ":\\"
                                     and not target[2:].startswith("\\windows\\") and "\\windowsapps\\" not in target)


def folder(app):
    return app["target"].rpartition("\\")[0].casefold()


def describe(app, notes):
    """off, ready (the files are there), used, unused or closed (what happened when it was
    last opened), replaced, or None if it isn't offered."""
    note = notes.get(app["id"], {})
    if not offered(app):
        return None
    if app["kind"] == "game" and not app.get("prepared") or app["kind"] != "game" and not note.get("files"):
        return "off"
    return "replaced" if note.get("files") == "replaced" else note.get("seen") or "ready"


def mark(selene, machine, found):
    """Add to each program how it stands with the GPU."""
    notes = selene.saved(machine, STATE, {})
    return [{**app, "gpu": describe(app, notes)} for app in found]


def note(selene, machine, apps, **changes):
    """Remember this about these programs. None forgets it."""
    with machine.alone("config.lock"):
        notes = selene.saved(machine, STATE, {})
        for app in apps:
            entry = {**notes.get(app["id"], {}), **changes}
            notes[app["id"]] = {name: value for name, value in entry.items() if value}
        selene.save_json(machine, STATE, {name: entry for name, entry in notes.items() if entry})


def look(selene, machine):
    """See whether the files are still beside the programs: an update may have replaced them."""
    apps = [app for app in selene.known_apps(machine) if app["kind"] == "program" and offered(app)]
    if not apps:
        return
    notes = selene.saved(machine, STATE, {})
    states = []
    for first in range(0, len(apps), 100):          # a command line in Windows has 32,767 characters at most
        states += windows(selene, machine, "States", json.dumps([app["target"] for app in apps[first:first + 100]]), seconds=120)
    for app, state in zip(apps, states):
        # An update can also move the program to a new folder, without the files.
        state = "replaced" if state == "none" and notes.get(app["id"], {}).get("files") else state
        if state != "none" and notes.get(app["id"], {}).get("files") != state:
            note(selene, machine, [app], files=state)


def neighbours(selene, machine, app):
    """This program and the others on the list that share its folder, and so its files."""
    others = [other for other in selene.known_apps(machine) if other["kind"] == "program" and offered(other) and folder(other) == folder(app) and other["id"] != app["id"]]
    return [app, *others]


# --- The command "gpu" ------------------------------------------------------------

def gpu(selene, machine, options):
    machine.require("ready")
    selene.look_once(machine)
    app = selene.find_app(machine, options.app)
    if app["kind"] == "store" or not offered(app):
        raise selene.Problem(f"{app['name']} belongs to Windows or comes from the Store. Windows protects its folder, so nothing can be added to it.", "protected")
    selene.start_if_off(machine)
    if options.status:
        return use(selene, machine, app, options.wait)
    if options.undo:
        return undo(selene, machine, app)
    if app["kind"] == "game":
        options.path = app["id"]
        note(selene, machine, [app], seen=None)
        return selene.game(machine, options)
    return set_up(selene, machine, app, options.anyway)


def set_up(selene, machine, app, anyway):
    selene.say(f"Looking at {app['name']}")
    about = windows(selene, machine, "Inspect", app["target"])
    name = app["name"]
    if about["missing"]:
        raise selene.Problem(f"{name} isn't in Windows any more: there is no file {app['target']}.", "gone")
    if about["place"] == "shared":
        raise selene.Problem(f"{name} lies in {about['folder']}, together with other files. The files for the GPU would affect every program there. "
                             "Move it to a folder of its own in Windows, and add it again.", "shared-folder")
    if about["place"]:
        raise selene.Problem(f"{name} belongs to Windows or comes from the Store. Windows protects its folder, so nothing can be added to it.", "protected")
    if about["bits"] != "x64":
        kind = {"x86": "a 32-bit program", "arm64": "a program for ARM processors"}.get(about["bits"], "not an ordinary Windows program")
        raise selene.Problem(f"{name} is {kind}. Only 64-bit programs can use your GPU so far. Perhaps there is a 64-bit version of it.", "not-64-bit")
    # If there was no time to look at all of it, the measurement tells later.
    if not anyway and about["complete"] and not {"DirectX 11", "DirectX 12"} & set(about["draws"]):
        if "Vulkan" in about["draws"]:
            found = "It names Vulkan, and Vulkan programs use your GPU by themselves."
        elif about["draws"]:
            found = f"It names only {' and '.join(about['draws'])}, which these files aren't made for."
        else:
            found = "It probably draws with the processor."
        raise selene.Problem(f"Nothing was added, because {name} shows no sign of DirectX 11 or 12. {found}", "no-directx", hint="To add the files all the same, use --anyway.", draws=about["draws"])
    if not anyway and "Direct2D" in about["draws"]:
        raise selene.Problem(f"{name} can also draw with Direct2D, which these files don't support. Some such programs don't open any more with them. Selene then offers to remove the files.", "direct2d",
                             hint="To add the files all the same, use --anyway. You can undo it.", draws=about["draws"])
    if not about["writable"]:
        raise selene.Problem(f"Nothing was added, because Windows doesn't allow changes to {about['folder']}.", "read-only")
    if about["running"] and windows(selene, machine, "States", json.dumps([about["path"]])) != ["none"]:
        # Windows doesn't let anyone replace files that are in use.
        raise selene.Problem(f"{name} is open. Close it first, and wait a moment if it goes on in the background.", "still-open")
    selene.say(f"Adding DXVK and vkd3d-proton to {about['folder']}")
    selene.direct3d(machine, about["path"])
    if windows(selene, machine, "States", json.dumps([about["path"]])) != ["in place"]:
        raise selene.Problem(f"The files for {name} were copied, but Windows changed or removed them again. A virus scanner may have done that.", "not-in-place")
    together = neighbours(selene, machine, app)
    note(selene, machine, together, files="in place", seen=None)
    running = bool(about["running"])
    others = [other["name"] for other in together[1:]]
    selene.result(f"The files are in place. {'Close ' + name + ' and open it again' if running else 'Open ' + name} to see whether it uses your GPU."
                  + (f" They also count for {', '.join(others)}, in the same folder." if others else ""), id=app["id"], running=running, others=others)


def undo(selene, machine, app):
    game = app["kind"] == "game"
    path = selene.prepared_folder(machine, app) if game else app["target"]
    about = windows(selene, machine, "Inspect", app["target"]) if not game else None
    open_now = windows(selene, machine, "Use", path if game else path.rpartition("\\")[0], "0") if path else {"running": 0}
    if open_now["running"]:
        # Windows doesn't let anyone delete files that are in use.
        raise selene.Problem(f"{app['name']} is open. Close it first, and wait a moment if it goes on in the background.", "still-open")
    if path and (game or not about["missing"]):
        if not game and not about["writable"]:
            raise selene.Problem(f"Nothing was changed, because Windows doesn't allow changes to {about['folder']}.", "read-only")
        selene.say(f"Removing the files from {path if game else about['folder']}")
        selene.direct3d(machine, path, "Remove")
    if game:
        selene.note_prepared(machine, app["target"], argparse.Namespace(undo=True, status=False), app)
    note(selene, machine, [app] if game else neighbours(selene, machine, app), files=None, seen=None)
    selene.result(f"The folder of {app['name']} is as it was", id=app["id"])


def contexts(machine):
    """What Linux knows about the programs in Windows that use the GPU: how long each has
    been doing that, and its time on the GPU in seconds. QEMU's GPU library runs every one in
    a process of its own. Nothing if this computer doesn't count it."""
    parents, found = {}, []
    for file in Path("/proc").glob("[0-9]*/stat"):
        try:
            rest = file.read_text().rpartition(")")[2].split()
            parents[int(file.parent.name)] = int(rest[1]), int(rest[19])
        except (OSError, IndexError, ValueError):
            pass
    server = {pid for pid, (parent, _) in parents.items() if parent == machine.pid()}
    up, ticks = float(Path("/proc/uptime").read_text().split()[0]), os.sysconf("SC_CLK_TCK")
    for pid, (parent, start) in parents.items():
        if parent not in server:
            continue
        clients = {}
        for file in Path(f"/proc/{pid}/fdinfo").glob("*"):
            try:
                text = file.read_text()
            except OSError:
                continue
            # Several files can belong to one client of the GPU's driver.
            if client := re.search(r"^drm-client-id:\s*(\d+)", text, re.MULTILINE):
                clients[client[1]] = [int(time) for time in re.findall(r"^drm-(?:engine|cycles)-\w+:\s*(\d+)", text, re.MULTILINE)]
        if any(clients.values()):
            found.append((up - start / ticks, sum(sum(times) for times in clients.values()) / 1e9))
    return found


def worked(found, now, since):
    """GPU seconds that belong to this program for certain, 0 if there are none, or None if
    they may be those of another program. Windows was asked `since` seconds ago."""
    # Its contexts can't be older than the program itself. The clocks may differ a little.
    ours = sorted(seconds for age, seconds in found if age <= now["age"] + since + 2 and seconds > 0)
    if len(ours) <= now["others"]:
        return None if ours else 0
    return ours[0]              # the others could account for all the larger ones


def use(selene, machine, app, wait=0):
    """Whether the program uses the GPU now. Only a measurement counts: it has loaded the
    added files and Selene's driver, and Linux counted GPU time for it."""
    path = selene.prepared_folder(machine, app) if app["kind"] == "game" else app["target"].rpartition("\\")[0]
    asked = time.monotonic()
    now = windows(selene, machine, "Use", path, str(wait), seconds=wait + 60) if path else {"files": "none", "running": 0, "readable": False, "layers": [], "driver": False, "closed": False, "age": 0, "others": 0}
    loaded = bool(now["driver"] and now["layers"])
    found, busy, told = [], 0, time.monotonic()
    while loaded:
        found = contexts(machine)
        busy = worked(found, now, time.monotonic() - asked)
        # It may take a moment to draw after it has loaded everything.
        if busy or time.monotonic() > max(asked + wait, told + min(wait, 10)):
            break
        time.sleep(1)
    name = app["name"]
    # Not being able to look or to count, or a program that is closed, proves nothing.
    verdict = True if busy else False if now["running"] and now["readable"] and (not loaded or found and busy == 0) else None
    if now["files"] == "none":
        text = f"No files for the GPU are beside {name}."
    elif now["files"] == "replaced":
        text = f"An update of {name} replaced the files for the GPU. Add them again."
    elif verdict:
        text = f"{name} uses your GPU: it has loaded Selene's driver, and your graphics card has worked {busy:.1f} s for it so far."
    elif verdict is False:
        text = f"{name} is open and doesn't use your GPU" + (": it hasn't loaded the added files." if not now["layers"] else ", although it has loaded the added files.")
    elif loaded:
        text = f"{name} has loaded Selene's driver, but " + ("other programs in Windows use your GPU too, so its share can't be told apart." if now["others"] else "this computer doesn't tell how much your GPU works for it.")
    elif now["running"]:
        text = f"{name} is open, but Windows doesn't let anyone look into it, so nobody can tell whether it uses your GPU."
    elif now["closed"]:
        text = f"{name} closed soon after it opened. The added files may be the reason. To take them out, undo it."
    else:
        text = f"The files are in place. {name} isn't open now, so nobody can tell whether it uses your GPU."
    noted = selene.saved(machine, STATE, {}).get(app["id"], {})
    if now["files"] == "replaced" or now["files"] == "none" and noted.get("files"):
        note(selene, machine, [app], files="replaced", seen=None)
    elif now["closed"] and now["files"] == "in place" and noted.get("seen") != "used":
        note(selene, machine, [app], files="in place", seen="closed")
    elif verdict is not None and now["files"] == "in place":
        note(selene, machine, [app], files="in place", seen="used" if verdict else "unused")
    selene.result(text, id=app["id"], text=text, files=now["files"], running=bool(now["running"]), closed=now["closed"], used=verdict, layers=now["layers"], driver=now["driver"], busy=busy)


# --- The command "browse" ------------------------------------------------------------

def shown(selene, machine):
    """Programs that have a window, in either of Windows' two sessions."""
    selene.ensure_helper(machine)
    found = {}
    for where in ("windows", "desktop"):
        try:
            found |= {entry["path"].casefold(): entry for entry in selene.ask(machine, {"do": "shown"}, where=where)["programs"]}
        except selene.Problem as problem:
            if problem.details["code"] != "signed-out":     # that means there is no such session
                raise
    return {"programs": list(found.values())}


def browse(selene, machine, options):
    machine.require("ready")
    folder = re.sub("/", r"\\", options.folder or "")
    if not machine.pid():
        selene.start_if_off(machine)
    found = shown(selene, machine) if options.running else windows(selene, machine, "Browse", folder)
    if selene.Output.json:
        return selene.result("", **found)
    for entry in found.get("folders", []):
        selene.say(f"{'folder':<8} {entry['path']}")
    for entry in found["programs"]:
        selene.say(f"{'program':<8} {entry['path']}" + (f"  ({entry['about']})" if entry["about"] else ""))
    if not found.get("folders") and not found["programs"]:
        selene.say("Nothing here")
    return None
