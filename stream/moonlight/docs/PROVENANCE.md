# Where the knowledge comes from

Files not opened: any source code of Sunshine, moonlight-common-c, the Moonlight apps, Wolf, Moonshine,
mooncrater, Nova or another GameStream program; the three files that were removed from the original crate, and the reviewers' comparison.

**One thing a licence reviewer must know.** The author is an AI model (Claude). Its training may have
included public source code, the GPL programs among it. It can't list or rule that out. Where a value
wasn't in an allowed source, the first guess therefore came from the model's general knowledge. These
values are marked **guess** below. Each was tested against the real app. A test shows that a value is
right; it can't show where the guess came from.

Sources: **W** Wolf's protocol pages (facts and diagrams). **C** a comparison with other projects, which is not published. **K** the files the crate kept,
with its test. **N** nanors `rs.c` (SHA-256 begins 7161ffe163638910). **O** observed: Moonlight 6.2.0 on the
network and in its own log. **RFC** 6716 (Opus).

## Setup (rtsp.rs)
| Fact | Source |
|---|---|
| `corever`, `rtspenc://`, the three flags, old flag 0x20 | C |
| Message: length with top bit, number, tag, data; big-endian | O: sizes and bytes of recorded messages |
| Client's nonce: number (little-endian), zeros, `C` `R` | O: calculated from message, tag and known key (`lab::recover_nonce`) |
| Server's nonce ends in `H` `R` | **guess**; O: `S`, `C` and 0 give "Failed to decrypt RTSP response" |
| The client encrypts all that the server supports, not only what it requests | O |
| Attribute 0 and 3 of the colour setting | concluded from the pairs in K |
| Moonlight takes H.265 only if the description contains the text `sprop-parameter-sets=AAAAAU` | K: the original `rtsp.rs` had it. Added after the licence review as a **guess**, before that was noticed. O: without it, Moonlight 6.2.0 always used H.264, also with `--video-codec HEVC`; with it, it chose H.265 by itself. The rest of the line is ours: `fmtp` is from RFC 6184, which defines the attribute for H.264, the start code from H.265 Annex B, and the header 40 01 from RFC 7798 |

## Video (video.rs, parity.rs)
| Fact | Source |
|---|---|
| Fields of both headers, flags 1/2/4 | W |
| First header byte 0x90; 8 bytes before each frame, first one 1, fourth one 2 for key frames | K |
| Host time in tenths of a millisecond in bytes 1-2 | **guess**; O: Moonlight's overlay shows the right time |
| Bit positions of percentage 4, index 12, data count 22 | **guess**; O: one bit more or less breaks the stream (`facts.sh video`) |
| Packet number from bit 8; block number from bit 4, last block from bit 6 | **guess**; O: changed values fail |
| Matrix | C, N; O: old matrix fails |
| Parity covers whole packets; packet number and flags stay parity in parity packets | O: five variants tried, one works |
| Packet numbers count only data packets | O: otherwise frames of several blocks are "corrupt" |
| Every block has its own start and end mark | O: otherwise a lost first or last packet of a block can't be repaired |
| Parity count is rounded up | **guess**; O: every repairable frame is repaired at many sizes |
| "Multi FEC flags", frame kind and the last 4 of the 8 bytes don't matter | O: changed without effect, so sent as 0 (kind: 1 or 2) |
| Encryption: 32 bytes in front | C |
| Frame numbers start at 1 | **guess**, not recorded. W (rtp-video, figure 2) names a frame index, but no start value. Every stream started at 1 and worked; 0 was never tried |

## Sound (audio.rs)
| Fact | Source |
|---|---|
| Headers, four data and two parity packets | W |
| Type 97, key and start value of the encryption | K |
| Matrix | C |
| Parity packets have type 127 | **guess**; O: seven other types tried in fresh sessions, none works (`facts.sh sound`) |
| Parity covers the encrypted contents | **guess**; O: repaired packets decrypt |
| Time counts milliseconds | **guess**; never tested separately |
| Filling Opus packets up to one size | RFC section 3.2.5 |
| Groups of four sound packets, then two parity packets | W (rtp-opus, overview) |
| Groups start at packet numbers that are multiples of four | **guess**, not recorded; follows from numbering that starts at 0. Repair worked with it in `sound.sh` and `table.sh`; a shifted start was never tried |
| Second header of parity packets: index, type, base number, base time | W (rtp-opus, figure 2) |
| There, the base is the group's first packet, and the index is row 0 or 1 | **guess** (a reading of that figure); worked in the same two tests |
| A parity packet's own number is that of the group's first packet, plus 4, plus the row | **guess**, not recorded; no other value was tried |

The tests show that these values work, not that they are required.

## Control and input (control.rs, input.rs)
| Fact | Source |
|---|---|
| Outer message, types, vibration, layout of most input | W |
| Client's nonce ends in `C` `C` | O: calculated, as above |
| Server's nonce ends in `H` `C` | concluded from `H` `R`; O: vibration arrives |
| Two unused bytes in absolute mouse messages, two-byte abilities in gamepad messages, one message per character of text | O: recorded messages, now test data in input.rs |
| Pings: the secret word and a counter | O |

## Not found out
- How a server ends a stream politely. Wolf names message 0x0100 but not its content. The values tried
  (4 bytes 0 or 1, 2 bytes 0) change nothing. Moonlight shows "Connection terminated, error -1".
- Pen, touch, gamepad motion, battery and light: not documented, not offered, not implemented.
