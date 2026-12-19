/* V41 fixture: minimal GTK3 window with a client-side headerbar (gtk_window_set_titlebar), which makes GTK publish
   _GTK_FRAME_EXTENTS. Build: cc -o out scripts/v41-gtk3-csd-fixture.c $(pkg-config --cflags --libs gtk+-3.0)
   Prints window state changes so a run log shows whether the double-click produced a maximize. */
#include <gtk/gtk.h>

static gboolean on_state(GtkWidget *w, GdkEventWindowState *e, gpointer d) {
    (void)w; (void)d;
    g_print("window-state changed=0x%x new=0x%x maximized=%d\n", e->changed_mask, e->new_window_state,
            !!(e->new_window_state & GDK_WINDOW_STATE_MAXIMIZED));
    return FALSE;
}
static gboolean on_configure(GtkWidget *w, GdkEventConfigure *e, gpointer d) {
    (void)w; (void)d;
    g_print("configure x=%d y=%d w=%d h=%d\n", e->x, e->y, e->width, e->height);
    return FALSE;
}
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(win), "V41-GTK3-CSD");
    gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
    g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    g_signal_connect(win, "window-state-event", G_CALLBACK(on_state), NULL);
    g_signal_connect(win, "configure-event", G_CALLBACK(on_configure), NULL);
    GtkWidget *bar = gtk_header_bar_new();
    gtk_header_bar_set_show_close_button(GTK_HEADER_BAR(bar), TRUE);
    gtk_header_bar_set_title(GTK_HEADER_BAR(bar), "V41 GTK3 CSD headerbar");
    gtk_window_set_titlebar(GTK_WINDOW(win), bar);
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
    gtk_container_add(GTK_CONTAINER(win), box);
    gtk_box_pack_start(GTK_BOX(box), gtk_entry_new(), FALSE, FALSE, 8);
    gtk_box_pack_start(GTK_BOX(box), gtk_button_new_with_label("client button"), FALSE, FALSE, 8);
    gtk_widget_show_all(win);
    gtk_main();
    return 0;
}
