# matched-latency: paired ABBA latency deltas (candidate - baseline)
# PRIMARY: phase_sum_p99_ns = input_dispatch + dispatch_scene + scene_flip p99; negative favours candidate.
# Composition shares and /proc/PSS counters are DIAGNOSTIC ONLY, never a gain verdict.
pairs=3 dropped=7
metric=phase_sum_p99_ns n=3 mean=5015000.000 sd=4302699.734 se=2484164.850 ci95=[-5674361.348,15704361.348] sign=0/3/0 sign_p=0.1250 PRIMARY
VERDICT: PHASE-UNAVAILABLE (no phase p99 in profiler logs)
metric=present_p99_ns n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=input_dispatch_p99_ns n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=dispatch_scene_p99_ns n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=scene_flip_p99_ns n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=render_share_pct n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=wait_share_pct n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=utime_stime_dticks n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=ctxt_delta n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
metric=pss_kb n=3 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/3 sign_p=1.0000 diagnostic
