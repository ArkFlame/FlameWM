/* Scoped perf input helper: XTest motion, held-button drag, marquee sweep.
 *
 * Repository-owned copy of the visual agent's private helper at
 * .agents/runtime/perf-visual/xinject_drag.c, with a `marquee` mode that drives the
 * one-second baseline workload: expand, shrink, rapid reversal, high-rate pointer
 * motion across the icon-grid region. Built locally by scripts/perf/build-input-helper
 * with cc -lXtst -lX11 (both already installed); never installed system-wide.
 * Private Xvfb/display only: never drives a host desktop.
 *
 * Usage:
 *   xinject_drag move <x> <y>
 *   xinject_drag click <x> <y> <button>
 *   xinject_drag down <x> <y> / xinject_drag up   (hold / release button 1)
 *   xinject_drag key <keysym>
 *   xinject_drag focus <window-id>
 *   xinject_drag hover <x0> <y0> <x1> <y1> <steps> <delay_ms>   (pointer only, no button)
 *   xinject_drag drag <x0> <y0> <x1> <y1> <steps> <delay_ms>
 *   xinject_drag marquee <xmin> <ymin> <xmax> <ymax> <duration_ms> <step_ms> [reverse_every]
 *
 * `marquee` prints absolute work counters to stderr:
 *   XTEST marquee display=... motions=N reversals=N sweeps=N elapsed_ms=N ... inject_start_ms=N inject_end_ms=N ...
 * `inject_start_ms`/`inject_end_ms` are CLOCK_MONOTONIC milliseconds bracketing
 * the whole injected drag; `inject_start_epoch_ms`/`inject_end_epoch_ms` are the
 * same bracket on CLOCK_REALTIME (wall-clock epoch ms, the clock the harness's
 * sample bracket uses). All four are appended so existing parsers keep working.
 */
#include <X11/Xlib.h>
#include <X11/keysym.h>
#include <X11/extensions/XTest.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static long now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long)ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

static long now_epoch_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (long)ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

static int marquee(Display *d, int screen, char **argv, int argc) {
    if (argc < 8) return 2;
    int xmin = atoi(argv[2]), ymin = atoi(argv[3]);
    int xmax = atoi(argv[4]), ymax = atoi(argv[5]);
    long duration = atol(argv[6]), step = atol(argv[7]);
    long reverse = (argc >= 9) ? atol(argv[8]) : 12;
    if (duration <= 0 || step <= 0 || xmax <= xmin || ymax <= ymin || reverse <= 0) return 2;

    int cx = (xmin + xmax) / 2, cy = (ymin + ymax) / 2;
    double rx0 = (double)(xmax - xmin) / 2.0, ry0 = (double)(ymax - ymin) / 2.0;
    long inject_start = now_ms();
    long inject_start_epoch = now_epoch_ms();
    XTestFakeMotionEvent(d, screen, xmin, ymin, CurrentTime);
    XSync(d, False);
    usleep(100000);
    XTestFakeButtonEvent(d, 1, True, CurrentTime); /* held for the whole sweep */
    XSync(d, False);

    long start = now_ms(), elapsed = 0, motions = 0, reversals = 0, sweeps = 0;
    double angle = 0.0;
    int dir = 1;
    while (elapsed < duration) {
        double phase = (double)elapsed / (double)duration;
        /* Triangle wave: expand to full icon-grid extent, shrink, repeat. */
        double tri = 1.0 - 2.0 * fabs(phase * 2.0 - floor(phase * 2.0 + 0.5));
        double scale = 0.25 + 0.75 * tri;
        int x = cx + (int)(rx0 * scale * cos(angle));
        int y = cy + (int)(ry0 * scale * sin(angle));
        if (x < 0) x = 0;
        if (y < 0) y = 0;
        XTestFakeMotionEvent(d, screen, x, y, CurrentTime);
        XFlush(d);
        motions++;
        angle += 0.21 * (double)dir;
        if (motions % reverse == 0) { dir = -dir; reversals++; }
        if (motions % 24 == 0) sweeps++;
        usleep((useconds_t)(step * 1000));
        elapsed = now_ms() - start;
    }
    usleep(100000);
    XTestFakeButtonEvent(d, 1, False, CurrentTime);
    XSync(d, False);
    long inject_end = now_ms();
    long inject_end_epoch = now_epoch_ms();
    fprintf(stderr,
            "XTEST marquee display=%s box=%d,%d-%d,%d planned_ms=%ld motions=%ld "
            "reversals=%ld sweeps=%ld elapsed_ms=%ld step_ms=%ld "
            "inject_start_ms=%ld inject_end_ms=%ld "
            "inject_start_epoch_ms=%ld inject_end_epoch_ms=%ld\n",
            DisplayString(d), xmin, ymin, xmax, ymax, duration, motions,
            reversals, sweeps, elapsed, step, inject_start, inject_end,
            inject_start_epoch, inject_end_epoch);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    Display *display = XOpenDisplay(NULL);
    if (!display) return 3;
    int screen = DefaultScreen(display);
    int eb, er, ma, mi;
    if (!XTestQueryExtension(display, &eb, &er, &ma, &mi)) {
        fprintf(stderr, "XTEST extension unavailable\n");
        return 5;
    }
    int rc = 0;
    if (!strcmp(argv[1], "click") && argc == 5) {
        int x = atoi(argv[2]), y = atoi(argv[3]), b = atoi(argv[4]);
        XTestFakeMotionEvent(display, screen, x, y, CurrentTime); XSync(display, False);
        usleep(100000);
        XTestFakeButtonEvent(display, (unsigned)b, True, CurrentTime); XSync(display, False);
        usleep(50000);
        XTestFakeButtonEvent(display, (unsigned)b, False, CurrentTime); XSync(display, False);
        fprintf(stderr, "XTEST click display=%s button=%d at=%d,%d\n", DisplayString(display), b, x, y);
} else if (!strcmp(argv[1], "down") && argc == 4) { /* press button 1 at x y and leave it held */ XTestFakeMotionEvent(display, screen, atoi(argv[2]), atoi(argv[3]), CurrentTime); XSync(display, False); usleep(100000); XTestFakeButtonEvent(display, 1, True, CurrentTime); } else if (!strcmp(argv[1], "up") && argc == 2) { /* release button 1 */ XTestFakeButtonEvent(display, 1, False, CurrentTime);
    } else if (!strcmp(argv[1], "move") && argc == 4) {
        XTestFakeMotionEvent(display, screen, atoi(argv[2]), atoi(argv[3]), CurrentTime);
    } else if (!strcmp(argv[1], "key") && argc == 3) {
        KeySym s = XStringToKeysym(argv[2]);
        KeyCode c = XKeysymToKeycode(display, s);
        if (s == NoSymbol || c == 0) { rc = 4; goto out; }
        XTestFakeKeyEvent(display, c, True, CurrentTime); XFlush(display); usleep(100000);
        XTestFakeKeyEvent(display, c, False, CurrentTime); XFlush(display);
    } else if (!strcmp(argv[1], "chord") && argc >= 3 && argc <= 6) {
        /* Modifier combo: chord Super_L Shift_L f; presses in order, releases in reverse. */
        KeyCode codes[4];
        int n = argc - 2;
        for (int i = 0; i < n; ++i) {
            KeySym s = XStringToKeysym(argv[2 + i]);
            codes[i] = s == NoSymbol ? 0 : XKeysymToKeycode(display, s);
            if (codes[i] == 0) { rc = 4; goto out; }
        }
        for (int i = 0; i < n; ++i) XTestFakeKeyEvent(display, codes[i], True, CurrentTime);
        XFlush(display); usleep(10000);
        for (int i = n - 1; i >= 0; --i) XTestFakeKeyEvent(display, codes[i], False, CurrentTime);
        XFlush(display);
    } else if (!strcmp(argv[1], "focus") && argc == 3) {
        Window w = (Window)strtoul(argv[2], NULL, 0);
        XSetInputFocus(display, w, RevertToParent, CurrentTime); XSync(display, False);
    } else if (!strcmp(argv[1], "drag") && argc == 8) {
        int x1 = atoi(argv[2]), y1 = atoi(argv[3]);
        int x2 = atoi(argv[4]), y2 = atoi(argv[5]);
        int steps = atoi(argv[6]), delay_ms = atoi(argv[7]);
        if (steps <= 0) { rc = 2; goto out; }
        XTestFakeMotionEvent(display, screen, x1, y1, CurrentTime); XSync(display, False);
        usleep(100000);
        XTestFakeButtonEvent(display, 1, True, CurrentTime); XSync(display, False);
        for (int i = 0; i <= steps; ++i) {
            int x = x1 + (x2 - x1) * i / steps;
            int y = y1 + (y2 - y1) * i / steps;
            XTestFakeMotionEvent(display, screen, x, y, CurrentTime);
            XFlush(display);
            usleep((useconds_t)delay_ms * 1000);
        }
        XTestFakeButtonEvent(display, 1, False, CurrentTime); XSync(display, False);
        fprintf(stderr, "XTEST drag display=%s %d,%d -> %d,%d steps=%d\n",
                DisplayString(display), x1, y1, x2, y2, steps);
    } else if (!strcmp(argv[1], "hover") && argc == 8) {
        /* Pointer-only sweep, no button: hover x1 y1 x2 y2 steps delay_ms. */
        int x1 = atoi(argv[2]), y1 = atoi(argv[3]);
        int x2 = atoi(argv[4]), y2 = atoi(argv[5]);
        int steps = atoi(argv[6]), delay_ms = atoi(argv[7]);
        if (steps <= 0) { rc = 2; goto out; }
        for (int i = 0; i <= steps; ++i) {
            XTestFakeMotionEvent(display, screen, x1 + (x2 - x1) * i / steps,
                                 y1 + (y2 - y1) * i / steps, CurrentTime);
            XFlush(display);
            usleep((useconds_t)delay_ms * 1000);
        }
        XSync(display, False);
    } else if (!strcmp(argv[1], "marquee")) {
        rc = marquee(display, screen, argv, argc);
    } else {
        rc = 2;
    }
out:
    XSync(display, False);
    XCloseDisplay(display);
    return rc;
}
