#!/usr/bin/env bash
# shellcheck disable=SC2016  # PowerShell expands the guest variables.
# Direct3D in Windows, from a VM restored to "ready": test programs whose
# results are checked, then a Direct3D 12 and a Direct3D 11 game that are
# started, played with keyboard and mouse, killed and started again. DISCARDS
# VM changes unless KEEP=1, which also allows PARTS="programs d3d12 d3d11" to
# choose. Needs build-kmd.sh, build-mesa.sh,
# build-vulkan-tools.sh and build-d3d.sh. Downloads the games once, about
# 460 MB, into build/games-store. Screenshots go to build/games-test.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..; vm=${SELENE_VM:?set SELENE_VM to the VM directory}
log=$vm/driver.log; out=$root/build/games-test; store=$root/build/games-store; mkdir -p "$out" "$store"
export RESOLUTION=${RESOLUTION:-1920x1080}; width=${RESOLUTION%x*}; height=${RESOLUTION#*x}
opts=(-i "$vm/id" -o BatchMode=yes -o "UserKnownHostsFile=$vm/known_hosts" -o LogLevel=ERROR -P 52222)
guest() { timeout "$1" "$here/ssh.sh" "$2; exit \$LASTEXITCODE"; }
script() { guest "$1" "powershell -NoProfile -ExecutionPolicy Bypass -File C:\\selene\\$2"; }
desktop() { script "$1" "run-desktop.ps1 -Command '$2' ${3:-}"; }
copy() { local to=$1; shift; "$here/ssh.sh" "New-Item -ItemType Directory -Force C:/$to | Out-Null"; scp -q "${opts[@]}" "$@" "selene@127.0.0.1:C:/$to/"; }
fail() { echo "FAIL: $*"; tail -n 20 "$log"; exit 1; }
input() { "$here/qmp.py" "$vm/qmp.sock" "$@"; }
gpu() { "$here/gpu-time.py" "$(<"$vm/qemu.pid")" "$1"; }
fetch() { # file sha256 url
  [[ -f $store/$1 ]] || curl -fL --no-progress-meter -o "$store/$1" "$3"
  echo "$2  $store/$1" | sha256sum --quiet -c || fail "wrong checksum: $1"
}
# Wait until a program's output has a line, or until it draws.
wait_line() { for _ in $(seq "$3"); do "$here/ssh.sh" "if (Select-String -CaseSensitive -Quiet '$2' $1 -ErrorAction SilentlyContinue) { exit 7 }; Start-Sleep -Milliseconds 500" && continue; [[ $? == 7 ]] && return; done; fail "no '$2'"; }
wait_draws() { for _ in $(seq 60); do [[ $(gpu 0.4) == *gfx=* ]] && return; done; fail "nothing is drawn"; }
clean() { # what a killed program must leave behind: nothing
  sleep 4; tail -c +$((offset + 1)) "$log" | tr -d '\000' > "$out/driver.txt"
  grep -q 'live process/device/context/queue 1/2/1/1$' "$out/driver.txt" || fail "handles were left behind"
  grep -q 'live host context/blob/mapping/aperture page 0/0/0/0$' "$out/driver.txt" || fail "memory was left behind"
}
# Which graphics DLLs a game has loaded.
modules() { # process pattern
  "$here/ssh.sh" "(Get-Process $1).Modules | Where-Object ModuleName -match '$2' | ForEach-Object FileName" | tr -d '\r' > "$out/$1-modules.txt"
  cat "$out/$1-modules.txt"
}
loaded() { # process file name
  if ! { grep -qi "$2" "$out/$1-modules.txt" && grep -qi 'vulkan_virtio.dll' "$out/$1-modules.txt"; }; then fail "not drawn by $3 on Selene"; fi
}

fetch godot-4.7.2.zip 731980f9608d61333e5baf54a2ef17210acc7a538446c0cb9969f002aca1e953 \
  https://github.com/godotengine/godot/releases/download/4.7.2-stable/Godot_v4.7.2-stable_win64.exe.zip &
# GitHub makes this archive from the commit. Upstream publishes no checksum for it.
fetch shooter.zip 3785d8efdc2fc21367c9a15b9aac2eb09a2feb3e2d11e480aabbe568c0045f1f https://codeload.github.com/godotengine/tps-demo/zip/a82f15448e9b015440d3bbdf5e10801b260c4e9f &
fetch afterfall.zip bbd696f58b9509fa875c59301886e94b0e29bd673fc46de34147c0fb51882629 \
  https://github.com/Ale-Newport/AfterFall/releases/download/v0.1.1/AFTERFALL-v0.1.1-windows-x64.zip &
for _ in 1 2 3; do wait -n; done

parts=" programs d3d12 d3d11 "; if [[ ${KEEP:-0} == 1 ]]; then parts=" ${PARTS:-$parts} "; fi

# With PARTS, the driver that is there is used.
[[ -n ${PARTS:-} ]] || "$here/test-kmd.sh" > "$out/test-kmd.log" || { cat "$out/test-kmd.log"; fail "the driver did not start"; }
"$here/ssh.sh" --put "$here/run-desktop.ps1"
copy selene/d3d "$root"/build/d3d/out/selene-d3d.ps1; copy selene/d3d/x64 "$root"/build/d3d/out/x64/*.dll
copy games/tests "$root"/build/d3d/out/{*.exe,x64/*.dll}
unpack=
if ! "$here/ssh.sh" 'if (Test-Path C:\games\unpacked) { exit 0 } else { exit 1 }'; then
copy games "$store"/{godot-4.7.2,shooter,afterfall}.zip
# Unpacking and importing the games takes half a minute. Do it beside the tests.
guest 600 'cd C:\games; Remove-Item -Recurse -Force shooter, afterfall -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force shooter, afterfall | Out-Null
  tar -xf godot-4.7.2.zip -C shooter; tar -xf shooter.zip -C shooter; tar -xf afterfall.zip -C afterfall --strip-components=1
  cd shooter; Move-Item (Get-Item Godot*win64.exe) godot.exe; Move-Item (Get-Item tps-demo-*) game
  foreach ($pass in 1, 2) { Start-Process .\godot.exe -ArgumentList "--headless", "--path", "game", "--import" -Wait -RedirectStandardOutput import.txt -RedirectStandardError errors.txt }
  New-Item C:\games\unpacked | Out-Null' &
unpack=$!
fi

if [[ $parts == *" programs "* ]]; then
echo "== Test programs"
for test in 'd3d12.exe 600 1' 'sm66.exe 20' "stress12.exe ${STRESS:-20 6 8 400 8}" 'stress12.exe 1 0 0 1 1 late-signal'; do
  desktop 170 "cd C:\\games\\tests && $test" | tr -d '\r' > "$out/${test%%.*}.txt" || { cat "$out/${test%%.*}.txt"; fail "$test"; }
  grep -aE '^(Feature|Shader model|Mesh|PASS|FAIL)|pipelines created|GiB of upload' "$out/${test%%.*}.txt"
done
fi
[[ -z $unpack ]] || wait "$unpack" || fail "unpacking the games"

if [[ $parts == *" d3d12 "* ]]; then
echo "== Direct3D 12: Godot's third-person shooter demo"
offset=$(stat -c %s "$log")
"$here/ssh.sh" --put "$root/tests/d3d/framelog.gd"
guest 20 'Copy-Item C:\selene\framelog.gd C:\games\shooter\game; Set-Content C:\games\shooter\game\override.cfg "[autoload]`nFrameLog=`"*res://framelog.gd`""'
script 60 'd3d\selene-d3d.ps1 C:\games\shooter\godot.exe'
# Godot's loader can deadlock, see docs/design.md. Then the game is started again.
play() {
  for try in 1 2 3; do
    desktop 20 "cd C:\\games\\shooter && del out.txt frames.txt & godot.exe --path game --print-fps > out.txt 2>&1" -Detach
    wait_line 'C:\games\shooter\out.txt' 'Project FPS' 120; sleep 1
    input click $((width * 129 / 1000)) $((height * 384 / 1000)) "$RESOLUTION"
    if (wait_line 'C:\games\shooter\out.txt' 'LEVEL loaded' 80) > /dev/null; then sleep 2; return; fi
    echo "NOTE: the level did not load in try $try. Meanwhile: $(gpu 1)"
    "$here/ssh.sh" 'Stop-Process -Name godot -Force'; sleep 4
  done
  fail "the level did not load"
}
play; input screenshot "$out/shooter-1.png"
input hold 2 w; input look 500 0 1; input press right 0.3; input press left 0.5; input press right 0.2
input screenshot "$out/shooter-2.png"
different=$(python3 -I "$here/image-diff.py" "$out/shooter-1.png" "$out/shooter-2.png"); echo "$different pixels changed after moving"
(( different > width * height / 4 )) || fail "the game did not react"
modules godot '^d3d12|^dxgi|vulkan'
loaded godot 'games.shooter.d3d12core.dll' "vkd3d-proton"
drawing=$(gpu 5); echo "5 s of play: $drawing"; [[ $drawing == *gfx=* ]] || fail "no GPU time"
sleep "${PLAY:-20}"; "$here/ssh.sh" 'Get-Content C:\games\shooter\frames.txt' | tr -d '\r' > "$out/frames.txt"; python3 -I "$here/frame-times.py" "$out/frames.txt"
echo "-- killed while drawing"; "$here/ssh.sh" 'Stop-Process -Name godot -Force'; clean; play; gpu 1
"$here/ssh.sh" 'Stop-Process -Name godot -Force'; sleep 1
script 60 'd3d\selene-d3d.ps1 -Remove C:\games\shooter'
fi

if [[ $parts == *" d3d11 "* ]]; then
echo "== Direct3D 11: AFTERFALL (Unity 6)"
offset=$(stat -c %s "$log")
script 60 'd3d\selene-d3d.ps1 C:\games\afterfall'
desktop 20 "cd C:\\games\\afterfall && set DXVK_LOG_PATH=C:\\games\\afterfall&& AFTERFALL.exe -force-d3d11 -screen-fullscreen 1 -screen-width $width -screen-height $height" -Detach
wait_draws
# New Game, then Start, until the GPU has a world to draw.
for _ in $(seq 40); do
  input click $((width / 2)) $((height * 461 / 1000)) "$RESOLUTION"; sleep 1.5
  input click $((width * 361 / 1000)) $((height * 610 / 1000)) "$RESOLUTION"; sleep 1.5
  drawing=$(gpu 1); drawing=${drawing##*gfx=}; [[ $drawing =~ ^[0-9.]+$ ]] || drawing=0; (( ${drawing%.*} < 200 )) || break
done
(( ${drawing%.*} >= 200 )) || fail "the game's world did not appear"
sleep 5; input screenshot "$out/afterfall-1.png"; input hold 2 w; input look 500 0 0.8; input screenshot "$out/afterfall-2.png"
different=$(python3 -I "$here/image-diff.py" "$out/afterfall-1.png" "$out/afterfall-2.png"); echo "$different pixels changed after moving"
(( different > width * height / 4 )) || fail "the game did not react"
modules AFTERFALL '^d3d11|^dxgi|vulkan'
loaded AFTERFALL 'games.afterfall.d3d11.dll' "DXVK"
"$here/ssh.sh" 'Select-String "Using feature level|Present mode" C:\games\afterfall\AFTERFALL_d3d11.log | ForEach-Object Line'
echo "5 s of play: $(gpu 5)"; "$here/ssh.sh" 'Stop-Process -Name AFTERFALL -Force'; clean
fi
echo "PASS: Direct3D test programs, a Direct3D 12 game and a Direct3D 11 game"
