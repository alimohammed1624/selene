#!/usr/bin/env python3
"""Record the test VM's console as it is, for the README.
Usage: capture.py SOCKET OUT.webp SECONDS WIDTHxHEIGHT+X+Y [OUTPUT_WIDTH]
Takes screenshots as fast as QEMU delivers them, drops the ones that show no
change and keeps each of the others on screen for as long as it really was.
Prints the rate of distinct pictures it reached. Needs ffmpeg."""
import json, os, re, socket, subprocess, sys, tempfile, time

def main():
    path, out, seconds, area, *scale = sys.argv[1:]
    width, height, x, y = map(int, re.fullmatch(r"(\d+)x(\d+)\+(\d+)\+(\d+)", area).groups())
    sock = socket.socket(socket.AF_UNIX); sock.settimeout(20); sock.connect(path)
    stream = sock.makefile("rw"); stream.readline()
    def call(command, **arguments):
        stream.write(json.dumps({"execute": command, "arguments": arguments}) + "\n"); stream.flush()
        while True:
            reply = json.loads(stream.readline())
            if "error" in reply: sys.exit(reply["error"]["desc"])
            if "return" in reply: return
    call("qmp_capabilities")
    with tempfile.TemporaryDirectory(dir="/dev/shm") as frames:
        times, last, start = [], None, time.monotonic()
        while time.monotonic() - start < float(seconds):
            name, now = f"{frames}/{len(times) + 1}.ppm", time.monotonic()
            call("screendump", filename=name, format="ppm")
            picture = open(name, "rb").read()
            # Only the recorded area counts: skip what changes around it.
            header = re.match(rb"P6\s+(\d+)\s+\d+\s+255\s", picture)
            stride = int(header[1]) * 3
            rows = [picture[header.end() + row * stride + x * 3:][:width * 3] for row in range(y, y + height)]
            if rows != last: times.append(now); last = rows
            time.sleep(0.004)
        times.append(time.monotonic())
        with open(f"{frames}/list", "w") as listing:
            for i in range(1, len(times)):
                # Without a frame rate, ffmpeg rounds times to 40 ms.
                listing.write(f"file '{frames}/{i}.ppm'\noption framerate 1000\nduration {times[i] - times[i - 1]:.4f}\n")
            listing.write(f"file '{frames}/{len(times) - 1}.ppm'\noption framerate 1000\n")
        subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i", f"{frames}/list",
                        "-vf", f"crop={width}:{height}:{x}:{y}" + (f",scale={scale[0]}:-2:flags=lanczos" if scale else ""), "-fps_mode", "passthrough", "-c:v", "libwebp_anim",
                        "-quality", "70", "-compression_level", "6", "-loop", "0", out], check=True)
    count = len(times) - 1
    print(f"{count} different pictures in {times[-1] - times[0]:.2f} s, {count / (times[-1] - times[0]):.0f} per second, {os.path.getsize(out) // 1024} KiB")
main()
