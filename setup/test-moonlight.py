#!/usr/bin/env python3
"""Tests moonlight.py without a VM: reading Moonlight's settings, and pairing with a server and a Moonlight that are not the real ones."""
import base64, hashlib, importlib.util, queue, sys, tempfile, types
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

print("setup/moonlight.py: all checks passed")
