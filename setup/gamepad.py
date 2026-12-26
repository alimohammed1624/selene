#!/usr/bin/env python3
"""Give the VM the gamepad that is plugged into this computer.

Usage: gamepad.py SOCKET [/dev/input/eventN]
       gamepad.py --hold SOCKET [SERIAL]

Linux lets the logged-in user read a gamepad's events, but not pass the USB
device on. So this program shows the VM a wired Xbox 360 controller, which
Windows has a driver for, and fills it with the events of the real one. It
speaks the usbredir protocol with QEMU's usb-redir device on a Unix socket.

The controller is never unplugged while Windows runs, because that can freeze
Windows: when the focus moves to another program, its driver xusb22.sys turns
the vibration off while it holds a lock. If the controller has just gone, that
fails at once, and the driver handles the failure by waiting for the same lock.
So a second process (--hold) keeps the controller plugged in until the VM stops,
and lets go of everything when the first one ends, however that happens. They
talk through a socket next to SOCKET: reports go in, vibration comes out.
"""
import fcntl, os, select, socket, struct, subprocess, sys, time
from pathlib import Path

# usbredir messages
HELLO, CONNECT, DISCONNECT, RESET, INTERFACES, ENDPOINTS = range(6)
SET_CONFIGURATION, GET_CONFIGURATION, CONFIGURATION, SET_ALT, GET_ALT, ALT = range(6, 12)
START_INTERRUPT, STOP_INTERRUPT, INTERRUPT_STATUS = range(15, 18)
CONTROL_PACKET, INTERRUPT_PACKET = 100, 103
CAPABILITIES = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6     # device version, packet sizes, 64-bit IDs, long bulk packets
STALL = 4
REST = struct.pack("<BB18x", 0, 20)         # a report of a controller that nobody touches

DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 255, 255, 255, 64, 0x045E, 0x028E, 0x0114, 1, 2, 3, 1)
CONFIGURATION_DESCRIPTOR = bytes.fromhex(
    "09023000010100a0fa"                    # one interface, 500 mA
    "0904000002ff5d0100"                    # vendor class 255/93/1: Xbox 360 gamepad
    "10211001012481140300031302000300"      # what the endpoints carry
    "07058103200004" "07050203200008")      # interrupt in every 4 ms, interrupt out
TEXTS = {1: "Selene", 2: "Controller", 3: "1"}      # the last is the serial number

# Event codes: the button bits of the Xbox report, low byte first
BUTTONS = {0x130: 12, 0x131: 13, 0x133: 14, 0x134: 15, 0x136: 8, 0x137: 9, 0x13A: 5, 0x13B: 4, 0x13C: 10, 0x13D: 6, 0x13E: 7,
           0x220: 0, 0x221: 1, 0x222: 2, 0x223: 3}
TRIGGER_KEYS = {0x138: 0, 0x139: 1}         # of gamepads whose triggers are only on or off, like Nintendo's ZL and ZR
BY_POSITION = {0x054C, 0x057E}              # Sony and Nintendo: 0x133 is the top button, not the left one
EV_SYN, EV_KEY, EV_ABS, EV_FF = 0, 1, 3, 21
SYN_DROPPED = 3
INTERVAL = 0.005                            # Windows takes a report every 4 ms. Sending fewer lets it catch up if it was held up


def ioctl_read(number, size):
    return 2 << 30 | size << 16 | ord("E") << 8 | number


def bits(file, kind):
    data = bytearray(96)
    fcntl.ioctl(file, ioctl_read(0x20 + kind, len(data)), data)
    return int.from_bytes(data, "little")


class Pad:
    """A gamepad's event device, and its state as an Xbox 360 report."""

    def __init__(self, path):
        try:
            self.file = os.open(path, os.O_RDWR | os.O_NONBLOCK)
            self.rumbles = bits(self.file, EV_FF) >> 80 & 1
        except PermissionError:
            self.file = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
            self.rumbles = 0
        axes = bits(self.file, EV_ABS)
        if not bits(self.file, EV_KEY) >> 0x130 & 1 or axes & 3 != 3:
            os.close(self.file)
            raise ValueError("not a gamepad")
        name = bytearray(256)
        fcntl.ioctl(self.file, ioctl_read(6, len(name)), name)
        self.name = name.split(b"\0")[0].decode(errors="replace")
        ids = bytearray(8)
        fcntl.ioctl(self.file, ioctl_read(2, len(ids)), ids)
        self.buttons = dict(BUTTONS)
        if struct.unpack("<4H", ids)[1] in BY_POSITION:
            self.buttons.update({0x133: 15, 0x134: 14})
        # Bluetooth Xbox controllers use the pedal axes for the triggers.
        pedals = axes >> 9 & 3 == 3
        self.sticks = {0: 0, 1: 1, **({2: 2, 5: 3} if pedals else {3: 2, 4: 3})}
        self.triggers = {10: 0, 9: 1} if pedals else {2: 0, 5: 1}
        self.trigger_keys = {} if any(axes >> axis & 1 for axis in self.triggers) else TRIGGER_KEYS
        self.axes = [axis for axis in (*self.sticks, *self.triggers, 16, 17) if axes >> axis & 1]
        self.range = {}
        self.look()
        self.effect = -1
        try:
            fcntl.ioctl(self.file, 1 << 30 | 4 << 16 | ord("E") << 8 | 0x90, 1)     # keep its events from other programs
        except OSError:
            pass

    def look(self):
        """Read the state of all buttons and axes."""
        self.pressed, self.stick, self.trigger = 0, [0] * 4, [0] * 2
        keys = bytearray(96)
        fcntl.ioctl(self.file, ioctl_read(0x18, len(keys)), keys)
        for code in (*self.buttons, *self.trigger_keys):
            if keys[code >> 3] >> (code & 7) & 1:
                self.press(code, 1)
        for axis in self.axes:
            value, low, high = struct.unpack("3i12x", fcntl.ioctl(self.file, ioctl_read(0x40 + axis, 24), bytes(24)))
            self.range[axis] = low, max(high, low + 1)
            self.move(axis, value)

    def press(self, code, value):
        if code in self.buttons:
            bit = 1 << self.buttons[code]
            self.pressed = self.pressed | bit if value else self.pressed & ~bit
        elif code in self.trigger_keys:
            self.trigger[self.trigger_keys[code]] = 255 if value else 0

    def move(self, axis, value):
        if axis in (16, 17):
            low, high = (2, 3) if axis == 16 else (0, 1)
            self.pressed = self.pressed & ~(1 << low | 1 << high) | (value < 0) << low | (value > 0) << high
        elif axis in self.range:
            low, high = self.range[axis]
            part = min(max((value - low) / (high - low), 0), 1)
            if axis in self.triggers:
                self.trigger[self.triggers[axis]] = round(part * 255)
            else:
                stick = self.sticks[axis]
                self.stick[stick] = round((1 - part if stick & 1 else part) * 65535) - 32768    # up is positive

    def read(self):
        """Take waiting events. Returns whether anything changed."""
        before, dropped = self.report(), False
        data = os.read(self.file, 24 * 64)
        for _, _, kind, code, value in struct.iter_unpack("llHHi", data):
            if kind == EV_KEY:
                self.press(code, value)
            elif kind == EV_ABS:
                self.move(code, value)
            elif kind == EV_SYN and code == SYN_DROPPED:
                dropped = True
        if dropped:                                 # Linux threw events away, because this program was too slow
            self.look()
        return self.report() != before

    def report(self):
        return struct.pack("<BBHBB4h6x", 0, 20, self.pressed, *self.trigger, *self.stick)

    def rumble(self, strong, weak):
        if not self.rumbles:
            return
        effect = struct.pack("HhHHHHH2xHH28x", 0x50, self.effect, 0, 0, 0, 0xFFFF, 0, strong * 257, weak * 257)
        try:
            self.effect = struct.unpack_from("h", fcntl.ioctl(self.file, 1 << 30 | 48 << 16 | ord("E") << 8 | 0x80, effect), 2)[0]
            os.write(self.file, struct.pack("llHHi", 0, 0, EV_FF, self.effect, 1 if strong or weak else 0))
        except OSError:
            self.rumbles = 0

    def close(self):
        os.close(self.file)


def find_pad(path):
    for candidate in [path] if path else sorted(Path("/dev/input").glob("event*"), key=lambda path: int(path.name[5:])):
        try:
            return Pad(candidate)
        except (OSError, ValueError):
            continue
    return None


class Controller:
    """The virtual controller, as QEMU's usb-redir device sees it."""

    def __init__(self, path, rumble, serial="1"):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(4)
        self.sock.connect(path)
        self.rumble, self.texts = rumble, {**TEXTS, 3: serial}
        self.report, self.plugged, self.polling, self.count, self.configuration = REST, False, False, 0, 0
        # Only this first message has a 32-bit ID.
        self.sock.sendall(struct.pack("<III64sI", HELLO, 68, 0, b"selene gamepad", CAPABILITIES))
        self.receive(struct.unpack("<III", self.receive(12))[1])
        self.sock.settimeout(None)

    def send(self, kind, data=b"", number=0):
        self.sock.sendall(struct.pack("<IIQ", kind, len(data), number) + data)

    def receive(self, size):
        data = b""
        while len(data) < size:
            part = self.sock.recv(size - len(data))
            if not part:
                raise EOFError
            data += part
        return data

    def plug(self):
        self.plugged = True
        empty = bytes(31)
        self.send(INTERFACES, struct.pack("<I", 1) + b"\0" + empty + b"\xff" + empty + b"\x5d" + empty + b"\x01" + empty)
        kind, interval, size = bytearray(b"\xff" * 32), bytearray(32), [0] * 32
        for endpoint, what, wait, limit in ((0, 0, 0, 64), (16, 0, 0, 64), (17, 3, 4, 32), (2, 3, 8, 32)):
            kind[endpoint], interval[endpoint], size[endpoint] = what, wait, limit
        self.send(ENDPOINTS, bytes(kind) + bytes(interval) + bytes(32) + struct.pack("<32H", *size))
        self.send(CONNECT, struct.pack("<BBBBHHH", 1, 255, 255, 255, 0x045E, 0x028E, 0x0114))

    def update(self, report):
        self.report = report
        if not self.plugged:
            self.plug()
        if self.polling:
            self.count += 1
            self.send(INTERRUPT_PACKET, struct.pack("<BBH", 0x81, 0, 20) + report, self.count)

    def string(self, number):
        text = self.texts.get(number, "").encode("utf-16-le")
        return b"\x04\x03\x09\x04" if not number else struct.pack("BB", 2 + len(text), 3) + text if text else None

    def control(self, number, data):
        endpoint, request, kind, _, value, index, length = struct.unpack_from("<BBBBHHH", data)
        answer = None
        if (kind, request) == (0x80, 6):
            answer = {1: DEVICE, 2: CONFIGURATION_DESCRIPTOR, 3: self.string(value & 255)}.get(value >> 8)
        elif (kind, request) == (0x80, 0):
            answer = b"\0\0"
        elif (kind, request) == (0xC1, 1):          # the state, for programs that ask instead of waiting
            answer = self.report
        elif not kind & 0x80:
            answer = b""
        body = (answer or b"")[:length]
        size = len(body) if kind & 0x80 else length if answer is not None else 0
        self.send(CONTROL_PACKET, struct.pack("<BBBBHHH", endpoint, request, kind, STALL if answer is None else 0, value, index, size) + body, number)

    def handle(self):
        kind, length, number = struct.unpack("<IIQ", self.receive(16))
        data = self.receive(length) if length <= 1 << 20 else b""
        if kind == SET_CONFIGURATION:
            self.configuration = data[0]
        if kind in (SET_CONFIGURATION, GET_CONFIGURATION):
            self.send(CONFIGURATION, bytes((0, self.configuration)), number)
        elif kind in (SET_ALT, GET_ALT):
            self.send(ALT, bytes((0, data[0], 0)), number)
        elif kind in (START_INTERRUPT, STOP_INTERRUPT):
            self.polling = kind == START_INTERRUPT
            self.send(INTERRUPT_STATUS, bytes((0, data[0])), number)
            self.update(self.report)
        elif kind == RESET:
            self.polling = False
        elif kind == CONTROL_PACKET:
            self.control(number, data)
        elif kind == INTERRUPT_PACKET:
            report = data[4:]
            if len(report) >= 8 and report[:2] == b"\0\x08":
                self.rumble(report[3], report[4])
            self.send(INTERRUPT_PACKET, data[:1] + b"\0" + data[2:4], number)


def meeting_point(path):
    return os.path.splitext(path)[0] + ".hold"


def hold(path, serial="1"):
    """Be the virtual controller until the VM stops. One program at a time moves it."""
    place, player = meeting_point(path), None
    waiting, due = [], 0

    def pass_on(report):
        # A gamepad can report faster than Windows asks. QEMU would queue all of it, so that Windows
        # lags behind. Only the newest position counts, but every change of a button does.
        if waiting and waiting[-1][2:4] == report[2:4]:
            waiting.pop()
        waiting.append(report)

    def rumble(strong, weak):
        try:
            if player:
                player.send(bytes((strong, weak)))
        except OSError:
            pass                                    # it has just ended, which the loop notices

    # QEMU serves one connection at a time. If another process holds the controller, this one stops here.
    controller = Controller(path, rumble, serial)
    if os.path.lexists(place):
        os.unlink(place)
    door = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    door.bind(place)
    door.listen()
    while True:
        if waiting and time.monotonic() >= due:
            controller.update(waiting.pop(0))
            due = time.monotonic() + INTERVAL
        ready, _, _ = select.select([controller.sock, door, *([player] if player else [])], [], [],
                                    max(due - time.monotonic(), 0) if waiting else None)
        if controller.sock in ready:
            controller.handle()
        if player in ready:
            try:
                report = player.recv(64)
            except OSError:
                report = b""
            if len(report) == len(REST):
                pass_on(report)
            elif not report:                        # the program ended: let go of all buttons, but stay plugged in
                player.close()
                player = None
                if controller.plugged:
                    pass_on(REST)
        if door in ready:
            if player:
                player.close()
            player = door.accept()[0]
            player.setblocking(False)


def reach(path, serial="1"):
    """Connect to the process that is the virtual controller. Start it if there is none."""
    for attempt in range(100):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        try:
            sock.connect(meeting_point(path))
            return sock
        except OSError:
            sock.close()
        if attempt == 0:
            # In a session of its own, so that closing the terminal doesn't unplug the controller.
            subprocess.Popen([sys.executable, "-I", os.path.abspath(__file__), "--hold", path, serial], start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(0.05)
    raise ConnectionError


def main():
    sock, wanted, look, pad = reach(sys.argv[1]), sys.argv[2] if len(sys.argv) > 2 else None, 0, None
    while True:
        if not pad and time.monotonic() >= look:
            look = time.monotonic() + 2
            if pad := find_pad(wanted):
                print(f"Gamepad: {pad.name}", flush=True)
                sock.send(pad.report())
        ready, _, _ = select.select([sock, *([pad.file] if pad else [])], [], [], 2)
        if sock in ready:
            motors = sock.recv(64)
            if not motors:
                raise EOFError
            if pad:
                pad.rumble(*motors)
        elif ready:
            try:
                if pad.read():
                    sock.send(pad.report())
            except ConnectionError:
                raise
            except OSError:
                print("The gamepad was unplugged", flush=True)
                pad.close()
                pad = None
                sock.send(REST)                     # Windows keeps its controller


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3) and sys.argv[1:2] != ["--hold"]:
        sys.exit(__doc__)
    try:
        if sys.argv[1] == "--hold":
            hold(*sys.argv[2:])
        else:
            main()
    except (EOFError, ConnectionError, TimeoutError, KeyboardInterrupt):
        pass                                        # the VM stopped, or the user did
