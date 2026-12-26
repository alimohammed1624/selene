"""Shows the Windows desktop in the Moonlight app on this computer, for "selene stream".

A small server of ours (stream/, in Rust) shows the same Remote Desktop session as "selene play"
to the user's own Moonlight. This file starts the server, pairs Moonlight with it, opens the
stream and stops the server when Moonlight closes. setup/selene loads it and passes itself as
the first argument, so nothing here runs on its own.
"""
import base64, configparser, hashlib, json, os, queue, re, secrets, shutil, signal, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path

FLATPAK = "com.moonlight_stream.Moonlight"
SETTINGS = "Moonlight Game Streaming Project/Moonlight.conf"
# What distributions call the packages with the server's parts: Arch, Debian and Ubuntu, Fedora.
PACKAGES = {
    "freerdp": ("freerdp", "libfreerdp-client3-3", "freerdp-libs"),
    "winpr": ("freerdp", "libwinpr3-3", "libwinpr"),
    "gst": ("gst-plugins-base-libs", "libgstreamer-plugins-base1.0-0", "gstreamer1-plugins-base"),
    "gstreamer": ("gstreamer", "libgstreamer1.0-0", "gstreamer1"),
    "opus": ("opus", "libopus0", "opus"),
    "base": ("gst-plugins-base", "gstreamer1.0-plugins-base", "gstreamer1-plugins-base"),
    "videoparsersbad": ("gst-plugins-bad", "gstreamer1.0-plugins-bad", "gstreamer1-plugins-bad-free"),
}


def package(part):
    """The package that holds a library or a GStreamer plugin, for people."""
    names = PACKAGES.get(part) or next((names for key, names in PACKAGES.items() if part.startswith(f"lib{key}")), None)
    return "{} (Arch), {} (Debian, Ubuntu) or {} (Fedora)".format(*names) if names else part


# --- Finding what is needed --------------------------------------------------

def find_server(selene):
    """The server you built, or the published one, which is downloaded once."""
    built = selene.HERE.parent / "build/stream/selene-stream"
    if built.is_file():
        return built
    try:
        release = json.loads((selene.HERE / "stream-release.json").read_text())
    except OSError:
        raise selene.Problem("The part that talks to Moonlight isn't built yet.", "no-server", hint="Build it with: stream/build.sh") from None
    server = selene.xdg("XDG_CACHE_HOME", ".cache") / f"selene/stream-{release['sha256'][:16]}"
    if not server.is_file():
        server.parent.mkdir(parents=True, exist_ok=True)
        selene.say(f"Downloading the part that talks to Moonlight ({release['size'] / 1e6:.0f} MB)")
        with tempfile.TemporaryDirectory(dir=server.parent) as scratch:
            selene.download(release, Path(scratch, "server"))
            Path(scratch, "server").chmod(0o755)
            Path(scratch, "server").rename(server)
    return server


def check_server(selene, server, gpu):
    """Whether the server can run here. Names the package of whatever is missing."""
    answer = selene.run(server, "--check", gpu)
    try:
        found = json.loads(answer.stdout)
    except ValueError:
        library = re.search(r"loading shared libraries: (\S+?):", answer.stderr)
        if library:
            raise selene.Problem(f"Moonlight needs a library that is missing: {library[1]}. Install the package {package(library[1])}.", "missing-part", part=library[1]) from None
        if version := re.search(r"version [`'](GLIBC\S+)'", answer.stderr):
            raise selene.Problem(f"The part that talks to Moonlight needs a newer Linux system ({version[1]}).", "missing-part", hint="You can build it yourself with: stream/build.sh") from None
        raise selene.Problem(f"The part that talks to Moonlight doesn't start:\n{answer.stderr.strip() or answer.returncode}", "missing-part") from None
    if found["event"] == "error":
        raise selene.Problem(f"The part that talks to Moonlight doesn't start: {found['text']}", "missing-part")
    if found["missing"]:
        part = "videoparsersbad" if "videoparsersbad" in found["missing"] else "base"
        raise selene.Problem(f"A part of GStreamer is missing. Install the package {package(part)}.", "missing-part", part=part)
    if not found["codecs"]:
        raise selene.Problem("Your GPU can't encode video for Moonlight (H.264 or H.265), or a package for that is missing. "
                             f"You need {package('videoparsersbad')}, and a graphics driver with video encoding: on Fedora that is mesa-va-drivers-freeworld from RPM Fusion.", "no-encoder",
                             hint="\"selene play\" works without it.")


class Moonlight:
    """The Moonlight app that is installed here, as a program or as a Flatpak."""

    def __init__(self, selene):
        flatpak = Path.home() / f".var/app/{FLATPAK}/config"
        kinds = []
        found = [program for name in ("moonlight", "moonlight-qt") if (program := shutil.which(name))]
        usable = [program for program in found if Path(program).resolve().name != "snap"]      # a Snap's command is a link to snap
        if usable:
            kinds.append(([usable[0]], selene.xdg("XDG_CONFIG_HOME", ".config") / SETTINGS))
        if shutil.which("flatpak") and selene.run("flatpak", "info", FLATPAK).returncode == 0:
            kinds.append((["flatpak", "run", "--die-with-parent", FLATPAK], flatpak / SETTINGS))
        if not kinds:
            reason = "Moonlight is installed as a Snap, which keeps its settings to itself, so Selene can't pair it" if found else "Moonlight is missing"
            raise selene.Problem(f"{reason}. Install the package moonlight-qt, or {FLATPAK} from Flathub.", "no-moonlight")
        # With both, take the one that has been used.
        self.command, self.settings = next((kind for kind in kinds if kind[1].is_file()), kinds[0])

    def read(self):
        """Its settings. They are only read here, never written."""
        found = configparser.RawConfigParser(strict=False, interpolation=None)
        found.optionxform = str
        try:
            found.read_string(self.settings.read_text(errors="replace"))
        except (OSError, configparser.Error):
            pass
        return found

    def start(self, *arguments, hidden=False, **options):
        """Hidden, it draws into nothing."""
        flatpak = self.command[0] == "flatpak"
        command, environment = list(self.command), dict(os.environ)
        if hidden and flatpak:
            command.insert(2, "--env=QT_QPA_PLATFORM=offscreen")
        elif hidden:
            environment["QT_QPA_PLATFORM"] = "offscreen"
        return subprocess.Popen([*command, *arguments], stdin=subprocess.DEVNULL, env=environment, **options)

    def pictures(self, resolution):
        """What to ask for if the user hasn't chosen a size, rate or quality in Moonlight."""
        chosen = self.read()
        has = lambda name: chosen.has_option("General", name)
        options = []
        if not has("width") and not has("height"):
            options += ["--resolution", "x".join(map(str, resolution))]
            if not has("bitrate"):          # kbit/s; it only travels inside this computer
                options += ["--bitrate", str(min(100_000, round(20_000 * resolution[0] * resolution[1] / (1920 * 1080))))]
        return options


def fingerprint(certificate):
    """The SHA-256 of a certificate in Qt's settings, as the server writes it."""
    body = re.search(r"-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----", certificate.replace("\\n", "\n"), re.DOTALL)
    try:
        return hashlib.sha256(base64.b64decode(re.sub(r"\s", "", body[1]))).hexdigest().upper()
    except (TypeError, ValueError):
        return None


def paired_with(settings, server_certificate):
    """The fingerprint of this Moonlight if it knows the server with this certificate, or None."""
    if not settings.has_section("hosts"):
        return None
    wanted = fingerprint(server_certificate)
    known = any(name.endswith("\\srvcert") and fingerprint(value) == wanted for name, value in settings.items("hosts"))
    return fingerprint(settings.get("General", "certificate", fallback="")) if known and wanted else None


# --- The server ----------------------------------------------------------------

class Server:
    """Our server as a process. It ends when this program does, because its standard input closes."""

    def __init__(self, selene, machine, program, sound):
        self.selene, self.machine = selene, machine
        self.state = machine.path("moonlight")
        self.port = self.choose_port()
        self.log = open(machine.path("stream.log"), "w")
        # In a session of its own: Ctrl+Z in a terminal would stop it, and QEMU could be waiting for it.
        self.process = subprocess.Popen([program], cwd=machine.dir, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, text=True, start_new_session=True)
        self.events = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()
        self.tell({"port": self.port, "state": str(self.state), "name": "Windows (Selene)", "gpu": machine.config["render_node"],
                   "python": sys.executable, "gamepad": str(selene.HERE / "gamepad.py"), "sound": sound})
        self.clients = self.expect("ready", 20)["clients"]

    def choose_port(self):
        """The same ports each time, unless another program took one of them."""
        distances = {socket.SOCK_STREAM: (-5, 0, 21), socket.SOCK_DGRAM: (9, 10, 11)}

        def free(port):
            for kind, numbers in distances.items():
                for number in numbers:
                    with socket.socket(socket.AF_INET, kind) as sock:
                        if kind == socket.SOCK_STREAM:
                            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                        try:
                            sock.bind(("127.0.0.1", port + number))
                        except OSError:
                            return False
            return True

        port = self.machine.config.get("stream_port")
        while not port or not free(port):
            port = 20000 + secrets.randbelow(12000)
        if port != self.machine.config.get("stream_port"):
            self.machine.save(stream_port=port)
        return port

    def read(self):
        for line in self.process.stdout:
            try:
                self.events.put(json.loads(line))
            except ValueError:
                pass
        self.events.put({"event": "gone"})

    def tell(self, order):
        try:
            self.process.stdin.write(json.dumps(order) + "\n")
            self.process.stdin.flush()
        except OSError:
            pass                    # it has just ended, which its last event tells

    def failure(self, event=None):
        reason = f": {event['text']}" if event and event["event"] == "error" else ""
        return self.selene.Problem(f"The part that talks to Moonlight stopped{reason}. Details are in {self.machine.path('stream.log')}", "stream")

    def next(self, seconds):
        """The next event, or None. Raises if the server stopped."""
        try:
            event = self.events.get(timeout=seconds)
        except queue.Empty:
            return None
        if event["event"] in ("gone", "error"):
            raise self.failure(event)
        if "clients" in event:
            self.clients = event["clients"]
        return event

    def expect(self, name, seconds):
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            if (event := self.next(left)) and event["event"] == name:
                return event
        raise self.failure()

    def close(self):
        try:
            self.process.stdin.close()
        except OSError:
            pass
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.log.close()


def pair(selene, server, moonlight):
    """Pair Moonlight with the server, unless they know each other. Nobody has to type anything."""
    certificate = (server.state / "server.crt").read_text()
    mine = paired_with(moonlight.read(), certificate)
    if mine in server.clients:
        return
    selene.say("Pairing Moonlight with Windows")
    known, unseen = moonlight.read(), 0
    # Moonlight can't use about 1 in 16 pairing keys, and then calls the PIN wrong. The server tells.
    for _ in range(8):
        pin, before = f"{secrets.randbelow(10000):04}", set(server.clients)
        app = moonlight.start("pair", f"127.0.0.1:{server.port}", "--pin", pin, hidden=True, stdout=server.log, stderr=server.log, preexec_fn=selene.die_with_parent)
        try:
            server.tell({"pin": pin})
            end = time.monotonic() + 15
            # Moonlight stays open afterwards, so watch what both sides have written down.
            while time.monotonic() < end and app.poll() is None:
                event = server.next(0.1)
                if event and event["event"] == "unusable-key":
                    break
                mine = paired_with(moonlight.read(), certificate)
                if mine in server.clients:
                    return
                if set(server.clients) - before and mine is None:
                    end = min(end, time.monotonic() + 5)        # the server agreed; Moonlight has yet to save it
        finally:
            finish(app)
        # Another program on this computer may have seen the PIN and been faster. It must not stay.
        strangers = set(server.clients) - before
        for stranger in strangers:
            server.tell({"unpair": stranger})
        server.clients = [client for client in server.clients if client not in strangers]       # the same one may come back
        # Moonlight saves something each time. If it never does, more tries don't help.
        unseen += bool(strangers) and moonlight.read() == known
        if unseen == 2:
            raise selene.Problem(f"Moonlight was paired with Windows, but didn't save that in {moonlight.settings}. It seems to keep its settings elsewhere, "
                                 f"so Selene can't use it. Install the package moonlight-qt, or {FLATPAK} from Flathub.", "pairing")
    raise selene.Problem(f"Moonlight could not be paired with Windows. If its window is open, close it and try again. Details are in {server.machine.path('stream.log')}", "pairing")


def finish(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


# --- Sound -----------------------------------------------------------------------
#
# QEMU can hand the VM's sound to us instead of playing it, but only if it was started that way.
# In such a VM, "play" and single windows need a small program that plays it.

def prepare_sound(selene, machine):
    """Have QEMU hand over the sound if it is started now."""
    if all("dbus" in selene.run(selene.QEMU, option, "help").stdout.split() for option in ("-display", "-audiodev")):
        machine.display = f"dbus,p2p=yes,audiodev=sound,gl=on,rendernode={machine.config['render_node']}"
        machine.sound = "dbus,out.frequency=48000"


def gives_sound(selene, machine):
    """Whether this running VM hands over its sound."""
    try:
        return any(device.get("driver") == "dbus" for device in machine.qmp(("query-audiodevs", {})))
    except (selene.Problem, OSError, ValueError):
        return False


def speakers(selene, machine):
    """Play the sound of a VM that hands it over. Returns the process, or None if there is no need."""
    if not gives_sound(selene, machine):
        return None
    try:
        return subprocess.Popen([find_server(selene), "--speakers"], cwd=machine.dir, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    except (selene.Problem, OSError):
        return None


# --- The stream --------------------------------------------------------------------

def reach_windows(selene, machine):
    """How the server gets to Windows: the same session as in "selene play"."""
    if not selene.rdp_answers(machine):
        raise selene.Problem("Remote Desktop doesn't answer in the VM.", "no-answer", hint="Try: selene check")
    arguments = [*selene.session_arguments(machine, "selene-stream"), "/audio-mode:server"]
    return {"session": {"arguments": arguments, "mouse": "mouse.sock"}}


# How Windows says that a session ended because somebody signed out. A restart and a shutdown look the same.
SIGNED_OUT = (1, 2, 12)
ELSEWHERE, DISCONNECTED = 5, 11         # Windows was opened from another place, or somebody disconnected the session
OPENED = "Windows was opened from another place, so Moonlight closes"


def come_back(selene, machine, vm, server, app, reason):
    """Windows closed the session. True once it is there again after a restart or a fault,
    in the same QEMU: a new one belongs to another command, which may want the session."""
    if reason in (ELSEWHERE, DISCONNECTED):
        if reason == ELSEWHERE:
            selene.say(OPENED)
        return False
    selene.say("Windows closed the connection. Waiting to see whether it comes back")
    begin, down = time.monotonic(), reason not in SIGNED_OUT
    while machine.pid() == vm and app.poll() is None and time.monotonic() - begin < 900:
        if server.process.poll() is not None:
            raise server.failure()
        if not selene.rdp_answers(machine, 1):
            down = True         # a restart stops Remote Desktop within seconds, signing out doesn't
        elif down or time.monotonic() - begin > 20:
            if reason == 1 and not down:        # Windows 11 says 1 for ELSEWHERE too, and 12 when the user signs out
                selene.say(OPENED)
            return down and machine.pid() == vm
        time.sleep(0.5)
    return False


def stream(selene, machine, options):
    """Open Windows in Moonlight and wait until Moonlight closes."""
    machine.require("ready")
    selene.require_desktop()
    # A program's name, and options for Moonlight. "--" itself doesn't arrive here.
    wanted = options.words[0] if options.words and not options.words[0].startswith("-") else None
    extra = options.words[1 if wanted else 0:]
    moonlight = Moonlight(selene)
    program = find_server(selene)
    check_server(selene, program, machine.config["render_node"])
    prepare_sound(selene, machine)
    selene.start_if_off(machine)
    app = None
    if wanted:
        selene.look_once(machine)
        app = selene.find_app(machine, wanted)
    machine.lock("start", wait=300)             # one at a time prepares Windows
    selene.ensure_helper(machine)
    if app and app["kind"] == "game" and not options.as_is:
        selene.prepare_game(machine, app)
    machine.locked.close()

    before = selene.session_info(machine)
    if before.get("mode") == "stream" and app:          # another game may be running in it
        return selene.open_in_session(machine, app, "stream", patience=5)
    if before.get("mode") == "stream":
        raise selene.Problem("Windows is already open in Moonlight.", "already-open")
    restore = before.get("mode") == "windows" or before.get("restore", False)
    if before.get("mode") == "windows":
        selene.say("Programs in their own windows keep running, and come back when you close Moonlight")
    selene.end_session(machine)
    taken = selene.take_session(machine, "stream", restore)
    replaced, vm = threading.Event(), machine.pid()

    def replace(*_signal):          # another command wants the session
        replaced.set()
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, replace)
    server = window = None
    signed_out = False
    try:
        sound = gives_sound(selene, machine)
        if not sound:
            selene.say("Windows' sound comes straight from your speakers this time, not through Moonlight, because another command started Windows", "note")
        server = Server(selene, machine, program, sound)
        pair(selene, server, moonlight)
        server.tell(reach_windows(selene, machine))
        selene.say("Opening Moonlight")
        window = moonlight.start("stream", f"127.0.0.1:{server.port}", "Windows", *moonlight.pictures(machine.config["resolution"]), *extra,
                                 stdout=server.log, stderr=server.log, preexec_fn=selene.die_with_parent)
        shown, losses, over = False, 0, None
        while window.poll() is None and machine.pid() == vm:
            event = server.next(0.3)
            # Moonlight closes by itself when the user leaves. After a fault it shows a message and stays.
            if over and time.monotonic() - over > 5:
                raise selene.Problem("The connection between Moonlight and Windows broke. Windows is still running.", "stream-lost", hint="Try again with: selene stream")
            if not event:
                continue
            if event["event"] in ("started", "ended"):
                over = time.monotonic() if event["event"] == "ended" else None
            elif event["event"] == "connected":
                losses = 0
                if shown:
                    continue
                shown = True
                if app:
                    selene.open_in_session(machine, app, "stream", window)
                else:
                    selene.result("Windows is open in Moonlight", where="stream")
            elif event["event"] == "lost":
                losses += 1
                if losses > 5:
                    raise selene.Problem(f"Remote Desktop doesn't let Moonlight's server in (code {event['code']:#x}). Details are in {machine.path('stream.log')}", "freerdp")
                if not come_back(selene, machine, vm, server, window, event["reason"]):
                    signed_out = event["reason"] in (*SIGNED_OUT, ELSEWHERE)      # single windows would take the session back from there
                    break
                try:
                    machine.wait_reachable()
                    server.tell(reach_windows(selene, machine))
                except selene.Problem:
                    if not machine.wait_stopped(60):        # it was shutting down, not restarting
                        raise
        if not shown and window.poll():
            raise selene.Problem(f"Moonlight closed before it showed Windows. Details are in {machine.path('stream.log')}", "moonlight")
    except KeyboardInterrupt:       # Ctrl+C closes it like Moonlight's own way out
        pass
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if window:
            finish(window)
        if server:
            server.close()
        taken.close()
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
        if restore and not replaced.is_set() and not signed_out and machine.pid() == vm:
            selene.show_windows(machine)
