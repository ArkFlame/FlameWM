/* xinject: XTEST input and event-driven readiness helper for scripts/fullscreen-frames.
 *
 * Replaces xdotool (not installed here). Built by scripts/fullscreen-frames with
 *   cc -O2 -Wall -Wextra scripts/xinject.c $(pkg-config --cflags --libs x11 xtst) -lm
 * Only ever pointed at a private nested display (Xephyr) chosen by the caller.
 *
 * Usage: xinject [--display D] COMMAND [COMMAND ...]
 *   A sequence of commands runs on ONE connection. XTest releases held keys and can reset the
 *   pointer when the injecting client disconnects, so "key down" and its "key up" (or a move and
 *   the click that follows it) must be in the same invocation.
 *   move X Y                     warp the pointer through XTEST
 *   pointer                      print "pointer root=X,Y" (verification read-back)
 *   click BUTTON                 press and release BUTTON at the current pointer
 *   key down|up KEYSYM           one key edge; KEYSYM is an X keysym name or alias
 *   chord KEY1+KEY2+...+KEYN HOLD_MS
 *                                press modifiers KEY1..KEYn-1, tap the last key,
 *                                hold HOLD_MS, release modifiers. alt+Tab 1000 = hold Alt,
 *                                tap Tab, keep Alt down 1 s, release Alt.
 *   hold-stdin TIMEOUT_MS        block until stdin has data or EOF, or TIMEOUT_MS (keeps Alt down
 *                                while the caller captures a frame; select, no polling)
 *   wait-x TIMEOUT_MS            block until the display accepts connections
 *                                (inotify on /tmp/.X11-unix, no polling)
 *   wait-map PID TIMEOUT_MS      block until a viewable window with _NET_WM_PID == PID
 *                                exists (SubstructureNotify on root, no polling)
 *   wait-prop NAME TIMEOUT_MS    block until root property NAME holds a WINDOW id (PropertyNotify,
 *                                no polling; interns NAME so a WM that sets it later is seen)
 * Exit: 0 ok, 2 usage, 3 timeout, 4 unknown keysym/keycode, 5 XTEST unavailable, 6 cannot connect.
 */
#define _GNU_SOURCE
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/keysym.h>
#include <X11/extensions/XTest.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/select.h>
#include <time.h>
#include <unistd.h>

static const char *g_display = NULL;

static long mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long)ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

static int usage(void) {
    fprintf(stderr,
            "usage: xinject [--display D] move X Y | pointer | click B | key down|up KEYSYM |\n"
            "               chord K1+K2 HOLD_MS | wait-x TIMEOUT_MS | wait-map PID TIMEOUT_MS\n");
    return 2;
}

/* Modifier aliases used by the harness; everything else is a plain X keysym name. */
static const char *alias(const char *name) {
    if (!strcmp(name, "alt")) return "Alt_L";
    if (!strcmp(name, "ctrl")) return "Control_L";
    if (!strcmp(name, "shift")) return "Shift_L";
    if (!strcmp(name, "super")) return "Super_L";
    return name;
}

static int press_keysym(Display *d, const char *name, int down) {
    KeySym s = XStringToKeysym(alias(name));
    if (s == NoSymbol) return 4;
    KeyCode c = XKeysymToKeycode(d, s);
    if (c == 0) return 4;
    XTestFakeKeyEvent(d, c, down ? True : False, CurrentTime);
    XSync(d, False);
    return 0;
}

/* Recursive search for a viewable window whose _NET_WM_PID equals pid. */
static Window find_pid(Display *d, Window w, Atom pid_atom, long pid, int depth) {
    XWindowAttributes wa;
    if (depth > 16 || !XGetWindowAttributes(d, w, &wa)) return None;
    if (wa.map_state == IsViewable) {
        Atom type; int fmt; unsigned long n, after; unsigned char *data = NULL;
        if (XGetWindowProperty(d, w, pid_atom, 0, 1, False, XA_CARDINAL, &type, &fmt, &n, &after, &data) == Success
            && data && n == 1 && fmt == 32 && (long)*(unsigned long *)data == pid) {
            XFree(data);
            return w;
        }
        if (data) XFree(data);
    }
    Window root_ret, parent_ret, *kids = NULL; unsigned int nk = 0;
    if (!XQueryTree(d, w, &root_ret, &parent_ret, &kids, &nk)) return None;
    Window found = None;
    for (unsigned int i = 0; i < nk && found == None; ++i)
        found = find_pid(d, kids[i], pid_atom, pid, depth + 1);
    if (kids) XFree(kids);
    return found;
}

static int wait_x(long timeout_ms) {
    const char *disp = g_display ? g_display : getenv("DISPLAY");
    if (!disp || disp[0] != ':') return usage();
    long deadline = mono_ms() + timeout_ms;
    int ifd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    if (ifd < 0 || inotify_add_watch(ifd, "/tmp/.X11-unix", IN_CREATE | IN_ATTRIB | IN_MOVED_TO) < 0) {
        /* Socket dir unreadable: fall back to a single attempt, never a loop. */
        Display *t = XOpenDisplay(disp);
        if (t) { XCloseDisplay(t); return 0; }
        return 3;
    }
    for (;;) {
        Display *t = XOpenDisplay(disp);
        if (t) { XCloseDisplay(t); close(ifd); return 0; }
        long left = deadline - mono_ms();
        if (left <= 0) { close(ifd); return 3; }
        /* The socket appearing (or its permissions changing) is the event; re-try the connect on it. */
        fd_set rs; FD_ZERO(&rs); FD_SET(ifd, &rs);
        struct timeval tv = { left / 1000, (left % 1000) * 1000 };
        int r = select(ifd + 1, &rs, NULL, NULL, &tv);
        if (r < 0 && errno != EINTR) { close(ifd); return 3; }
        if (r > 0) {
            char buf[4096];
            while (read(ifd, buf, sizeof buf) > 0) { /* drain */ }
        }
    }
}

static int wait_map(Display *d, long pid, long timeout_ms) {
    int screen = DefaultScreen(d);
    Window root = RootWindow(d, screen);
    Atom pid_atom = XInternAtom(d, "_NET_WM_PID", True);
    if (pid_atom == None) return 3;
    XSelectInput(d, root, SubstructureNotifyMask);
    long deadline = mono_ms() + timeout_ms;
    int xfd = ConnectionNumber(d);
    for (;;) {
        if (find_pid(d, root, pid_atom, pid, 0) != None) return 0;
        /* Events queued before this check are consumed by the re-check at the top of the loop. */
        if (XPending(d) > 0) {
            XEvent e;
            while (XPending(d) > 0) XNextEvent(d, &e);
            continue;
        }
        long left = deadline - mono_ms();
        if (left <= 0) return 3;
        fd_set rs; FD_ZERO(&rs); FD_SET(xfd, &rs);
        struct timeval tv = { left / 1000, (left % 1000) * 1000 };
        int r = select(xfd + 1, &rs, NULL, NULL, &tv);
        if (r == 0) {
            return find_pid(d, root, pid_atom, pid, 0) != None ? 0 : 3;
        }
        if (r < 0 && errno != EINTR) return 3;
    }
}

/* Runs one command starting at argv[*i]; advances *i past its arguments. Returns 0 or an exit code. */
static int run_one(Display *d, int argc, char **argv, int *i) {
    int screen = DefaultScreen(d);
    Window root = RootWindow(d, screen);
#define NEED(k) do { if (*i + (k) >= argc) return usage(); } while (0)
    const char *cmd = argv[*i];
    if (!strcmp(cmd, "move")) {
        NEED(2);
        XTestFakeMotionEvent(d, screen, atoi(argv[*i + 1]), atoi(argv[*i + 2]), CurrentTime);
        XSync(d, False);
        *i += 3;
    } else if (!strcmp(cmd, "pointer")) {
        Window r, c; int rx, ry, wx, wy; unsigned int mask;
        XQueryPointer(d, root, &r, &c, &rx, &ry, &wx, &wy, &mask);
        printf("pointer root=%d,%d\n", rx, ry);
        *i += 1;
    } else if (!strcmp(cmd, "click")) {
        NEED(1);
        unsigned int b = (unsigned int)atoi(argv[*i + 1]);
        XTestFakeButtonEvent(d, b, True, CurrentTime); XSync(d, False);
        usleep(50000);
        XTestFakeButtonEvent(d, b, False, CurrentTime); XSync(d, False);
        *i += 2;
    } else if (!strcmp(cmd, "down") || !strcmp(cmd, "up")) {
        /* Button held across commands: "down 1 ... sleep MS ... up 1" in one process, since XTEST
           state can reset when the injecting client exits. */
        NEED(1);
        XTestFakeButtonEvent(d, (unsigned int)atoi(argv[*i + 1]), !strcmp(cmd, "down"), CurrentTime);
        XSync(d, False);
        *i += 2;
    } else if (!strcmp(cmd, "sleep")) {
        NEED(1);
        usleep((useconds_t)atol(argv[*i + 1]) * 1000);
        *i += 2;
    } else if (!strcmp(cmd, "key")) {
        NEED(2);
        int down;
        if (!strcmp(argv[*i + 1], "down")) down = 1;
        else if (!strcmp(argv[*i + 1], "up")) down = 0;
        else return usage();
        int rc = press_keysym(d, argv[*i + 2], down);
        *i += 3;
        if (rc) return rc;
    } else if (!strcmp(cmd, "focus")) {
        /* focus WINDOW: give the window X input focus, as a window manager does for the user's window.
         * Keys go to the focused window, and the bare Xvfb has no window manager to focus anything. */
        NEED(1);
        XSetInputFocus(d, (Window)strtoul(argv[*i + 1], NULL, 0), RevertToPointerRoot, CurrentTime);
        XSync(d, False);
        *i += 2;
    } else if (!strcmp(cmd, "focus-get")) {
        Window w; int revert;
        XGetInputFocus(d, &w, &revert);
        printf("focus 0x%lx\n", (unsigned long)w);
        *i += 1;
    } else if (!strcmp(cmd, "chord")) {
        NEED(2);
        /* "alt+Tab": the last part is tapped, the others are held around it for HOLD_MS. */
        char spec[256];
        strncpy(spec, argv[*i + 1], sizeof spec - 1); spec[sizeof spec - 1] = '\0';
        char *parts[16]; int np = 0;
        for (char *t = strtok(spec, "+"); t && np < 16; t = strtok(NULL, "+")) parts[np++] = t;
        long hold = atol(argv[*i + 2]);
        *i += 3;
        if (np < 1) return usage();
        int rc = 0;
        for (int k = 0; k < np - 1 && rc == 0; ++k) rc = press_keysym(d, parts[k], 1);
        if (rc == 0) rc = press_keysym(d, parts[np - 1], 1);
        if (rc == 0) rc = press_keysym(d, parts[np - 1], 0);
        if (rc == 0 && hold > 0) usleep((useconds_t)hold * 1000);
        for (int m = np - 2; m >= 0; --m) {
            int r2 = press_keysym(d, parts[m], 0);
            if (rc == 0) rc = r2;
        }
        if (rc) return rc;
    } else if (!strcmp(cmd, "hold-stdin")) {
        /* Keep the injected state (e.g. Alt held) until stdin reaches EOF or a line arrives,
         * or TIMEOUT_MS elapses. Event-driven via select(), no polling. */
        NEED(1);
        long ms = atol(argv[*i + 1]);
        *i += 2;
        fd_set rs; FD_ZERO(&rs); FD_SET(0, &rs);
        struct timeval tv = { ms / 1000, (ms % 1000) * 1000 };
        if (select(1, &rs, NULL, NULL, &tv) > 0) {
            char buf[64];
            ssize_t got = read(0, buf, sizeof buf);
            (void)got;
        }
    } else {
        return usage();
    }
#undef NEED
    return 0;
}

/* wait-prop NAME TIMEOUT_MS: block until root property NAME holds a non-zero WINDOW value.
 * Interns NAME with create=True so the event stream exists even before the WM first sets it
 * (xprop -spy resolves the atom with only_if_exists and misses the property in that race). */
static int wait_prop(Display *d, const char *name, long timeout_ms) {
    int screen = DefaultScreen(d);
    Window root = RootWindow(d, screen);
    Atom prop = XInternAtom(d, name, False);
    Atom want = XInternAtom(d, "WINDOW", False);
    XSelectInput(d, root, PropertyChangeMask);
    long deadline = mono_ms() + timeout_ms;
    int xfd = ConnectionNumber(d);
    for (;;) {
        Atom type = None; int fmt = 0; unsigned long n = 0, after = 0; unsigned char *data = NULL;
        if (XGetWindowProperty(d, root, prop, 0, 1, False, want, &type, &fmt, &n, &after, &data) == Success) {
            int ok = (type == want && n >= 1 && data && *(Window *)data != None);
            if (data) XFree(data);
            if (ok) return 0;
        }
        while (XPending(d) > 0) { XEvent e; XNextEvent(d, &e); }
        long left = deadline - mono_ms();
        if (left <= 0) return 3;
        fd_set rs; FD_ZERO(&rs); FD_SET(xfd, &rs);
        struct timeval tv = { left / 1000, (left % 1000) * 1000 };
        int r = select(xfd + 1, &rs, NULL, NULL, &tv);
        if (r < 0 && errno != EINTR) return 3;
    }
}

int main(int argc, char **argv) {
    int i = 1;
    if (argc >= 3 && !strcmp(argv[1], "--display")) { g_display = argv[2]; i = 3; }
    if (argc - i < 1) return usage();

    /* wait-x and wait-map own their connections and are single-command invocations. */
    if (!strcmp(argv[i], "wait-x") && argc - i == 2) return wait_x(atol(argv[i + 1]));

    Display *d = XOpenDisplay(g_display);
    if (!d) { fprintf(stderr, "xinject: cannot connect to %s\n", g_display ? g_display : "$DISPLAY"); return 6; }
    if (!strcmp(argv[i], "wait-map") && argc - i == 3) {
        int rc = wait_map(d, atol(argv[i + 1]), atol(argv[i + 2]));
        XCloseDisplay(d);
        return rc;
    }
    if (!strcmp(argv[i], "wait-prop") && argc - i == 3) {
        int rc = wait_prop(d, argv[i + 1], atol(argv[i + 2]));
        XCloseDisplay(d);
        return rc;
    }
    int eb, er, ma, mi;
    if (!XTestQueryExtension(d, &eb, &er, &ma, &mi)) {
        fprintf(stderr, "xinject: XTEST extension unavailable\n");
        XCloseDisplay(d);
        return 5;
    }
    /* A sequence runs on ONE connection: XTest releases held keys and may reset the pointer when
     * the client that injected them disconnects, so "key down" and "key up" (or move then click)
     * must be in the same invocation. */
    int rc = 0;
    while (i < argc && rc == 0) rc = run_one(d, argc, argv, &i);
    XSync(d, False);
    XCloseDisplay(d);
    return rc;
}
