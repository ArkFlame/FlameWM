/* wl-scroll-client: native Wayland scrolling app for scripts/perf/e2e-bench.
 *
 * A 1000x800 xdg_toplevel with a 40 px client-side header. Wheel axis events scroll
 * STEP px and re-render into a wl_shm buffer. Like a real toolkit app, only one frame is
 * in flight: clicks that arrive while a frame waits for its wl_surface.frame callback are
 * batched into the next frame. The callback is the closest observable to "presented".
 * A left press in the header calls xdg_toplevel.move, so the drag goes through the
 * compositor's input-driven move path.
 *
 * Log lines (CLOCK_MONOTONIC ms): "# enter <ms>", "# move-request <ms>",
 * and per click "seq recv_ms done_ms damage_bytes".
 *
 * Build: wayland-scanner (xdg-shell) + cc -lwayland-client  (done by e2e-bench).
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

#define VIEW_W 1000
#define VIEW_H 800
#define HEADER_H 40
#define PAGE_H 40000
#define STEP 48
#define MAX_Q 4096

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct wl_seat *seat;
static struct wl_pointer *pointer;
static struct wl_surface *surface;
static struct xdg_surface *xsurf;
static struct xdg_toplevel *toplevel;
static struct wl_buffer *buffer;
static uint32_t *pixels;
static FILE *out_log;
static int offset = 0, seq = 0, running = 1, frame_inflight = 0;
static uint32_t last_serial = 0;
/* queued clicks (not yet in a frame) and clicks in the in-flight frame */
static int q_seq[MAX_Q], q_n = 0, f_seq[MAX_Q], f_n = 0;
static double q_recv[MAX_Q], f_recv[MAX_Q];

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1e3 + ts.tv_nsec / 1e6;
}

static void render(int off) {
    for (int y = 0; y < VIEW_H; y++) {
        int py = off + y;
        uint32_t base = ((py / 24) & 1) ? 0x00303850u : 0x00e0e6f0u;
        uint32_t *row = pixels + (size_t)y * VIEW_W;
        for (int x = 0; x < VIEW_W; x++)
            row[x] = base ^ ((uint32_t)((x + py) & 0x3f) << 16);
    }
}

static void frame_done(void *data, struct wl_callback *cb, uint32_t t);
static const struct wl_callback_listener frame_listener = { .done = frame_done };

static void submit_frame(struct wl_display *dpy) {
    (void)dpy;
    render(offset);
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, VIEW_W, VIEW_H);
    struct wl_callback *cb = wl_surface_frame(surface);
    wl_callback_add_listener(cb, &frame_listener, NULL);
    wl_surface_commit(surface);
    frame_inflight = 1;
    memcpy(f_seq, q_seq, sizeof(int) * (size_t)q_n);
    memcpy(f_recv, q_recv, sizeof(double) * (size_t)q_n);
    f_n = q_n;
    q_n = 0;
}

static void frame_done(void *data, struct wl_callback *cb, uint32_t t) {
    (void)data; (void)t;
    wl_callback_destroy(cb);
    double done = now_ms();
    for (int i = 0; i < f_n; i++)
        fprintf(out_log, "%d %.3f %.3f %u\n", f_seq[i], f_recv[i], done, (unsigned)(VIEW_W * VIEW_H * 4));
    fflush(out_log);
    f_n = 0;
    frame_inflight = 0;
    if (q_n > 0) submit_frame(NULL);
}

static void wm_base_ping(void *data, struct xdg_wm_base *wb, uint32_t serial) {
    (void)data; xdg_wm_base_pong(wb, serial);
}
static const struct xdg_wm_base_listener wm_base_listener = { .ping = wm_base_ping };

static void xsurf_configure(void *data, struct xdg_surface *xs, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    fprintf(out_log, "# configure %.3f\n", now_ms());
    fflush(out_log);
    if (!frame_inflight) submit_frame(NULL);
}
static const struct xdg_surface_listener xsurf_listener = { .configure = xsurf_configure };

static void toplevel_configure(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {
    (void)d; (void)t; (void)w; (void)h; (void)s;
}
static void toplevel_close(void *d, struct xdg_toplevel *t) { (void)d; (void)t; running = 0; }
static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure, .close = toplevel_close,
};

static void ptr_enter(void *d, struct wl_pointer *p, uint32_t serial, struct wl_surface *s, wl_fixed_t x, wl_fixed_t y) {
    (void)d; (void)p; (void)s; (void)x; (void)y;
    last_serial = serial;
    fprintf(out_log, "# enter %.3f %.3f %.3f\n", now_ms(), wl_fixed_to_double(x), wl_fixed_to_double(y));
    fflush(out_log);
}
static void ptr_leave(void *d, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {
    (void)d; (void)p; (void)s; last_serial = serial;
}
static double py_y = 1e9;
static void ptr_motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t x, wl_fixed_t y) {
    (void)d; (void)p; (void)t; (void)x;
    py_y = wl_fixed_to_double(y);
}
static void ptr_button(void *d, struct wl_pointer *p, uint32_t serial, uint32_t t, uint32_t button, uint32_t state) {
    (void)d; (void)p; (void)t;
    last_serial = serial;
    if (button == BTN_LEFT && state == WL_POINTER_BUTTON_STATE_PRESSED && py_y < HEADER_H) {
        fprintf(out_log, "# move-request %.3f\n", now_ms());
        fflush(out_log);
        xdg_toplevel_move(toplevel, seat, serial);
    }
}
static void ptr_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t axis, wl_fixed_t value) {
    (void)d; (void)p; (void)t;
    if (axis != WL_POINTER_AXIS_VERTICAL_SCROLL) return;
    double v = wl_fixed_to_double(value);
    if (v == 0.0) return;
    double recv = now_ms();
    int next = v > 0 ? offset + STEP : offset - STEP;
    if (next < 0) next = 0;
    if (next > PAGE_H - VIEW_H) next = PAGE_H - VIEW_H;
    offset = next;
    seq++;
    if (q_n < MAX_Q) { q_seq[q_n] = seq; q_recv[q_n] = recv; q_n++; }
    if (!frame_inflight) submit_frame(NULL);
}
static void ptr_frame(void *d, struct wl_pointer *p) { (void)d; (void)p; }
static void ptr_axis_source(void *d, struct wl_pointer *p, uint32_t s) { (void)d; (void)p; (void)s; }
static void ptr_axis_stop(void *d, struct wl_pointer *p, uint32_t t, uint32_t a) { (void)d; (void)p; (void)t; (void)a; }
static void ptr_axis_discrete(void *d, struct wl_pointer *p, uint32_t a, int32_t n) { (void)d; (void)p; (void)a; (void)n; }
static const struct wl_pointer_listener pointer_listener = {
    .enter = ptr_enter, .leave = ptr_leave, .motion = ptr_motion, .button = ptr_button,
    .axis = ptr_axis, .frame = ptr_frame, .axis_source = ptr_axis_source,
    .axis_stop = ptr_axis_stop, .axis_discrete = ptr_axis_discrete,
};

static void seat_caps(void *d, struct wl_seat *s, uint32_t caps) {
    (void)d;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
        pointer = wl_seat_get_pointer(s);
        wl_pointer_add_listener(pointer, &pointer_listener, NULL);
    }
}
static void seat_name(void *d, struct wl_seat *s, const char *n) { (void)d; (void)s; (void)n; }
static const struct wl_seat_listener seat_listener = { .capabilities = seat_caps, .name = seat_name };

static void registry_global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t ver) {
    (void)d;
    if (!strcmp(iface, wl_compositor_interface.name))
        compositor = wl_registry_bind(r, name, &wl_compositor_interface, 4);
    else if (!strcmp(iface, wl_shm_interface.name))
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    else if (!strcmp(iface, xdg_wm_base_interface.name)) {
        wm_base = wl_registry_bind(r, name, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
    } else if (!strcmp(iface, wl_seat_interface.name)) {
        seat = wl_registry_bind(r, name, &wl_seat_interface, 5);
        wl_seat_add_listener(seat, &seat_listener, NULL);
    }
    (void)ver;
}
static void registry_remove(void *d, struct wl_registry *r, uint32_t name) { (void)d; (void)r; (void)name; }
static const struct wl_registry_listener registry_listener = { .global = registry_global, .global_remove = registry_remove };

int main(int argc, char **argv) {
    long run_ms = 4000;
    const char *log_path = NULL;
    for (int i = 1; i + 1 < argc; i += 2) {
        if (strcmp(argv[i], "--run-ms") == 0) run_ms = atol(argv[i + 1]);
        else if (strcmp(argv[i], "--log") == 0) log_path = argv[i + 1];
        else { fprintf(stderr, "usage: wl-scroll-client [--run-ms N] --log FILE\n"); return 2; }
    }
    if (!log_path) { fprintf(stderr, "wl-scroll-client: --log FILE required\n"); return 2; }
    out_log = fopen(log_path, "w");
    if (!out_log) { perror("wl-scroll-client: out_log"); return 2; }

    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "wl-scroll-client: no WAYLAND_DISPLAY\n"); return 2; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &registry_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !wm_base || !seat) { fprintf(stderr, "wl-scroll-client: missing globals\n"); return 2; }

    size_t bytes = (size_t)VIEW_W * VIEW_H * 4;
    int fd = memfd_create("e2e-scroll", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, (off_t)bytes) != 0) { perror("memfd"); return 2; }
    pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) { perror("mmap"); return 2; }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)bytes);
    buffer = wl_shm_pool_create_buffer(pool, 0, VIEW_W, VIEW_H, VIEW_W * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);

    surface = wl_compositor_create_surface(compositor);
    xsurf = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xsurf, &xsurf_listener, NULL);
    toplevel = xdg_surface_get_toplevel(xsurf);
    xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
    xdg_toplevel_set_title(toplevel, "flamewm-e2e-scroll");
    xdg_toplevel_set_app_id(toplevel, "flamewm-e2e-scroll");
    wl_surface_commit(surface);

    fprintf(out_log, "# ready_ms %.3f\n", now_ms());
    fflush(out_log);
    double deadline = now_ms() + (double)run_ms;
    wl_display_flush(dpy);
    while (running && now_ms() < deadline) {
        while (wl_display_prepare_read(dpy) != 0) wl_display_dispatch_pending(dpy);
        wl_display_flush(dpy);
        double left = deadline - now_ms();
        struct pollfd pfd = { wl_display_get_fd(dpy), POLLIN, 0 };
        int timeout = left > 0 ? (int)left : 0;
        if (poll(&pfd, 1, timeout) > 0 && (pfd.revents & POLLIN)) wl_display_read_events(dpy);
        else wl_display_cancel_read(dpy);
        if (wl_display_dispatch_pending(dpy) < 0) break;
    }
    fprintf(out_log, "# end_ms %.3f frames %d\n", now_ms(), seq);
    fclose(out_log);
    wl_display_disconnect(dpy);
    return 0;
}
