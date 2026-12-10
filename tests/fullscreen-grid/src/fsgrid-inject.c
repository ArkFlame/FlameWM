/* fsgrid-inject: XTEST pointer driver for the grid clients.
 *
 * Waits (event-driven, no polling: inotify + select) until the client's log has a `ready` line that stays
 * unchanged for --settle-ms, then resolves the target window on --display:
 *   - the client's own xid, if that XID is a viewable window on this display (native X11 / X11 under flamewm);
 *   - otherwise the largest viewable child of the root (the host window of a nested compositor).
 * It then presses button 1 at center, the four corners (2 px inset) and the 3x3 interior grid. Each expected
 * point is in client-local logical coordinates; the root position is the window origin plus that offset.
 * Emits one JSON line per injected press on stdout ({"ev":"inject",...}) and finally presses Escape.
 *
 * Usage: fsgrid-inject --display :N --session TOKEN --log PATH [--timeout SEC] [--settle-ms MS] [--no-escape]
 *        fsgrid-inject --display :N --session TOKEN --wait-redirect [--timeout SEC]
 * --session must match the FSGRID_SESSION property the runner set on the private display root; a mismatch
 * (or :0) is refused with exit 4 before any injection.
 * --wait-redirect blocks until the WM holds root SubstructureRedirect (exit 0), or exits 5 on timeout.
 * The ready line's root_x/root_y (client-reported placed origin) is used as the origin when present.
 * Exit: 0 injected; 2 usage; 3 timeout waiting for ready; 4 identity/XTEST/target failure; 5 no redirect.
 */
#define _GNU_SOURCE
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>
#include <X11/extensions/XTest.h>
#include <limits.h>
#include <signal.h>
#include <sys/inotify.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static int g_xerr = 0;
static int xerror_handler(Display *d, XErrorEvent *e) {
    (void)d; (void)e;
    g_xerr = 1; /* the XID may belong to another server; ignore BadWindow and carry on */
    return 0;
}

struct ready_line {
    int found;
    unsigned long xid;
    int w, h;
    int has_root;          /* client reported its placed root origin (root_x/root_y) */
    int root_x, root_y;
};

/* Reads the log and keeps the LAST ready line. Field matches are on quoted keys so "buf_w" never matches "w". */
static struct ready_line read_last_ready(const char *path) {
    struct ready_line r = {0, 0, 0, 0, 0, 0, 0};
    FILE *f = fopen(path, "r");
    if (!f) return r;
    char *line = NULL;
    size_t cap = 0;
    while (getline(&line, &cap, f) > 0) {
        if (!strstr(line, "\"ev\":\"ready\"")) continue;
        struct ready_line cur = {1, 0, 0, 0, 0, 0, 0};
        const char *p;
        if ((p = strstr(line, "\"xid\":"))) cur.xid = strtoul(p + 6, NULL, 10);
        if ((p = strstr(line, "\"w\":"))) cur.w = atoi(p + 4);
        if ((p = strstr(line, "\"h\":"))) cur.h = atoi(p + 4);
        if ((p = strstr(line, "\"root_x\":"))) {
            cur.root_x = atoi(p + 9);
            cur.has_root = 1;
        }
        if ((p = strstr(line, "\"root_y\":"))) cur.root_y = atoi(p + 9);
        r = cur;
    }
    free(line);
    fclose(f);
    return r;
}

/* Blocks until the log is ready and settled (no change for settle_ms after a ready line), or until the
 * deadline passes. Returns 0 on success, -1 on timeout. */
static int wait_settled_ready(const char *log_path, int settle_ms, double deadline_ms, struct ready_line *out) {
    char dir[PATH_MAX];
    strncpy(dir, log_path, sizeof dir - 1);
    dir[sizeof dir - 1] = 0;
    char *slash = strrchr(dir, '/');
    if (slash) *slash = 0; else strcpy(dir, ".");

    int ifd = inotify_init1(IN_CLOEXEC);
    if (ifd < 0 || inotify_add_watch(ifd, dir, IN_MODIFY | IN_CREATE | IN_MOVED_TO) < 0) return -1;

    for (;;) {
        struct ready_line r = read_last_ready(log_path);
        double now = 0;
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        now = ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
        if (now >= deadline_ms) { close(ifd); return -1; }
        if (!r.found) {
            /* Wait for the next modification event, bounded by the deadline. */
            fd_set rs; FD_ZERO(&rs); FD_SET(ifd, &rs);
            struct timeval tv = {0, 200000};
            if (select(ifd + 1, &rs, NULL, NULL, &tv) > 0) {
                char buf[4096];
                if (read(ifd, buf, sizeof buf) < 0) { }
            }
            continue;
        }
        /* A ready line exists: it must stay the last one for settle_ms. */
        fd_set rs; FD_ZERO(&rs); FD_SET(ifd, &rs);
        struct timeval tv = {settle_ms / 1000, (settle_ms % 1000) * 1000};
        int n = select(ifd + 1, &rs, NULL, NULL, &tv);
        if (n > 0) {
            char buf[4096];
            if (read(ifd, buf, sizeof buf) < 0) { }
            continue; /* the log changed: re-read and restart the settle timer */
        }
        *out = read_last_ready(log_path);
        close(ifd);
        return 0;
    }
}

static Window largest_child(Display *dpy, Window root, Window *area_xid_out) {
    Window root_ret, parent_ret, *kids = NULL;
    unsigned int nkids = 0;
    Window best = 0;
    unsigned long best_area = 0;
    if (!XQueryTree(dpy, root, &root_ret, &parent_ret, &kids, &nkids)) return 0;
    for (unsigned int i = 0; i < nkids; ++i) {
        XWindowAttributes wa;
        g_xerr = 0;
        if (!XGetWindowAttributes(dpy, kids[i], &wa) || g_xerr) continue;
        if (wa.map_state != IsViewable) continue;
        unsigned long area = (unsigned long)wa.width * (unsigned long)wa.height;
        if (area > best_area) { best_area = area; best = kids[i]; }
    }
    if (kids) XFree(kids);
    *area_xid_out = best;
    return best;
}

static double wm_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

/* Display identity: the runner stamps its private Xvfb root with FSGRID_SESSION=<token>. Refuse :0 outright and
 * refuse any display whose root does not carry this run's token. Returns 0 when the display is ours. */
static int check_display_identity(const char *display_name, const char *token) {
    if (!token || !*token) return -1;
    if (!strcmp(display_name, ":0") || !strcmp(display_name, "0") || !strncmp(display_name, ":0.", 3)) return -1;
    Display *dpy = XOpenDisplay(display_name);
    if (!dpy) return -1;
    int ok = -1;
    Atom prop = XInternAtom(dpy, "FSGRID_SESSION", True);
    if (prop != None) {
        Atom type = None;
        int fmt = 0;
        unsigned long n = 0, after = 0;
        unsigned char *data = NULL;
        int st = XGetWindowProperty(dpy, DefaultRootWindow(dpy), prop, 0, 256, False, AnyPropertyType,
                                    &type, &fmt, &n, &after, &data);
        if (st == Success && data && n == strlen(token) && memcmp(data, token, n) == 0) ok = 0;
        if (data) XFree(data);
    }
    XCloseDisplay(dpy);
    return ok;
}

/* Event-driven wait for the WM's root SubstructureRedirect selection. XGetWindowAttributes(root).all_event_masks
 * is the union of every client's root mask. The wait blocks on the X socket and re-checks only when the server
 * sends an event (PropertyNotify on root: the WM publishes its claim there). Returns 1 when held, 0 on timeout. */
static int wait_wm_redirect(Display *dpy, int timeout_ms) {
    Window root = DefaultRootWindow(dpy);
    XSelectInput(dpy, root, PropertyChangeMask);
    XSync(dpy, False);
    int fd = ConnectionNumber(dpy);
    double deadline = wm_now_ms() + timeout_ms;
    for (;;) {
        XWindowAttributes wa;
        if (XGetWindowAttributes(dpy, root, &wa) && (wa.all_event_masks & SubstructureRedirectMask)) return 1;
        while (XPending(dpy)) {
            XEvent e;
            XNextEvent(dpy, &e);
        }
        if (XGetWindowAttributes(dpy, root, &wa) && (wa.all_event_masks & SubstructureRedirectMask)) return 1;
        double left = deadline - wm_now_ms();
        if (left <= 0) return 0;
        fd_set rs;
        FD_ZERO(&rs);
        FD_SET(fd, &rs);
        struct timeval tv = {(time_t)(left / 1000.0), (suseconds_t)((left - (time_t)(left / 1000.0) * 1000.0) * 1000.0)};
        if (select(fd + 1, &rs, NULL, NULL, &tv) <= 0) {
            /* timeout or EINTR: one last check before giving up */
            if (XGetWindowAttributes(dpy, root, &wa) && (wa.all_event_masks & SubstructureRedirectMask)) return 1;
            if (wm_now_ms() >= deadline) return 0;
        }
    }
}

static int g_injected = 0;
static int g_releases = 0;
static const char *g_log = NULL;
static int g_echo_ifd = -1;

static double mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

/* Number of log lines containing needle. */
static int count_lines_with(const char *path, const char *needle) {
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    char *line = NULL;
    size_t cap = 0;
    int n = 0;
    while (getline(&line, &cap, f) > 0)
        if (strstr(line, needle)) ++n;
    free(line);
    fclose(f);
    return n;
}

/* Blocks (inotify + select, bounded) until the client has logged at least `want` lines containing needle. */
static int wait_for_count(int ifd, const char *path, const char *needle, int want, int timeout_ms) {
    double deadline = mono_ms() + timeout_ms;
    for (;;) {
        if (count_lines_with(path, needle) >= want) return 1;
        double left = deadline - mono_ms();
        if (left <= 0) return 0;
        fd_set rs;
        FD_ZERO(&rs);
        FD_SET(ifd, &rs);
        struct timeval tv = {(time_t)(left / 1000.0), (suseconds_t)((left - (time_t)(left / 1000.0) * 1000.0) * 1000.0)};
        if (select(ifd + 1, &rs, NULL, NULL, &tv) > 0) {
            char buf[4096];
            if (read(ifd, buf, sizeof buf) < 0) { }
        }
    }
}

/* One serial step: move, press, release, then wait until the client echoes the release (bounded 2 s). Serial
 * echo keeps every event attributable to its point; an unechoed point is reported as "echo":false. */
static void inject_press(Display *dpy, int rx, int ry, int lx, int ly, const char *name) {
    ++g_injected;
    XTestFakeMotionEvent(dpy, -1, rx, ry, CurrentTime);
    XSync(dpy, False);
    XTestFakeButtonEvent(dpy, 1, True, CurrentTime);
    XSync(dpy, False);
    XTestFakeButtonEvent(dpy, 1, False, CurrentTime);
    XSync(dpy, False);
    int echo = wait_for_count(g_echo_ifd, g_log, "\"ev\":\"release\"", ++g_releases, 2000);
    printf("{\"ev\":\"inject\",\"name\":\"%s\",\"x\":%d,\"y\":%d,\"button\":1,\"root_x\":%d,\"root_y\":%d,"
           "\"echo\":%s}\n", name, lx, ly, rx, ry, echo ? "true" : "false");
    fflush(stdout);
}

static void alarm_handler(int sig) {
    (void)sig;
    static const char msg[] = "{\"ev\":\"inject_error\",\"what\":\"global timeout\"}\n";
    ssize_t w = write(1, msg, sizeof msg - 1);
    (void)w;
    _exit(3);
}

int main(int argc, char **argv) {
    const char *display_name = getenv("DISPLAY");
    const char *log_path = NULL;
    const char *session = NULL;
    int wait_redirect = 0;
    int timeout_s = 20, settle_ms = 400, send_escape = 1, ins = 2;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--display") && i + 1 < argc) display_name = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) log_path = argv[++i];
        else if (!strcmp(argv[i], "--session") && i + 1 < argc) session = argv[++i];
        else if (!strcmp(argv[i], "--wait-redirect")) wait_redirect = 1;
        else if (!strcmp(argv[i], "--timeout") && i + 1 < argc) timeout_s = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--settle-ms") && i + 1 < argc) settle_ms = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--no-escape")) send_escape = 0;
        else if (!strcmp(argv[i], "--corner-inset") && i + 1 < argc) ins = atoi(argv[++i]);
        else { fprintf(stderr, "usage: fsgrid-inject --display :N --session TOKEN [--wait-redirect | --log PATH] [--timeout S] [--settle-ms MS] [--no-escape]\n"); return 2; }
    }
    if (!display_name || timeout_s <= 0 || settle_ms <= 0 || (!wait_redirect && !log_path)) {
        fprintf(stderr, "fsgrid-inject: --display and --log (or --wait-redirect) are required\n");
        return 2;
    }
    /* Never inject into a display that is not the runner's private Xvfb. */
    if (check_display_identity(display_name, session) != 0) {
        printf("{\"ev\":\"inject_error\",\"what\":\"display identity mismatch: not the private session display\"}\n");
        return 4;
    }
    signal(SIGALRM, alarm_handler);
    alarm((unsigned)timeout_s + 5);

    if (wait_redirect) {
        XSetErrorHandler(xerror_handler);
        Display *wdpy = XOpenDisplay(display_name);
        if (!wdpy) { printf("{\"ev\":\"inject_error\",\"what\":\"XOpenDisplay\"}\n"); return 4; }
        int held = wait_wm_redirect(wdpy, timeout_s * 1000);
        XCloseDisplay(wdpy);
        if (!held) {
            printf("{\"ev\":\"redirect_timeout\",\"timeout_s\":%d}\n", timeout_s);
            return 5;
        }
        printf("{\"ev\":\"redirect_held\"}\n");
        return 0;
    }

    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    double deadline = ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6 + timeout_s * 1000.0;
    struct ready_line rl;
    if (wait_settled_ready(log_path, settle_ms, deadline, &rl) != 0) {
        printf("{\"ev\":\"inject_error\",\"what\":\"no settled ready line\"}\n");
        return 3;
    }

    g_log = log_path;
    {
        char dir[PATH_MAX];
        strncpy(dir, log_path, sizeof dir - 1);
        dir[sizeof dir - 1] = 0;
        char *slash = strrchr(dir, '/');
        if (slash) *slash = 0; else strcpy(dir, ".");
        g_echo_ifd = inotify_init1(IN_CLOEXEC);
        if (g_echo_ifd < 0 || inotify_add_watch(g_echo_ifd, dir, IN_MODIFY) < 0) {
            printf("{\"ev\":\"inject_error\",\"what\":\"inotify\"}\n");
            return 3;
        }
    }
    XSetErrorHandler(xerror_handler);
    Display *dpy = XOpenDisplay(display_name);
    if (!dpy) { printf("{\"ev\":\"inject_error\",\"what\":\"XOpenDisplay\"}\n"); return 4; }
    int ev = 0, err = 0, maj = 0, min = 0;
    if (!XTestQueryExtension(dpy, &ev, &err, &maj, &min)) {
        printf("{\"ev\":\"inject_error\",\"what\":\"no XTEST\"}\n");
        return 4;
    }
    Window root = DefaultRootWindow(dpy);
    Window win = 0;
    XWindowAttributes wa;
    if (rl.xid) {
        g_xerr = 0;
        if (XGetWindowAttributes(dpy, (Window)rl.xid, &wa) && !g_xerr && wa.map_state == IsViewable) win = (Window)rl.xid;
    }
    const char *how = "client-xid";
    if (!win) { how = "largest-child"; largest_child(dpy, root, &win); }
    if (!win) {
        printf("{\"ev\":\"inject_error\",\"what\":\"no target window\"}\n");
        return 4;
    }
    int rx = 0, ry = 0;
    Window child = 0;
    XTranslateCoordinates(dpy, win, root, 0, 0, &rx, &ry, &child);
    /* Origin of the client's window in root coordinates. Native X11: the client's own reported root origin.
     * Nested host (XWayland under a compositor window): the host origin plus the client's placed offset inside
     * its own root, which the client reports in the ready line. */
    const char *origin_src = "translate";
    if (rl.has_root) {
        if (!strcmp(how, "client-xid")) { rx = rl.root_x; ry = rl.root_y; origin_src = "ready"; }
        else { rx += rl.root_x; ry += rl.root_y; origin_src = "host+ready"; }
    }
    int w = rl.w, h = rl.h;
    /* Corners sit inside the client rect: inset clamped to half the smaller side. */
    int half = (w < h ? w : h) / 2 - 1;
    if (ins > half) ins = half < 0 ? 0 : half;
    if (ins < 0) ins = 0;

    printf("{\"ev\":\"inject_start\",\"window\":%lu,\"how\":\"%s\",\"origin\":\"%s\",\"origin_x\":%d,\"origin_y\":%d,"
           "\"w\":%d,\"h\":%d,\"corner_inset\":%d}\n", (unsigned long)win, how, origin_src, rx, ry, w, h, ins);
    fflush(stdout);

    /* Expected points in client-local logical coordinates. Corners use an inset inside the client rect; grid
     * points are the 3x3 interior lattice, with the centre already covered above. */
    inject_press(dpy, rx + w / 2, ry + h / 2, w / 2, h / 2, "center");
    inject_press(dpy, rx + ins, ry + ins, ins, ins, "corner_tl");
    inject_press(dpy, rx + w - 1 - ins, ry + ins, w - 1 - ins, ins, "corner_tr");
    inject_press(dpy, rx + ins, ry + h - 1 - ins, ins, h - 1 - ins, "corner_bl");
    inject_press(dpy, rx + w - 1 - ins, ry + h - 1 - ins, w - 1 - ins, h - 1 - ins, "corner_br");
    for (int j = 1; j <= 3; ++j) {
        for (int i = 1; i <= 3; ++i) {
            if (i == 2 && j == 2) continue;
            int lx = w * i / 4, ly = h * j / 4;
            char name[24];
            snprintf(name, sizeof name, "grid_%d_%d", i, j);
            inject_press(dpy, rx + lx, ry + ly, lx, ly, name);
        }
    }
    if (send_escape) {
        KeyCode kc = XKeysymToKeycode(dpy, XK_Escape);
        XTestFakeKeyEvent(dpy, kc, True, CurrentTime);
        XTestFakeKeyEvent(dpy, kc, False, CurrentTime);
        XSync(dpy, False);
    }
    printf("{\"ev\":\"inject_done\",\"count\":%d,\"escape\":%s}\n", g_injected, send_escape ? "true" : "false");
    fflush(stdout);
    XCloseDisplay(dpy);
    return 0;
}
