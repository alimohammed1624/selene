# Results with Moonlight 6.2.0

Measured 2026-12-26 on a hidden screen in a private network, 1280x720 at 60 pictures a second, hardware
encoder (VA-API). "Repairable" is what the relay in between calculated from the packets it lost.

## Loss (14 s each, 10 Mbit/s, one run each)
| Loss | Matrix | Damaged frames | Repairable | Not repaired by Moonlight |
|---|---|---|---|---|
| 1 % | new | 98 | 98 | **0** |
| 1 % | old | 91 | 91 | 91 |
| 3 % | new | 251 | 251 | **0** |
| 3 % | old | 270 | 269 | 269 |
| 5 % | new | 393 | 390 | **3** (the 3 that lost too much) |
| 5 % | old | 398 | 395 | 393 |

The choice of block sizes was rewritten afterwards. Measured again at 5 %, 14 s: 380 damaged frames, 377 repairable,
and Moonlight couldn't repair 3, those that lost too much. With the old matrix it couldn't repair 360.

Big frames of several blocks (150 Mbit/s), new matrix, nothing lost: H.264 at 5 % (229 of 229 repaired), HEVC at
3 % (226 of 226), H.264 with everything encrypted at 3 %.

Correction: the HEVC run above was probably H.264 as well. Until a later fix, Moonlight never took HEVC from this
library (see `sprop-parameter-sets` in PROVENANCE.md), and the test didn't check which codec was used.

Sound: with the random loss above, every lost sound packet was repairable and Moonlight gave up none. That
doesn't show a wrong repair, so another test loses one packet of every four and records the output:
| Case | Packets given up | Repairs that fail to decrypt |
|---|---|---|
| no loss | 0 | 0 |
| new matrix | 0 | 0 |
| no usable parity | 170 | 0 |
| old matrix | 0 | 168 |

## Encryption (client on "another computer", default policy, recorded on the cable)
| Stream | Packets | Readable without key | Opened with the key |
|---|---|---|---|
| Setup | 14 messages | 0 | 14 |
| Video | 1341 | 0 | 1341 (0 of 200 with another key) |
| Sound | 601 | 0 | 601 |
| Control | 97 messages | 0 | 97 |

No nonce was used for two different messages (1400 nonces; ENet sent 52 messages again unchanged).
For comparison, all 1290 video packets for a client on the same PC were readable, as the default policy says.

## Ten minutes, everything encrypted
Measured for 8 s every 45 s, 14 times.
- Age of the picture on the hidden screen: median 5.3 to 6.0 ms, no trend. Highest single value 16.5 ms.
- Sound delay 27 to 29 ms, no trend. Nothing dropped by the network.
- Server memory: 81,176 KB at every measurement.
- Moonlight's memory grew from 289 to 328 MB. In a separate 30-second comparison it grew equally fast with and without sound
  or video encryption, at 30 and 60 pictures and at 1.5 and 7.5 Mbit/s, and not at all without a stream. The
  cause wasn't found.

## Input and life cycle
- Keys, relative and absolute mouse, five buttons, both wheels, two gamepads with vibration, pasted text with
  umlauts, Chinese and emoji. Same with everything encrypted.
- A killed client frees the session after 5.6 s. A client that never connects: after 10 s. Reconnecting works.
- When the server ends a stream, Moonlight shows "Connection terminated, error -1".

## Pairing
About 1 pairing in 16 fails with "Incorrect PIN" and works when repeated. Moonlight can't use a pairing key
that contains a zero byte: all 9 failures recorded in detail had one, none of 14 successes did.
