# selene-moonlight

A Rust library with which a server shows a picture, plays sound and receives input in the stock Moonlight app.

- [crate/](crate) the library. [crate/NOTICE.md](crate/NOTICE.md) says which files are ours and which are not.
- [docs/PROVENANCE.md](docs/PROVENANCE.md) where every protocol fact comes from.
- [docs/RESULTS.md](docs/RESULTS.md) what was measured.
- [e2e/](e2e) tests with the real Moonlight, in a sandbox.

## Use
```rust
let server = MoonlightServer::start(MoonlightConfig { state_dir: Some(dir), ..Default::default() })?;
```
Then call `poll_events` often, read `input_receiver`, and hand encoded pictures to `send_video_frame` and
Opus packets to `send_audio_opus`. [examples/test_picture.rs](crate/examples/test_picture.rs) shows all of it.

- Listens on 127.0.0.1 only, unless `bind_ip` says otherwise. No UPnP. Announcing is off by default.
- Encryption: `RequireForOthers` (default) is plain video on this PC and everything encrypted for all other
  addresses. `RequireAlways` has no exception. `Prefer` also accepts clients that can't encrypt.
- A port forwarder or tunnel on this PC looks like this PC. With one, use `RequireAlways`.
- The format of the sound encryption (AES-CBC) has no protection against changed packets. That is
  Moonlight's protocol, and the library can't improve it.

## Tests
```sh
cd crate && cargo test && cargo clippy --all-targets && cargo fmt --check
```
With the real Moonlight (needs bwrap, gamescope, pipewire, gstreamer, python3 with numpy, xlib and cryptography):
```sh
(cd crate && cargo build --release --features lab --examples)
gcc -shared -fPIC -O2 -o e2e/pad.so e2e/pad.c -ldl
setsid e2e/stage.sh &        # hidden screen and private sound; end it with: kill -- -PID
e2e/first.sh 5               # pairs, streams for 5 seconds
e2e/input.sh                 # keyboard, mouse, gamepads, vibration, text
LANE=a e2e/life.sh           # disconnect, killed client, reconnect
LANE=b e2e/wire.sh           # everything encrypted? ("plain" for comparison)
e2e/table.sh 3               # 3 % loss, right and old matrix
e2e/sound.sh ; e2e/big.sh    # sound under loss; frames of several blocks
e2e/facts.sh video           # which header layouts Moonlight accepts (also: blocks, other, sound)
LANE=c e2e/long.sh 600       # ten minutes
```
The feature `lab` adds experiment knobs, deliberate faults and a log that contains keys. Never ship it.
