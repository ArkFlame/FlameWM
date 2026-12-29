/* select-probe: end-to-end latency of clearing a desktop selection, measured on the root window.
 *
 * XTEST drives the input against a private display (Xvfb, or the Xvfb under scripts/wayland-scale-shot,
 * where the root is the nested compositor output). The probe selects every icon with a marquee,
 * finds the pixel that changes most on the selection outline, then per sample:
 *   held    : blank press, button held -> pixel change, ms from the press (held_ms)
 *   click   : press and release at once -> pixel change (press_to_change_ms, release_to_change_ms)
 *             and the first full frame (outside the panel) equal to the unselected frame (frame_complete_ms)
 * Waits are busy reads of XGetImage, each bounded by a deadline; there are no sleeps.
 *
 * Build: cc -O2 -Wall -Wextra scripts/select-probe.c $(pkg-config --cflags --libs x11 xtst) -o BIN
 * Usage: BIN DISPLAY N_SAMPLES [TIMEOUT_MS] [click]
 * Only ever point it at a private display started by the caller.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XTest.h>

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

static Display *d;
static XImage *ref; /* unselected full-frame snapshot, for the frame-complete check */
static Window root;
static int px, py;

static unsigned long pixel(void) {
    XImage *img = XGetImage(d, root, px, py, 1, 1, AllPlanes, ZPixmap);
    unsigned long v = img ? XGetPixel(img, 0, 0) : 0;
    if (img) XDestroyImage(img);
    return v;
}

/* Colours within 12 per channel count as equal (blended outlines drift by a few levels). */
static int near(unsigned long p, unsigned long q) {
    for (int s = 0; s < 24; s += 8)
        if (labs((long)((p >> s) & 255) - (long)((q >> s) & 255)) > 12) return 0;
    return 1;
}

/* Busy-read until the pixel is `want` for `stable` consecutive reads (or the deadline). */
static int wait_pixel(unsigned long want, int want_equal, int stable, double timeout_ms, double *at) {
    double deadline = now_ms() + timeout_ms;
    int run = 0;
    while (now_ms() < deadline) {
        int eq = near(pixel(), want);
        if (eq == want_equal) {
            if (++run >= stable) { if (at) *at = now_ms(); return 1; }
        } else {
            run = 0;
        }
    }
    return 0;
}

static void button(int down) {
    XTestFakeButtonEvent(d, 1, down ? True : False, CurrentTime);
    XSync(d, False);
}

static void drag(int x0, int y0, int x1, int y1) {
    XTestFakeMotionEvent(d, 0, x0, y0, CurrentTime);
    XSync(d, False);
    button(1);
    XTestFakeMotionEvent(d, 0, x1, y1, CurrentTime);
    XSync(d, False);
    button(0);
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

/* Full-screen snapshot of the root window; caller frees with XDestroyImage. */
static XImage *snap(int W, int H) {
    return XGetImage(d, root, 0, 0, W, H, AllPlanes, ZPixmap);
}

/* Returns once the root window has not changed for QUIET_MS (the desktop has finished painting,
   including the wallpaper that loads after the first frames). Bounded by timeout_ms. */
#define QUIET_MS 800.0
static XImage *settled(int W, int H, double timeout_ms) {
    double start = now_ms(), last_change = start;
    XImage *prev = snap(W, H);
    while (now_ms() - start < timeout_ms) {
        XImage *cur = snap(W, H);
        if (memcmp(prev->data, cur->data, (size_t)prev->bytes_per_line * H) != 0) last_change = now_ms();
        XDestroyImage(prev);
        prev = cur;
        if (now_ms() - last_change >= QUIET_MS) return prev;
    }
    return prev;
}

/* Waits until the snapshot differs from `ref` anywhere (the change has started), bounded. */
static XImage *changed_from(const XImage *ref, int W, int H, double timeout_ms) {
    double deadline = now_ms() + timeout_ms;
    while (now_ms() < deadline) {
        XImage *cur = snap(W, H);
        if (memcmp(ref->data, cur->data, (size_t)ref->bytes_per_line * H) != 0) return cur;
        XDestroyImage(cur);
    }
    return NULL;
}

int main(int argc, char **argv) {
    if (argc < 3) { fprintf(stderr, "usage: %s DISPLAY N [TIMEOUT_MS] [click]\n", argv[0]); return 2; }
    int n = atoi(argv[2]);
    int click = argc > 4 && !strcmp(argv[4], "click");
    double timeout = argc > 3 ? atof(argv[3]) : 2000.0;
    d = XOpenDisplay(argv[1]);
    if (!d) { fprintf(stderr, "no display %s\n", argv[1]); return 3; }
    int ev, er, maj, min;
    if (!XTestQueryExtension(d, &ev, &er, &maj, &min)) { fprintf(stderr, "no XTEST\n"); return 3; }
    root = DefaultRootWindow(d);
    int W = DisplayWidth(d, DefaultScreen(d)), H = DisplayHeight(d, DefaultScreen(d));
    int bx = W * 3 / 4, by = H * 2 / 3; /* blank wallpaper point for the deselecting press */

    /* Ready: the wallpaper is painted (a black root means the desktop is still starting). */
    double ready_by = now_ms() + 20000;
    for (;;) {
        XImage *r = snap(W, H);
        int lit = ((XGetPixel(r, W * 3 / 4, H / 5) >> 16) & 255) > 0x90; /* pink sky of the wallpaper */
        XDestroyImage(r);
        if (lit) break;
        if (now_ms() > ready_by) { fprintf(stderr, "desktop never painted\n"); return 4; }
    }

    /* Unselected snapshot: a held press on blank wallpaper clears the selection. */
    XTestFakeMotionEvent(d, 0, bx, by, CurrentTime); XSync(d, False);
    button(1); button(0);
    XImage *a = settled(W, H, timeout);

    /* Selected snapshot: marquee over the icons, then wait for the change to paint. */
    drag(5, 5, 340, 700);
    XImage *b = changed_from(a, W, H, timeout);
    if (!b) { fprintf(stderr, "selection did not paint within %.0f ms\n", timeout); return 4; }
    XImage *b2 = settled(W, H, timeout);
    XDestroyImage(b); b = b2;

    /* Probe pixel: the largest change between the two states, above the panel, on the red selection
       outline (text and icons also change, but their colour is not stable across repaints). */
    int best = -1; long bestd = -1;
    for (int y = 0; y < H - 60; y++)
        for (int x = 0; x < W; x++) {
            unsigned long p = XGetPixel(a, x, y), q = XGetPixel(b, x, y);
            long dr = (long)((p >> 16) & 255) - (long)((q >> 16) & 255);
            long dg = (long)((p >> 8) & 255) - (long)((q >> 8) & 255);
            long db = (long)(p & 255) - (long)(q & 255);
            long sd = labs(dr) + labs(dg) + labs(db);
            long red = (long)((q >> 16) & 255) - (long)((q >> 8) & 255);
            if (red > 80 && sd > bestd) { bestd = sd; best = y * W + x; }
        }
    if (best < 0 || bestd < 60) { fprintf(stderr, "no visible selection change (max diff %ld)\n", bestd); return 4; }
    px = best % W; py = best / W;
    unsigned long c0 = XGetPixel(a, px, py), c1 = XGetPixel(b, px, py);
    XDestroyImage(b);
    ref = a;
    printf("probe pixel=%d,%d unselected=%06lx selected=%06lx diff=%ld screen=%dx%d\n", px, py, c0, c1, bestd, W, H);

    double held[256];
    int timedout = 0;
    for (int i = 0; i < n && i < 256; i++) {
        /* Let the previous press/release finish painting (quiet period), then reselect with a fresh marquee. */
        { XImage *q = settled(W, H, timeout); XDestroyImage(q); }
        drag(5, 5, 340, 700);
        if (!wait_pixel(c1, 1, 20, timeout, NULL)) { fprintf(stderr, "reselect failed (value %06lx, want %06lx)\n", pixel(), c1); return 4; }
        XTestFakeMotionEvent(d, 0, bx, by, CurrentTime); XSync(d, False);
        double t0 = now_ms(), t1 = -1, t2 = -1;
        if (click) {                       /* a click: press and release at once, time to the change from the press */
            double tc = now_ms();
            button(1); double tp = now_ms(); button(0); double tr = now_ms();
            if (wait_pixel(c1, 0, 1, timeout, &t1)) {
                /* Frame complete: first full snapshot (outside the panel) with no pixel off the unselected frame. */
                double tf = -1;
                double dl = now_ms() + timeout;
                while (now_ms() < dl) {
                    XImage *cur = snap(W, H);
                    int off = 0;
                    for (int y = 0; y < H - 60 && off <= 16; y++)
                        for (int x = 0; x < W; x++)
                            if (!near(XGetPixel(cur, x, y), XGetPixel(ref, x, y))) { if (++off > 16) break; }
                    XDestroyImage(cur);
                    if (off <= 16) { tf = now_ms(); break; }
                }
                printf("click press_to_change_ms=%.2f release_to_change_ms=%.2f frame_complete_ms=%.2f\n", t1 - tp, t1 - tr, tf >= 0 ? tf - tp : -1.0);
            } else printf("click TIMEOUT\n");
            (void)tc; continue;
        }
        button(1);                         /* press, button held */
        if (wait_pixel(c1, 0, 1, timeout, &t1)) {
            held[i] = t1 - t0;
            button(0);                     /* release after the change, for the next sample */
            printf("sample %d held_ms=%.2f\n", i, held[i]);
        } else {
            held[i] = -1;
            double tr = now_ms();
            button(0);                     /* release */
            if (wait_pixel(c1, 0, 1, timeout, &t2)) printf("held TIMEOUT release_ms=%.2f\n", t2 - tr); else timedout++;
        }
    }
    /* Summary: plain median and max of the held samples that were measured. */
    double ok[256]; int k = 0;
    for (int i = 0; i < n && i < 256; i++) if (held[i] >= 0) ok[k++] = held[i];
    if (k) {
        qsort(ok, k, sizeof ok[0], cmp_double);
        printf("held_ms n=%d median=%.2f max=%.2f timeouts=%d\n", k, ok[k / 2], ok[k - 1], n - k);
    } else {
        printf("held_ms n=0 timeouts=%d release_timeouts=%d\n", n, timedout);
    }
    XCloseDisplay(d);
    return 0;
}
