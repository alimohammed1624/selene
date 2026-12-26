# Where the files come from

Part of this library comes from the crate `waydeck-compat-moonlight` in
https://github.com/waydeck-dev/waydeck at commit 0865bdf, Copyright (c) 2026 waydeck-dev,
licensed MIT OR Apache-2.0. Its licence texts are [LICENSE-MIT](LICENSE-MIT) and
[LICENSE-APACHE](LICENSE-APACHE), unchanged.

| From the original, changed here (MIT OR Apache-2.0; our changes MIT) | What we changed |
|---|---|
| src/lib.rs | server, sessions, settings and events rewritten; port and app types kept |
| src/http.rs | encryption policy, own field order in `/serverinfo`, limits, clean ending, no unpairing by strangers |
| src/rtsp.rs | encrypted setup, encryption flags, one launch = one stream, limits; the settings parser kept |
| src/identity.rs | own certificate name, private file permissions |
| src/pairing.rs | limits, clean ending, tells about unusable keys |
| src/crypto.rs, src/keymap.rs, src/mdns.rs | small edits |
| tests/moonlight_protocol.rs, tests/common/mod.rs | adapted; `pair` added |

| New, written for Selene (MIT, [LICENSE-SELENE](LICENSE-SELENE)) |
|---|
| src/audio.rs, control.rs, input.rs, lab.rs, net.rs, parity.rs, session.rs, types.rs, video.rs |
| tests/policy.rs, tests/shutdown.rs, examples/ |

The original's control.rs, video.rs and audio.rs were removed before this work and never opened.
`src/types.rs` replaces its dependency `waydeck-proto`. The names in `src/types.rs`, and those of the settings
`VideoStreamParams` in `src/video.rs`, follow waydeck (MIT OR Apache-2.0, same commit).

Beside this crate, `e2e/`, `docs/` and `README.md` are ours as well (MIT, [LICENSE-SELENE](LICENSE-SELENE)).

The formula of the video parity matrix is the one in nanors (https://github.com/sleepybishop/nanors,
MIT, Copyright (c) 2021 Joseph Calderon). No code was copied from it.
