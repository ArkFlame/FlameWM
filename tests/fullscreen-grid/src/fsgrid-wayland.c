/* fsgrid-wayland: deterministic coordinate-grid client for native Wayland (xdg-shell, wl_shm).
 *
 * Modes (--mode):
 *   windowed          xdg toplevel, logical size from --size (default 800x600), buffer = logical * scale
 *   fullscreen        xdg_toplevel.set_fullscreen on the first advertised wl_output; size from configure
 *   viewport          buffer --buffer WxH drawn, wp_viewport destination --logical WxH (emulated resolution)
 * Options: --log PATH, --size WxH, --scale 1|2 (wl_surface.set_buffer_scale, windowed/fullscreen),
 *          --buffer WxH and --logical WxH (viewport), --relative (zwp_relative_pointer, logs dx/dy),
 *          --lock (zwp_pointer_constraints lock_pointer; implies --relative).
 * Pointer events are logged in surface-local logical coordinates. Button codes are mapped to X numbering
 * (BTN_LEFT 272 -> 1, BTN_MIDDLE 274 -> 2, BTN_RIGHT 273 -> 3) so the runner compares like with like.
 * Escape exits. Generated protocol glue lives in gen/, produced by the Makefile with wayland-scanner.
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include <wayland-util.h>
#include <string.h>

#include "fsgrid_common.h"
#include "gen/viewporter-client-protocol.h"
#include "gen/xdg-shell-client-protocol.h"
#include "gen/pointer-constraints-unstable-v1-client-protocol.h"
#include "gen/relative-pointer-unstable-v1-client-protocol.h"

struct app {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm_base;
    struct wl_seat *seat;
    struct wl_output *output;
    struct wp_viewporter *viewporter;
    struct zwp_pointer_constraints_v1 *constraints;
    struct zwp_relative_pointer_manager_v1 *rel_mgr;
    struct wl_pointer *pointer;
    struct wl_keyboard *keyboard;
    struct zwp_relative_pointer_v1 *rel_ptr;
    struct zwp_locked_pointer_v1 *locked;
    struct wl_surface *surface;
    struct xdg_surface *xdg_surface;
    struct xdg_toplevel *toplevel;
    struct wp_viewport *viewport;

    const char *mode;
    int want_w, want_h;       /* windowed logical size request */
    int buf_w, buf_h;         /* viewport-mode buffer size */
    int scale;
    int relative, lock;
    int fullscreen;

    int logical_w, logical_h; /* last size from configure (or requested) */
    int have_size;
    int shown_w, shown_h;     /* logical size of the last ready line */
    int running;

    struct wl_buffer *buffer; /* current buffer, replaced on each draw */
    void *pixels;
    size_t pixels_len;
};

static uint32_t wl_to_x_button(uint32_t code) {
    switch (code) {
    case BTN_LEFT: return 1;
    case BTN_MIDDLE: return 2;
    case BTN_RIGHT: return 3;
    default: return code;
    }
}

/* ---------- pointer / keyboard ---------- */
static void ptr_enter(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
    fsgrid_event("enter", ",\"x\":%.3f,\"y\":%.3f", wl_fixed_to_double(sx), wl_fixed_to_double(sy));
}
static void ptr_leave(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {
    fsgrid_event("leave", "");
}
static void ptr_motion(void *data, struct wl_pointer *p, uint32_t time, wl_fixed_t sx, wl_fixed_t sy) {
    fsgrid_event("motion", ",\"x\":%.3f,\"y\":%.3f,\"time\":%u", wl_fixed_to_double(sx), wl_fixed_to_double(sy), time);
}
static void ptr_button(void *data, struct wl_pointer *p, uint32_t serial, uint32_t time, uint32_t button, uint32_t state) {
    struct app *a = data;
    (void)a;
    fsgrid_event(state == WL_POINTER_BUTTON_STATE_PRESSED ? "press" : "release",
                 ",\"button\":%u,\"raw_code\":%u,\"time\":%u", wl_to_x_button(button), button, time);
}
static void ptr_axis(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis, wl_fixed_t value) {
    fsgrid_event("axis", ",\"axis\":%u,\"value\":%.3f", axis, wl_fixed_to_double(value));
}
static void ptr_frame(void *data, struct wl_pointer *p) {}
static void ptr_axis_source(void *data, struct wl_pointer *p, uint32_t s) {}
static void ptr_axis_stop(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis) {}
static void ptr_axis_discrete(void *data, struct wl_pointer *p, uint32_t axis, int32_t d) {}
static void ptr_axis_value120(void *data, struct wl_pointer *p, uint32_t axis, int32_t d) {}
static void ptr_axis_relative_direction(void *data, struct wl_pointer *p, uint32_t axis, uint32_t dir) {}
static const struct wl_pointer_listener pointer_listener = {
    .enter = ptr_enter, .leave = ptr_leave, .motion = ptr_motion, .button = ptr_button, .axis = ptr_axis,
    .frame = ptr_frame, .axis_source = ptr_axis_source, .axis_stop = ptr_axis_stop,
    .axis_discrete = ptr_axis_discrete, .axis_value120 = ptr_axis_value120,
    .axis_relative_direction = ptr_axis_relative_direction,
};

static void kb_keymap(void *data, struct wl_keyboard *k, uint32_t format, int32_t fd, uint32_t size) {
    close(fd); /* keymap unused: Escape is matched by evdev code */
}
static void kb_enter(void *data, struct wl_keyboard *k, uint32_t serial, struct wl_surface *s, struct wl_array *keys) {}
static void kb_leave(void *data, struct wl_keyboard *k, uint32_t serial, struct wl_surface *s) {}
static void kb_key(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
    struct app *a = data;
    if (state == WL_KEYBOARD_KEY_STATE_PRESSED && (key == KEY_ESC || key == KEY_Q)) {
        fsgrid_event("exit", ",\"reason\":\"key\",\"evdev\":%u", key);
        a->running = 0;
    }
}
static void kb_modifiers(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t d, uint32_t l, uint32_t lk, uint32_t g) {}
static void kb_repeat(void *data, struct wl_keyboard *k, int32_t rate, int32_t delay) {}
static const struct wl_keyboard_listener keyboard_listener = {
    .keymap = kb_keymap, .enter = kb_enter, .leave = kb_leave, .key = kb_key,
    .modifiers = kb_modifiers, .repeat_info = kb_repeat,
};

static void rel_motion(void *data, struct zwp_relative_pointer_v1 *r, uint32_t hi, uint32_t lo,
                       wl_fixed_t dx, wl_fixed_t dy, wl_fixed_t dxu, wl_fixed_t dyu) {
    fsgrid_event("raw_motion", ",\"dx\":%.3f,\"dy\":%.3f,\"dx_unaccel\":%.3f,\"dy_unaccel\":%.3f",
                 wl_fixed_to_double(dx), wl_fixed_to_double(dy), wl_fixed_to_double(dxu), wl_fixed_to_double(dyu));
}
static const struct zwp_relative_pointer_v1_listener rel_listener = {.relative_motion = rel_motion};

static void seat_caps(void *data, struct wl_seat *seat, uint32_t caps) {
    struct app *a = data;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !a->pointer) {
        a->pointer = wl_seat_get_pointer(seat);
        wl_pointer_add_listener(a->pointer, &pointer_listener, a);
        if ((a->relative || a->lock) && a->rel_mgr) {
            a->rel_ptr = zwp_relative_pointer_manager_v1_get_relative_pointer(a->rel_mgr, a->pointer);
            zwp_relative_pointer_v1_add_listener(a->rel_ptr, &rel_listener, a);
        }
        if (a->lock && a->constraints && a->surface) {
            a->locked = zwp_pointer_constraints_v1_lock_pointer(a->constraints, a->surface, a->pointer, NULL,
                                                                ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);
            fsgrid_event("lock_requested", "");
        }
    }
    if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !a->keyboard) {
        a->keyboard = wl_seat_get_keyboard(seat);
        wl_keyboard_add_listener(a->keyboard, &keyboard_listener, a);
    }
}
static void seat_name(void *data, struct wl_seat *seat, const char *name) {}
static const struct wl_seat_listener seat_listener = {.capabilities = seat_caps, .name = seat_name};

/* ---------- drawing ---------- */
static struct wl_buffer *make_buffer(struct app *a, int bw, int bh) {
    size_t stride = (size_t)bw * 4, len = stride * (size_t)bh;
    int fd = memfd_create("fsgrid", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, (off_t)len) < 0) { fsgrid_event("error", ",\"what\":\"memfd\""); exit(1); }
    void *px = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (px == MAP_FAILED) { fsgrid_event("error", ",\"what\":\"mmap\""); exit(1); }
    struct wl_shm_pool *pool = wl_shm_create_pool(a->shm, fd, (int32_t)len);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(pool, 0, bw, bh, (int32_t)stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    fsgrid_draw(px, bw, bw, bh, a->logical_w, a->logical_h, a->mode);
    /* The previous buffer is replaced at commit; unmapping it here is safe because the client never reads it again. */
    if (a->buffer) wl_buffer_destroy(a->buffer);
    if (a->pixels) munmap(a->pixels, a->pixels_len);
    a->pixels = px;
    a->pixels_len = len;
    return buf;
}

static void present(struct app *a) {
    int bw, bh;
    if (!strcmp(a->mode, "viewport")) {
        bw = a->buf_w; bh = a->buf_h;
        wp_viewport_set_destination(a->viewport, a->logical_w, a->logical_h);
    } else {
        bw = a->logical_w * a->scale; bh = a->logical_h * a->scale;
        wl_surface_set_buffer_scale(a->surface, a->scale);
    }
    a->buffer = make_buffer(a, bw, bh);
    wl_surface_attach(a->surface, a->buffer, 0, 0);
    wl_surface_damage_buffer(a->surface, 0, 0, bw, bh);
    wl_surface_commit(a->surface);
    if (a->shown_w != a->logical_w || a->shown_h != a->logical_h) {
        a->shown_w = a->logical_w; a->shown_h = a->logical_h;
        fsgrid_event("ready", ",\"w\":%d,\"h\":%d,\"buf_w\":%d,\"buf_h\":%d,\"scale\":%d,\"mode\":\"%s\"",
                     a->logical_w, a->logical_h, bw, bh, a->scale, a->mode);
    }
}

/* ---------- xdg shell ---------- */
static void wm_ping(void *data, struct xdg_wm_base *b, uint32_t serial) { xdg_wm_base_pong(b, serial); }
static const struct xdg_wm_base_listener wm_base_listener = {.ping = wm_ping};

static void surface_configure(void *data, struct xdg_surface *s, uint32_t serial) {
    struct app *a = data;
    xdg_surface_ack_configure(s, serial);
    if (!a->have_size) {
        a->logical_w = a->want_w; a->logical_h = a->want_h;
    }
    present(a);
}
static const struct xdg_surface_listener xdg_surface_listener = {.configure = surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *states) {
    struct app *a = data;
    if (w > 0 && h > 0 && !strcmp(a->mode, "fullscreen")) {
        a->logical_w = w; a->logical_h = h; a->have_size = 1;
    } else if (w > 0 && h > 0 && a->fullscreen) {
        a->logical_w = w; a->logical_h = h; a->have_size = 1;
    }
    fsgrid_event("configure", ",\"w\":%d,\"h\":%d", w, h);
}
static void toplevel_close(void *data, struct xdg_toplevel *t) {
    struct app *a = data;
    fsgrid_event("exit", ",\"reason\":\"close\"");
    a->running = 0;
}
static void toplevel_bounds(void *data, struct xdg_toplevel *t, int32_t w, int32_t h) {}
static void toplevel_caps(void *data, struct xdg_toplevel *t, struct wl_array *caps) {}
static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure, .close = toplevel_close, .configure_bounds = toplevel_bounds,
    .wm_capabilities = toplevel_caps,
};

/* ---------- registry ---------- */
static void registry_global(void *data, struct wl_registry *reg, uint32_t name, const char *iface, uint32_t version) {
    struct app *a = data;
    if (!strcmp(iface, wl_compositor_interface.name))
        a->compositor = wl_registry_bind(reg, name, &wl_compositor_interface, 4);
    else if (!strcmp(iface, wl_shm_interface.name))
        a->shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    else if (!strcmp(iface, xdg_wm_base_interface.name))
        a->wm_base = wl_registry_bind(reg, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(iface, wl_seat_interface.name))
    {
        a->seat = wl_registry_bind(reg, name, &wl_seat_interface, version < 5 ? version : 5);
        wl_seat_add_listener(a->seat, &seat_listener, a); /* before the first roundtrip, or the caps event is dropped */
    }
    else if (!strcmp(iface, wl_output_interface.name) && !a->output)
        a->output = wl_registry_bind(reg, name, &wl_output_interface, version < 3 ? version : 3);
    else if (!strcmp(iface, wp_viewporter_interface.name))
        a->viewporter = wl_registry_bind(reg, name, &wp_viewporter_interface, 1);
    else if (!strcmp(iface, zwp_pointer_constraints_v1_interface.name))
        a->constraints = wl_registry_bind(reg, name, &zwp_pointer_constraints_v1_interface, 1);
    else if (!strcmp(iface, zwp_relative_pointer_manager_v1_interface.name))
        a->rel_mgr = wl_registry_bind(reg, name, &zwp_relative_pointer_manager_v1_interface, 1);
}
static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {}
static const struct wl_registry_listener registry_listener = {.global = registry_global, .global_remove = registry_remove};

static int parse_opts(struct app *a, int argc, char **argv, const char **log_path) {
    a->mode = "windowed";
    a->want_w = 800; a->want_h = 600;
    a->buf_w = 640; a->buf_h = 360;
    a->logical_w = 1280; a->logical_h = 720;
    a->scale = 1;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--mode") && i + 1 < argc) a->mode = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) *log_path = argv[++i];
        else if (!strcmp(argv[i], "--size") && i + 1 < argc) { if (fsgrid_parse_size(argv[++i], &a->want_w, &a->want_h)) return -1; }
        else if (!strcmp(argv[i], "--buffer") && i + 1 < argc) { if (fsgrid_parse_size(argv[++i], &a->buf_w, &a->buf_h)) return -1; }
        else if (!strcmp(argv[i], "--logical") && i + 1 < argc) { if (fsgrid_parse_size(argv[++i], &a->logical_w, &a->logical_h)) return -1; }
        else if (!strcmp(argv[i], "--scale") && i + 1 < argc) a->scale = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--relative")) a->relative = 1;
        else if (!strcmp(argv[i], "--lock")) { a->lock = 1; a->relative = 1; }
        else return -1;
    }
    if (a->scale != 1 && a->scale != 2) return -1;
    if (!strcmp(a->mode, "fullscreen")) a->fullscreen = 1;
    else if (!strcmp(a->mode, "viewport")) { a->fullscreen = 0; }
    else if (strcmp(a->mode, "windowed")) return -1;
    /* Non-viewport modes: provisional logical size is the request until the first configure. */
    if (strcmp(a->mode, "viewport")) { a->logical_w = a->want_w; a->logical_h = a->want_h; }
    return 0;
}

int main(int argc, char **argv) {
    struct app a;
    memset(&a, 0, sizeof a);
    const char *log_path = NULL;
    if (parse_opts(&a, argc, argv, &log_path)) {
        fprintf(stderr, "usage: fsgrid-wayland --mode windowed|fullscreen|viewport [--log P] [--size WxH] "
                        "[--scale 1|2] [--buffer WxH --logical WxH] [--relative] [--lock]\n");
        return 2;
    }
    if (fsgrid_open_log(log_path)) return 2;
    a.display = wl_display_connect(NULL);
    if (!a.display) { fsgrid_event("error", ",\"what\":\"wl_display_connect\""); return 1; }
    a.registry = wl_display_get_registry(a.display);
    wl_registry_add_listener(a.registry, &registry_listener, &a);
    wl_display_roundtrip(a.display);
    wl_display_roundtrip(a.display); /* second pass: seat/pointer caps arrive after the registry */
    if (!a.compositor || !a.shm || !a.wm_base) {
        fsgrid_event("error", ",\"what\":\"missing globals\"");
        return 1;
    }
    fsgrid_event("start", ",\"backend\":\"wayland\",\"mode\":\"%s\",\"pid\":%d,\"scale\":%d,\"relative\":%s,"
                 "\"lock\":%s,\"viewporter\":%s,\"output\":%s,\"req_w\":%d,\"req_h\":%d",
                 a.mode, (int)getpid(), a.scale, a.relative ? "true" : "false", a.lock ? "true" : "false",
                 a.viewporter ? "true" : "false", a.output ? "true" : "false", a.want_w, a.want_h);
    xdg_wm_base_add_listener(a.wm_base, &wm_base_listener, &a);
    a.surface = wl_compositor_create_surface(a.compositor);
    a.xdg_surface = xdg_wm_base_get_xdg_surface(a.wm_base, a.surface);
    xdg_surface_add_listener(a.xdg_surface, &xdg_surface_listener, &a);
    a.toplevel = xdg_surface_get_toplevel(a.xdg_surface);
    xdg_toplevel_add_listener(a.toplevel, &toplevel_listener, &a);
    xdg_toplevel_set_title(a.toplevel, "FSGRID wayland");
    xdg_toplevel_set_app_id(a.toplevel, "fsgrid");
    if (a.fullscreen) xdg_toplevel_set_fullscreen(a.toplevel, a.output);
    if (a.viewporter) {
        a.viewport = wp_viewporter_get_viewport(a.viewporter, a.surface);
    } else if (!strcmp(a.mode, "viewport")) {
        fsgrid_event("error", ",\"what\":\"viewporter missing\"");
        return 1;
    }
    if (a.lock && a.pointer && a.constraints && !a.locked) {
        a.locked = zwp_pointer_constraints_v1_lock_pointer(a.constraints, a.surface, a.pointer, NULL,
                                                           ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);
        fsgrid_event("lock_requested", "");
    }
    wl_surface_commit(a.surface); /* initial commit without a buffer, per xdg-shell */
    a.running = 1;
    /* Viewport mode keeps the logical size fixed by --logical; drawing happens in surface_configure. */
    if (!strcmp(a.mode, "viewport")) a.have_size = 1;
    while (a.running && wl_display_dispatch(a.display) != -1) {
    }
    fsgrid_event("shutdown", ",\"last_w\":%d,\"last_h\":%d", a.logical_w, a.logical_h);
    if (a.locked) zwp_locked_pointer_v1_destroy(a.locked);
    if (a.rel_ptr) zwp_relative_pointer_v1_destroy(a.rel_ptr);
    if (a.buffer) wl_buffer_destroy(a.buffer);
    if (a.pixels) munmap(a.pixels, a.pixels_len);
    wl_display_disconnect(a.display);
    if (fsgrid_fp && fsgrid_fp != stderr) fclose(fsgrid_fp);
    return 0;
}
