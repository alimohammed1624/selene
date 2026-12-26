#!/usr/bin/env python3
"""Tests moonlight.py without a VM: reading Moonlight's settings, and pairing with a server and a Moonlight that are not the real ones."""
import base64, hashlib, importlib.util, os, queue, sys, tempfile, types
from pathlib import Path

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("moonlight", Path(__file__).with_name("moonlight.py"))
moonlight = importlib.util.module_from_spec(spec)
spec.loader.exec_module(moonlight)

OURS, THEIRS, CLIENT = (base64.b64encode(text * 20).decode() for text in (b"our server", b"other server", b"this client"))


def pem(body, newline="\n"):
    return newline.join(["-----BEGIN CERTIFICATE-----", body[:64], body[64:], "-----END CERTIFICATE-----", ""])


def mark(body):
    return hashlib.sha256(base64.b64decode(body)).hexdigest().upper()


def settings(*servers, extra=""):
    """What Moonlight writes: Qt puts escaped line ends into a value."""
    hosts = "\n".join(f"{n}\\hostname=PC 100%\n{n}\\srvcert=@ByteArray({pem(server, chr(92) + 'n')})" for n, server in enumerate(servers, 1))
    return f"[General]\ncertificate=\"@ByteArray({pem(CLIENT, chr(92) + 'n')})\"\nuniqueid=1\n{extra}\n[hosts]\n{hosts}\nsize={len(servers)}\n"


class App(moonlight.Moonlight):
    def __init__(self, path):
        self.command, self.settings = ["moonlight"], path


class Problem(Exception):
    def __init__(self, text, code=None):
        super().__init__(text)
        self.code = code


with tempfile.TemporaryDirectory() as place:
    path = Path(place, "Moonlight.conf")
    app = App(path)

    # Only a Moonlight that knows this server, by its certificate, is paired.
    assert moonlight.paired_with(app.read(), pem(OURS)) is None
    path.write_text(settings(THEIRS))
    assert moonlight.paired_with(app.read(), pem(OURS)) is None
    path.write_text(settings(THEIRS, OURS))
    assert moonlight.paired_with(app.read(), pem(OURS)) == mark(CLIENT)

    # What the user has chosen in Moonlight stays.
    assert app.pictures([2560, 1440]) == ["--resolution", "2560x1440", "--bitrate", "35556"]
    path.write_text(settings(extra="bitrate=5000"))
    assert app.pictures([1920, 1080]) == ["--resolution", "1920x1080"]
    path.write_text(settings(extra="width=1280\nheight=720"))
    assert app.pictures([1920, 1080]) == []

    # Pairing: the first key can't be used, then a stranger is faster, then it works.
    path.write_text(settings(THEIRS))
    Path(place, "server.crt").write_text(pem(OURS))
    events, orders, starts = queue.Queue(), [], []
    server = types.SimpleNamespace(state=Path(place), port=1, log=None, clients=["OLD"], tell=orders.append)

    def following(_seconds):
        event = events.get_nowait() if not events.empty() else None
        if event and "clients" in event:
            server.clients = event["clients"]
        return event

    def start(*arguments, **_options):
        starts.append(arguments)
        if len(starts) == 1:
            events.put({"event": "unusable-key"})
        elif len(starts) == 2:
            events.put({"event": "paired", "clients": ["OLD", "STRANGER"]})
        else:
            path.write_text(settings(THEIRS, OURS))
            events.put({"event": "paired", "clients": ["OLD", mark(CLIENT)]})
        ended = iter([None, 1] if len(starts) == 2 else [])         # the second one gives up
        return types.SimpleNamespace(poll=lambda: next(ended, None) if len(starts) != 2 else next(ended, 1), terminate=lambda: None, wait=lambda _time=None: 0, kill=lambda: None)

    server.next, app.start = following, start
    selene = types.SimpleNamespace(say=lambda *_: None, Problem=Problem, die_with_parent=None)
    moonlight.pair(selene, server, app)
    assert len(starts) == 3 and {"unpair": "STRANGER"} in orders and {"unpair": "OLD"} not in orders
    pins = [order["pin"] for order in orders if "pin" in order]
    assert len(pins) == 3 and all(len(pin) == 4 and pin in arguments for pin, arguments in zip(pins, starts))
    # Known to each other, they don't pair again.
    moonlight.pair(selene, server, app)
    assert len(starts) == 3

# Single windows come back after a stream, unless Windows was opened from another place: they would take it back.
def closes(reason):
    """What stream says and whether single windows come back when Windows closes the session for this reason."""
    said, back, events = [], [], iter([{"event": "connected"}, {"event": "lost", "reason": reason, "code": 0}])
    server = types.SimpleNamespace(port=1, log=None, tell=lambda _order: None, close=lambda: None, next=lambda _seconds: next(events), process=types.SimpleNamespace(poll=lambda: None))
    app = types.SimpleNamespace(pictures=lambda _size: [], start=lambda *_, **__: types.SimpleNamespace(poll=lambda: None, terminate=lambda: None, wait=lambda _time=None: 0))
    nothing = lambda *_, **__: None
    fakes = {"Moonlight": lambda _selene: app, "Server": lambda *_: server, "gives_sound": lambda *_: True, "reach_windows": nothing,
             **dict.fromkeys(("find_server", "check_server", "prepare_sound", "pair"), nothing)}
    kept = {name: getattr(moonlight, name) for name in fakes}
    vars(moonlight).update(fakes)
    machine = types.SimpleNamespace(require=nothing, lock=nothing, locked=types.SimpleNamespace(close=nothing), pid=lambda: 1, path=str, config={"render_node": "gpu", "resolution": [1920, 1080]})
    selene = types.SimpleNamespace(say=lambda text, *_: said.append(text), Problem=Problem, die_with_parent=None, session_info=lambda _machine: {"mode": "windows"}, take_session=lambda *_: types.SimpleNamespace(close=nothing),
                                   rdp_answers=lambda *_: True, show_windows=back.append, **dict.fromkeys(("require_desktop", "start_if_off", "ensure_helper", "end_session", "result"), nothing))
    try:
        moonlight.stream(selene, machine, types.SimpleNamespace(words=[]))
    finally:
        vars(moonlight).update(kept)
    return any("another place" in text for text in said), bool(back)


assert closes(moonlight.ELSEWHERE) == (True, False)
assert closes(moonlight.DISCONNECTED) == (False, True)
usual, now = moonlight.time, iter(range(0, 1000, 5))            # Windows 11 says 1 instead, like for a restart, so stream waits 20 seconds
moonlight.time = types.SimpleNamespace(monotonic=lambda: next(now), sleep=lambda _seconds: None)
assert closes(1) == (True, False) and closes(12) == (False, False)
moonlight.time = usual

# Windows comes back in the same QEMU. A new one belongs to another command, even if nobody saw the old one end.
def comes_back(*pids):
    pids = list(pids)
    machine = types.SimpleNamespace(pid=lambda: pids.pop(0) if len(pids) > 1 else pids[0])
    selene = types.SimpleNamespace(say=lambda *_: None, rdp_answers=lambda *_: True)
    running = types.SimpleNamespace(poll=lambda: None)
    return moonlight.come_back(selene, machine, 1, types.SimpleNamespace(process=running), running, 0)


assert comes_back(1) and not comes_back(2) and not comes_back(1, 2) and not comes_back(None)

# A Moonlight that never saves anything where we look is not tried again and again.
with tempfile.TemporaryDirectory() as place:
    app, server.state, server.clients, starts = App(Path(place, "Moonlight.conf")), Path(place), [], []
    Path(place, "server.crt").write_text(pem(OURS))

    def accepted(*arguments, **_options):
        starts.append(arguments)
        events.put({"event": "paired", "clients": ["NEW"]})
        polls = iter([None, None])
        return types.SimpleNamespace(poll=lambda: next(polls, 0), terminate=lambda: None, wait=lambda _time=None: 0)

    app.start = accepted
    try:
        moonlight.pair(selene, server, app)
        raise AssertionError("should have failed")
    except Problem as problem:
        assert problem.code == "pairing" and str(app.settings) in str(problem) and len(starts) == 2 and orders.count({"unpair": "NEW"}) == 2

    # A Snap is such a Moonlight. Another one that is installed too is taken instead.
    for name in ("snap", "moonlight-qt"):
        Path(place, name).write_text("#!/bin/sh\n")
        Path(place, name).chmod(0o755)
    Path(place, "moonlight").symlink_to("snap")
    selene.xdg, usual = lambda *_: Path(place), os.environ["PATH"]
    os.environ["PATH"] = place
    try:
        assert moonlight.Moonlight(selene).command == [f"{place}/moonlight-qt"]
        Path(place, "moonlight-qt").unlink()
        moonlight.Moonlight(selene)
        raise AssertionError("should have failed")
    except Problem as problem:
        assert problem.code == "no-moonlight" and "Snap" in str(problem)
    finally:
        os.environ["PATH"] = usual

print("setup/moonlight.py: all checks passed")
