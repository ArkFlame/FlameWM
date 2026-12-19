/* V41: owns _NET_WM_CM_S<screen> on $DISPLAY so GTK treats the screen as composited and publishes
   _GTK_FRAME_EXTENTS for client-side-decorated windows (the real session gets this from flamewm-render-x11).
   Build: cc -o out scripts/v41-fake-cm.c -lX11. Runs until killed. Never composites anything. */
#include <X11/Xlib.h>
#include <stdio.h>
#include <unistd.h>
int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) { fprintf(stderr, "no display\n"); return 1; }
    int s = DefaultScreen(d);
    char name[32];
    snprintf(name, sizeof name, "_NET_WM_CM_S%d", s);
    Window w = XCreateSimpleWindow(d, RootWindow(d, s), -10, -10, 1, 1, 0, 0, 0);
    XSetSelectionOwner(d, XInternAtom(d, name, False), w, CurrentTime);
    XSync(d, False);
    fprintf(stderr, "owning %s\n", name);
    for (;;) pause();
}
