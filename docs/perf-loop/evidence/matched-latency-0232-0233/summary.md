# matched-latency: paired ABBA latency deltas (candidate - baseline)
# PRIMARY: phase_sum_p99_ns = input_dispatch + dispatch_scene + scene_flip p99; negative favours candidate.
# Composition shares and /proc/PSS counters are DIAGNOSTIC ONLY, never a gain verdict.
pairs=2 dropped=4
metric=phase_sum_p99_ns n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 PRIMARY
VERDICT: PHASE-UNAVAILABLE (no phase p99 in profiler logs)
metric=present_p99_ns n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=input_dispatch_p99_ns n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=dispatch_scene_p99_ns n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=scene_flip_p99_ns n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=render_share_pct n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=wait_share_pct n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=utime_stime_dticks n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=ctxt_delta n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
metric=pss_kb n=2 mean=0.000 sd=0.000 se=0.000 ci95=[0.000,0.000] sign=0/0/2 sign_p=1.0000 diagnostic
