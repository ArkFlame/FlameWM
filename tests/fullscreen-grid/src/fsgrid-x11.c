/* fsgrid-x11: deterministic coordinate-grid client for native X11 and XWayland.
 *
 * Modes (--mode):
 *   windowed          normal 800x600 window (override with --size WxH)
 *   ewmh-fs-premap    _NET_WM_STATE_FULLSCREEN set before the first map
 *   ewmh-fs-late      mapped windowed, then _NET_WM_STATE add fullscreen sent to the root
 *   or-WxH            override-redirect window at 0,0 (e.g. or-800x600, or-1024x768, or-1280x720)
 *   borderless        intentional small borderless window (Motif hints, 640x360 at 100,100); never forced full
 * Options: --log PATH (JSON lines, stderr if absent), --size WxH, --randr (log XRandR outputs/modes),
 *          --raw (XI2 raw motion deltas, separate from absolute motion).
 * Exits on Escape or q, or on WM_DELETE_WINDOW. Draws the grid at the current window size.
 */
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XInput2.h>
#include <X11/extensions/Xrandr.h>
#include <X11/keysym.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "fsgrid_common.h"

static const char *g_mode = "windowed";
static int g_ovr = 0, g_borderless = 0, g_premap_fs = 0, g_late_fs = 0;
static int g_randr = 0, g_raw = 0;
static int g_xi_opcode = -1;

/* Ready line with the placed root origin of the client window, so the injector can aim at the window
 * the WM actually placed (not the host window of a nested compositor). root_x/root_y are in the root
 * of this client's display. */
static void emit_ready(Display *dpy, Window win, Window root, int w, int h, const char *mode) {
    int rx = 0, ry = 0;
    Window child = 0;
    XTranslateCoordinates(dpy, win, root, 0, 0, &rx, &ry, &child);
    fsgrid_event("ready", ",\"xid\":%lu,\"w\":%d,\"h\":%d,\"root_x\":%d,\"root_y\":%d,\"mode\":\"%s\"",
                 (unsigned long)win, w, h, rx, ry, mode);
}

static void log_randr(Display *dpy, Window root) {
    int ev = 0, err = 0, maj = 0, min = 0;
    if (!XRRQueryExtension(dpy, &ev, &err)) {
        fsgrid_event("randr", ",\"present\":false");
        return;
    }
    XRRQueryVersion(dpy, &maj, &min);
    fsgrid_event("randr", ",\"present\":true,\"version\":\"%d.%d\"", maj, min);
    XRRScreenResources *res = XRRGetScreenResourcesCurrent(dpy, root);
    if (!res) return;
    int nmodes = 0;
    for (int i = 0; i < res->noutput; ++i) {
        XRROutputInfo *oi = XRRGetOutputInfo(dpy, res, res->outputs[i]);
        if (!oi) continue;
        int cx = 0, cy = 0, cw = 0, ch = 0;
        RRMode cur = 0;
        if (oi->crtc) {
            XRRCrtcInfo *ci = XRRGetCrtcInfo(dpy, res, oi->crtc);
            if (ci) {
                cx = ci->x; cy = ci->y; cw = (int)ci->width; ch = (int)ci->height; cur = ci->mode;
                XRRFreeCrtcInfo(ci);
            }
        }
        fsgrid_event("randr_output",
                     ",\"name\":\"%.*s\",\"connected\":%s,\"crtc\":{\"x\":%d,\"y\":%d,\"w\":%d,\"h\":%d},"
                     "\"current_mode\":%lu,\"modes_listed\":%d",
                     oi->nameLen, oi->name, oi->connection == RR_Connected ? "true" : "false",
                     cx, cy, cw, ch, (unsigned long)cur, oi->nmode);
        XRRFreeOutputInfo(oi);
    }
    for (int i = 0; i < res->nmode && nmodes < 32; ++i, ++nmodes) {
        XRRModeInfo *m = &res->modes[i];
        fsgrid_event("randr_mode", ",\"id\":%lu,\"w\":%u,\"h\":%u", (unsigned long)m->id, m->width, m->height);
    }
    XRRFreeScreenResources(res);
}

static void draw_frame(Display *dpy, Window win, GC gc, XImage **img, uint32_t **buf, int *cap_w, int *cap_h,
                       int w, int h) {
    if (w <= 0 || h <= 0) return;
    if (!*img || *cap_w != w || *cap_h != h) {
        if (*img) XDestroyImage(*img); /* also frees its data buffer, which is *buf */
        *buf = malloc((size_t)w * h * 4);
        if (!*buf) { fsgrid_event("error", ",\"what\":\"malloc\""); exit(1); }
        *img = XCreateImage(dpy, DefaultVisual(dpy, DefaultScreen(dpy)), (unsigned)DefaultDepth(dpy, DefaultScreen(dpy)),
                            ZPixmap, 0, (char *)*buf, (unsigned)w, (unsigned)h, 32, w * 4);
        *cap_w = w;
        *cap_h = h;
    }
    fsgrid_draw(*buf, w, w, h, w, h, g_mode);
    XPutImage(dpy, win, gc, *img, 0, 0, 0, 0, (unsigned)w, (unsigned)h);
}

static void set_string_prop(Display *dpy, Window win, const char *name, const char *type, const char *value) {
    Atom p = XInternAtom(dpy, name, False), t = XInternAtom(dpy, type, False);
    XChangeProperty(dpy, win, p, t, 8, PropModeReplace, (const unsigned char *)value, (int)strlen(value));
}

int main(int argc, char **argv) {
    const char *log_path = NULL;
    int w = 800, h = 600, x = 100, y = 100;
    int size_set = 0;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--mode") && i + 1 < argc) g_mode = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) log_path = argv[++i];
        else if (!strcmp(argv[i], "--size") && i + 1 < argc) {
            if (fsgrid_parse_size(argv[++i], &w, &h)) { fprintf(stderr, "bad --size\n"); return 2; }
            size_set = 1;
        } else if (!strcmp(argv[i], "--randr")) g_randr = 1;
        else if (!strcmp(argv[i], "--raw")) g_raw = 1;
        else { fprintf(stderr, "usage: fsgrid-x11 --mode M [--log P] [--size WxH] [--randr] [--raw]\n"); return 2; }
    }
    if (!strncmp(g_mode, "or-", 3)) {
        if (fsgrid_parse_size(g_mode + 3, &w, &h)) { fprintf(stderr, "bad or-WxH mode\n"); return 2; }
        g_ovr = 1; x = 0; y = 0;
    } else if (!strcmp(g_mode, "borderless")) {
        g_borderless = 1; w = 640; h = 360;
    } else if (!strcmp(g_mode, "ewmh-fs-premap")) g_premap_fs = 1;
    else if (!strcmp(g_mode, "ewmh-fs-late")) g_late_fs = 1;
    else if (strcmp(g_mode, "windowed")) { fprintf(stderr, "unknown mode %s\n", g_mode); return 2; }
    (void)size_set;

    if (fsgrid_open_log(log_path)) { fprintf(stderr, "cannot open log\n"); return 2; }
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) { fsgrid_event("error", ",\"what\":\"XOpenDisplay\""); return 1; }
    int screen = DefaultScreen(dpy);
    Window root = RootWindow(dpy, screen);
    fsgrid_event("start", ",\"backend\":\"x11\",\"mode\":\"%s\",\"pid\":%d,\"display\":\"%s\","
                 "\"root_w\":%d,\"root_h\":%d,\"req\":{\"w\":%d,\"h\":%d,\"x\":%d,\"y\":%d},"
                 "\"override_redirect\":%s,\"borderless\":%s",
                 g_mode, (int)getpid(), DisplayString(dpy), DisplayWidth(dpy, screen), DisplayHeight(dpy, screen),
                 w, h, x, y, g_ovr ? "true" : "false", g_borderless ? "true" : "false");
    if (g_randr) log_randr(dpy, root);

    Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
    Atom net_wm_state = XInternAtom(dpy, "_NET_WM_STATE", False);
    Atom net_wm_state_fs = XInternAtom(dpy, "_NET_WM_STATE_FULLSCREEN", False);
    Atom motif = XInternAtom(dpy, "_MOTIF_WM_HINTS", False);

    XSetWindowAttributes sa;
    memset(&sa, 0, sizeof sa);
    sa.background_pixel = 0;
    sa.override_redirect = g_ovr ? True : False;
    sa.event_mask = ExposureMask | StructureNotifyMask | KeyPressMask | ButtonPressMask | ButtonReleaseMask |
                    PointerMotionMask | EnterWindowMask | LeaveWindowMask | FocusChangeMask;
    Window win = XCreateWindow(dpy, root, x, y, (unsigned)w, (unsigned)h, 0, CopyFromParent, InputOutput,
                               CopyFromParent, CWBackPixel | CWOverrideRedirect | CWEventMask, &sa);
    char title[96];
    snprintf(title, sizeof title, "FSGRID x11 %s", g_mode);
    XStoreName(dpy, win, title);
    set_string_prop(dpy, win, "_NET_WM_NAME", "UTF8_STRING", title);
    /* EWMH _NET_WM_PID: real game clients publish it; scripts/xinject wait-map matches on it. */
    long client_pid = (long)getpid();
    XChangeProperty(dpy, win, XInternAtom(dpy, "_NET_WM_PID", False), XA_CARDINAL, 32,
                    PropModeReplace, (unsigned char *)&client_pid, 1);
    XClassHint ch = {(char *)"fsgrid", (char *)"fsgrid"};
    XSetClassHint(dpy, win, &ch);
    XSetWMProtocols(dpy, win, &wm_delete, 1);
    if (g_borderless) {
        /* Motif hints: flags=MWM_HINTS_DECORATIONS, decorations=0. A WM must leave this window undecorated. */
        long hints[5] = {2, 0, 0, 0, 0};
        XChangeProperty(dpy, win, motif, motif, 32, PropModeReplace, (unsigned char *)hints, 5);
    }
    if (g_premap_fs) {
        XChangeProperty(dpy, win, net_wm_state, XA_ATOM, 32, PropModeReplace, (unsigned char *)&net_wm_state_fs, 1);
        fsgrid_event("premap_state", ",\"net_wm_state\":[\"_NET_WM_STATE_FULLSCREEN\"]");
    }
    XMapWindow(dpy, win);
    XFlush(dpy);

    if (g_raw) {
        int ev = 0, err = 0;
        if (!XQueryExtension(dpy, "XInputExtension", &g_xi_opcode, &ev, &err)) {
            fsgrid_event("error", ",\"what\":\"no XInputExtension\"");
        } else {
            int maj = 2, min = 2;
            XIQueryVersion(dpy, &maj, &min);
            unsigned char mask_bits[XIMaskLen(XI_RawMotion)];
            memset(mask_bits, 0, sizeof mask_bits);
            XISetMask(mask_bits, XI_RawMotion);
            XIEventMask em = {XIAllMasterDevices, sizeof mask_bits, mask_bits};
            XISelectEvents(dpy, root, &em, 1);
            fsgrid_event("raw_enabled", ",\"xi_version\":\"%d.%d\"", maj, min);
        }
    }

    Atom net_request_sent = 0;
    GC gc = XCreateGC(dpy, win, 0, NULL);
    XImage *img = NULL;
    uint32_t *buf = NULL;
    int cap_w = 0, cap_h = 0;
    /* Without a WM no ConfigureNotify arrives on map, so the requested size is the starting size. */
    int cur_w = w, cur_h = h, cur_x = x, cur_y = y;
    int ready_logged_w = -1, ready_logged_h = -1;
    int running = 1;
    (void)net_request_sent;

    while (running) {
        XEvent e;
        XNextEvent(dpy, &e);
        switch (e.type) {
        case MapNotify:
            fsgrid_event("map", ",\"xid\":%lu", (unsigned long)win);
            if (g_late_fs) {
                /* EWMH client message: _NET_WM_STATE_ADD (1), fullscreen atom, no second property, source=app (1). */
                XEvent cm;
                memset(&cm, 0, sizeof cm);
                cm.xclient.type = ClientMessage;
                cm.xclient.window = win;
                cm.xclient.message_type = net_wm_state;
                cm.xclient.format = 32;
                cm.xclient.data.l[0] = 1;
                cm.xclient.data.l[1] = (long)net_wm_state_fs;
                cm.xclient.data.l[2] = 0;
                cm.xclient.data.l[3] = 1;
                XSendEvent(dpy, root, False, SubstructureRedirectMask | SubstructureNotifyMask, &cm);
                XFlush(dpy);
                fsgrid_event("fs_request", ",\"via\":\"_NET_WM_STATE client message\"");
                g_late_fs = 0; /* one request only */
            }
            break;
        case ConfigureNotify:
            if (e.xconfigure.window != win) break;
            cur_x = e.xconfigure.x; cur_y = e.xconfigure.y;
            if (e.xconfigure.width != cur_w || e.xconfigure.height != cur_h) {
                cur_w = e.xconfigure.width; cur_h = e.xconfigure.height;
                fsgrid_event("configure", ",\"x\":%d,\"y\":%d,\"w\":%d,\"h\":%d", cur_x, cur_y, cur_w, cur_h);
                draw_frame(dpy, win, gc, &img, &buf, &cap_w, &cap_h, cur_w, cur_h);
                if (cur_w != ready_logged_w || cur_h != ready_logged_h) {
                    ready_logged_w = cur_w; ready_logged_h = cur_h;
                    emit_ready(dpy, win, root, cur_w, cur_h, g_mode);
                }
            }
            break;
        case Expose:
            if (e.xexpose.count == 0 && cur_w > 0) {
                draw_frame(dpy, win, gc, &img, &buf, &cap_w, &cap_h, cur_w, cur_h);
                if (cur_w != ready_logged_w || cur_h != ready_logged_h) {
                    ready_logged_w = cur_w; ready_logged_h = cur_h;
                    emit_ready(dpy, win, root, cur_w, cur_h, g_mode);
                }
            }
            break;
        case ButtonPress:
        case ButtonRelease:
            fsgrid_event(e.type == ButtonPress ? "press" : "release",
                         ",\"button\":%u,\"x\":%d,\"y\":%d,\"root_x\":%d,\"root_y\":%d,\"state\":%u",
                         e.xbutton.button, e.xbutton.x, e.xbutton.y, e.xbutton.x_root, e.xbutton.y_root,
                         e.xbutton.state);
            break;
        case FocusIn:
            fsgrid_event("focus_in", ",\"detail\":%d,\"mode\":%d", e.xfocus.detail, e.xfocus.mode);
            break;
        case FocusOut:
            fsgrid_event("focus_out", ",\"detail\":%d,\"mode\":%d", e.xfocus.detail, e.xfocus.mode);
            break;
        case MotionNotify:
            fsgrid_event("motion",",\"x\":%d,\"y\":%d,\"root_x\":%d,\"root_y\":%d",
                         e.xmotion.x, e.xmotion.y, e.xmotion.x_root, e.xmotion.y_root);
            break;
        case KeyPress: {
            KeySym k = XLookupKeysym(&e.xkey, 0);
            if (k == XK_Escape || k == XK_q) {
                fsgrid_event("exit", ",\"reason\":\"key\",\"keysym\":\"%s\"", k == XK_Escape ? "Escape" : "q");
                running = 0;
            }
            break;
        }
        case ClientMessage:
            if ((Atom)e.xclient.data.l[0] == wm_delete) {
                fsgrid_event("exit", ",\"reason\":\"wm_delete\"");
                running = 0;
            }
            break;
        case GenericEvent:
            if (g_xi_opcode >= 0 && e.xcookie.extension == g_xi_opcode &&
                XGetEventData(dpy, &e.xcookie)) {
                if (e.xcookie.evtype == XI_RawMotion) {
                    XIRawEvent *re = (XIRawEvent *)e.xcookie.data;
                    double dx = 0.0, dy = 0.0;
                    int idx = 0;
                    for (int bit = 0; bit < 2; ++bit) {
                        if (XIMaskIsSet(re->valuators.mask, bit)) {
                            double v = re->raw_values[idx++];
                            if (bit == 0) dx = v; else dy = v;
                        }
                    }
                    fsgrid_event("raw_motion", ",\"dx\":%.3f,\"dy\":%.3f", dx, dy);
                }
                XFreeEventData(dpy, &e.xcookie);
            }
            break;
        default:
            break;
        }
    }
    fsgrid_event("shutdown", ",\"last_w\":%d,\"last_h\":%d", cur_w, cur_h);
    if (img) XDestroyImage(img);
    XFreeGC(dpy, gc);
    XDestroyWindow(dpy, win);
    XCloseDisplay(dpy);
    if (fsgrid_fp && fsgrid_fp != stderr) fclose(fsgrid_fp);
    return 0;
}
