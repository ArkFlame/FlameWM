/* scroll-client: minimal X11 scrolling app for scripts/perf/e2e-bench.
 *
 * Draws a 1000x800 viewport over a virtual page. Every wheel click (button 4/5)
 * scrolls STEP px, re-renders the viewport and XPutImage()s it; XSync() then marks
 * the moment the X server has accepted the damage. One line per input frame goes to
 * --log as: "seq recv_ms done_ms damage_bytes" (CLOCK_MONOTONIC ms, same clock the
 * injector uses). Exits after --run-ms.
 *
 * Build: cc -O2 -o scroll-client scroll-client.c -lX11   (done by e2e-bench)
 */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <time.h>

#define VIEW_W 1000
#define VIEW_H 800
#define PAGE_H 40000
#define STEP 48

static uint32_t pixels[VIEW_W * VIEW_H];

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1e3 + ts.tv_nsec / 1e6;
}

/* Stripes + per-column tint so every row changes with the offset (no RLE shortcut). */
static void render(int offset) {
    for (int y = 0; y < VIEW_H; y++) {
        int py = offset + y;
        uint32_t base = ((py / 24) & 1) ? 0x00303850u : 0x00e0e6f0u;
        uint32_t *row = pixels + (size_t)y * VIEW_W;
        for (int x = 0; x < VIEW_W; x++)
            row[x] = base ^ ((uint32_t)((x + py) & 0x3f) << 16);
    }
}

int main(int argc, char **argv) {
    long run_ms = 4000;
    const char *log_path = NULL;
    for (int i = 1; i + 1 < argc; i += 2) {
        if (strcmp(argv[i], "--run-ms") == 0) run_ms = atol(argv[i + 1]);
        else if (strcmp(argv[i], "--log") == 0) log_path = argv[i + 1];
        else { fprintf(stderr, "usage: scroll-client [--run-ms N] --log FILE\n"); return 2; }
    }
    if (!log_path) { fprintf(stderr, "scroll-client: --log FILE required\n"); return 2; }
    FILE *log = fopen(log_path, "w");
    if (!log) { perror("scroll-client: log"); return 2; }

    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) { fprintf(stderr, "scroll-client: no DISPLAY\n"); return 2; }
    int scr = DefaultScreen(dpy);
    Window win = XCreateSimpleWindow(dpy, RootWindow(dpy, scr), 100, 100, VIEW_W, VIEW_H, 0,
                                     0, WhitePixel(dpy, scr));
    XStoreName(dpy, win, "flamewm-e2e-scroll");
    XSelectInput(dpy, win, ExposureMask | ButtonPressMask | StructureNotifyMask);
    GC gc = XCreateGC(dpy, win, 0, NULL);
    XImage *img = XCreateImage(dpy, DefaultVisual(dpy, scr), 24, ZPixmap, 0,
                               (char *)pixels, VIEW_W, VIEW_H, 32, 0);
    XMapWindow(dpy, win);

    int offset = 0, seq = 0, mapped = 0;
    double start = now_ms();
    int fd = ConnectionNumber(dpy);
    fprintf(log, "# ready_ms %.3f\n", start);
    fflush(log);

    for (;;) {
        double left = (start + (double)run_ms) - now_ms();
        if (left <= 0) break;
        while (XPending(dpy)) {
            XEvent ev;
            XNextEvent(dpy, &ev);
            if (ev.type == Expose && ev.xexpose.count == 0) {
                render(offset);
                XPutImage(dpy, win, gc, img, 0, 0, 0, 0, VIEW_W, VIEW_H);
                mapped = 1;
            } else if (ev.type == ButtonPress && (ev.xbutton.button == 4 || ev.xbutton.button == 5)) {
                double recv = now_ms();
                int next = ev.xbutton.button == 5 ? offset + STEP : offset - STEP;
                if (next < 0) next = 0;
                if (next > PAGE_H - VIEW_H) next = PAGE_H - VIEW_H;
                offset = next;
                render(offset);
                XPutImage(dpy, win, gc, img, 0, 0, 0, 0, VIEW_W, VIEW_H);
                XSync(dpy, False); /* server has accepted the damage */
                double done = now_ms();
                fprintf(log, "%d %.3f %.3f %u\n", ++seq, recv, done,
                        (unsigned)(VIEW_W * VIEW_H * 4));
                /* Flush per frame: the bench SIGTERMs this process, and unflushed stdio
                 * buffers were silently lost (110 of 156 frames survived in the first run). */
                fflush(log);
            }
        }
        if (XPending(dpy)) continue;
        /* Block until an event arrives or the run budget ends (no polling loop). */
        fd_set rfds;
        FD_ZERO(&rfds);
        FD_SET(fd, &rfds);
        struct timeval tv;
        tv.tv_sec = (time_t)(left / 1000.0);
        tv.tv_usec = (suseconds_t)((left - tv.tv_sec * 1000.0) * 1000.0);
        select(fd + 1, &rfds, NULL, NULL, &tv);
    }
    fprintf(log, "# end_ms %.3f frames %d mapped %d\n", now_ms(), seq, mapped);
    fclose(log);
    /* img wraps the static pixel buffer: do not XDestroyImage (it would free()). */
    XCloseDisplay(dpy);
    return 0;
}
