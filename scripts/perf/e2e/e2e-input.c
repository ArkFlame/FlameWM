/* e2e-input: XTest input injector for scripts/perf/e2e-bench.
 *
 *   e2e-input wheel --clicks N --interval-ms I --x X --y Y --log FILE
 *   e2e-input move  --ms D --step-ms S --x X --y Y --radius R
 *   e2e-input drag  --from X,Y --to X,Y --ms D --step-ms S
 *
 * Injects only into the DISPLAY it is given (the bench's private Xvfb). Pacing uses
 * clock_nanosleep(TIMER_ABSTIME) against a fixed schedule, so the injection rate does not
 * drift. `wheel` writes "seq inject_ms" per click to --log, the timestamp taken right
 * before XTest sends the press (CLOCK_MONOTONIC ms, same clock as scroll-client).
 *
 * Build: cc -O2 -o e2e-input e2e-input.c -lX11 -lXtst   (done by e2e-bench)
 */
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1e3 + ts.tv_nsec / 1e6;
}

static void sleep_until_ms(double t) {
    struct timespec ts;
    ts.tv_sec = (time_t)(t / 1000.0);
    ts.tv_nsec = (long)((t - ts.tv_sec * 1000.0) * 1e6);
    clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &ts, NULL);
}

static const char *opt(int argc, char **argv, const char *name, const char *def) {
    for (int i = 2; i + 1 < argc; i++)
        if (strcmp(argv[i], name) == 0) return argv[i + 1];
    return def;
}

static void parse_xy(const char *s, int *x, int *y) {
    if (sscanf(s, "%d,%d", x, y) != 2) { fprintf(stderr, "bad point: %s\n", s); exit(2); }
}

int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: e2e-input wheel|move|drag|click ...\n"); return 2; }
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) { fprintf(stderr, "e2e-input: no DISPLAY\n"); return 2; }
    int scr = DefaultScreen(dpy);
    int maj = 2, min = 2, ev, err;
    if (!XTestQueryExtension(dpy, &ev, &err, &maj, &min)) { fprintf(stderr, "no XTEST\n"); return 2; }

    if (strcmp(argv[1], "wheel") == 0) {
        int clicks = atoi(opt(argc, argv, "--clicks", "180"));
        double interval = atof(opt(argc, argv, "--interval-ms", "16"));
        int x = atoi(opt(argc, argv, "--x", "600")), y = atoi(opt(argc, argv, "--y", "400"));
        FILE *log = fopen(opt(argc, argv, "--log", "/dev/null"), "w");
        if (!log) { perror("e2e-input: log"); return 2; }
        XTestFakeMotionEvent(dpy, scr, x, y, CurrentTime);
        XFlush(dpy);
        double t = now_ms() + interval;
        for (int i = 1; i <= clicks; i++) {
            sleep_until_ms(t);
            double inject = now_ms();
            fprintf(log, "%d %.3f\n", i, inject);
            XTestFakeButtonEvent(dpy, 5, True, CurrentTime);
            XTestFakeButtonEvent(dpy, 5, False, CurrentTime);
            XFlush(dpy);
            t += interval;
        }
        fclose(log);
    } else if (strcmp(argv[1], "move") == 0) {
        double ms = atof(opt(argc, argv, "--ms", "1500"));
        double step = atof(opt(argc, argv, "--step-ms", "8"));
        int cx = atoi(opt(argc, argv, "--x", "600")), cy = atoi(opt(argc, argv, "--y", "400"));
        double r = atof(opt(argc, argv, "--radius", "200"));
        double t0 = now_ms(), t = t0 + step;
        for (; t <= t0 + ms; t += step) {
            double phase = (t - t0) / 1000.0 * 2.0 * M_PI;
            sleep_until_ms(t);
            XTestFakeMotionEvent(dpy, scr, cx + (int)(r * cos(phase)), cy + (int)(r * sin(phase) * 0.5),
                                 CurrentTime);
            XFlush(dpy);
        }
    } else if (strcmp(argv[1], "drag") == 0) {
        int x0, y0, x1, y1;
        parse_xy(opt(argc, argv, "--from", "300,112"), &x0, &y0);
        parse_xy(opt(argc, argv, "--to", "500,262"), &x1, &y1);
        double ms = atof(opt(argc, argv, "--ms", "1500"));
        double step = atof(opt(argc, argv, "--step-ms", "8"));
        XTestFakeMotionEvent(dpy, scr, x0, y0, CurrentTime);
        XTestFakeButtonEvent(dpy, 1, True, CurrentTime);
        XFlush(dpy);
        double t0 = now_ms(), t = t0 + step;
        for (; t <= t0 + ms; t += step) {
            double f = (t - t0) / ms;
            sleep_until_ms(t);
            XTestFakeMotionEvent(dpy, scr, x0 + (int)((x1 - x0) * f), y0 + (int)((y1 - y0) * f), CurrentTime);
            XFlush(dpy);
        }
        XTestFakeButtonEvent(dpy, 1, False, CurrentTime);
        XFlush(dpy);
    } else if (strcmp(argv[1], "click") == 0) {
        /* One left click at --x/--y, for screenshot tests that open a surface. */
        int x = atoi(opt(argc, argv, "--x", "0")), y = atoi(opt(argc, argv, "--y", "0"));
        XTestFakeMotionEvent(dpy, scr, x, y, CurrentTime);
        XFlush(dpy);
        XTestFakeButtonEvent(dpy, 1, True, CurrentTime);
        XTestFakeButtonEvent(dpy, 1, False, CurrentTime);
        XFlush(dpy);
    } else {
        fprintf(stderr, "unknown mode: %s\n", argv[1]);
        return 2;
    }
    XCloseDisplay(dpy);
    return 0;
}
