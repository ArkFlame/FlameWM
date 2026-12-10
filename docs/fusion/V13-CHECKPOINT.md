# V13 checkpoint
P0 OPEN / HARDWARE-PENDING. Candidate: 0.2.44. Previous: 0.2.42 failed on hardware.

## Hardware report (user, Bay Trail)
0.2.44 (async fence watch + pacing hold default OFF, bounded legacy fence wait): "stuttering fixed". 0.2.42 and earlier (watch ON by default) stuttered ~4 s.
Causal conclusion (user A/B, not instrumented): the default-on watched-fence repaint loop (2 s guard) or pacing hold was the stall source. P0 reduced to HARDWARE-CONFIRMED for 0.2.44; keep both paths opt-in until the same-frame-submit design (R05) is proven.
0.2.45 adds orphan-retry fix + wait double-count fix; unverified on hardware.
