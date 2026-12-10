/* Shared helpers for the fullscreen grid fixtures: deterministic drawing, JSON-lines logging, WxH parsing.
 * No allocation in the hot path except the caller's pixel buffer. Pixels are XRGB8888 (little-endian uint32). */
#ifndef FSGRID_COMMON_H
#define FSGRID_COMMON_H

#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static FILE *fsgrid_fp = NULL;
static double fsgrid_t0_ms = 0.0;

static inline double fsgrid_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}

/* One JSON object per line: {"t_ms":..,"ev":"<ev>",<fields>}. `fields` is a printf tail that starts with ','
 * or is empty. Flushed per line so the runner can read it while the client is still alive. */
static void fsgrid_event(const char *ev, const char *fields_fmt, ...) {
    if (!fsgrid_fp) return;
    fprintf(fsgrid_fp, "{\"t_ms\":%.3f,\"ev\":\"%s\"", fsgrid_now_ms() - fsgrid_t0_ms, ev);
    if (fields_fmt && *fields_fmt) {
        va_list ap;
        va_start(ap, fields_fmt);
        vfprintf(fsgrid_fp, fields_fmt, ap);
        va_end(ap);
    }
    fputs("}\n", fsgrid_fp);
    fflush(fsgrid_fp);
}

static int fsgrid_open_log(const char *path) {
    fsgrid_fp = (path && *path) ? fopen(path, "w") : stderr;
    fsgrid_t0_ms = fsgrid_now_ms();
    return fsgrid_fp ? 0 : -1;
}

static int fsgrid_parse_size(const char *s, int *w, int *h) {
    int a = 0, b = 0;
    char tail = 0;
    if (!s || sscanf(s, "%dx%d%c", &a, &b, &tail) != 2 || a <= 0 || b <= 0) return -1;
    *w = a;
    *h = b;
    return 0;
}

/* Background colour from a mode name: djb2 hash mapped into a dark range so the label stays readable. */
static uint32_t fsgrid_mode_bg(const char *mode) {
    uint32_t h = 5381;
    for (const char *p = mode ? mode : ""; *p; ++p) h = h * 33u + (unsigned char)*p;
    uint32_t r = 0x20 + (h & 0x3f);
    uint32_t g = 0x20 + ((h >> 6) & 0x3f);
    uint32_t b = 0x20 + ((h >> 12) & 0x3f);
    return (r << 16) | (g << 8) | b;
}

static uint32_t fsgrid_tint(uint32_t c, uint32_t add) {
    uint32_t out = 0;
    for (int s = 0; s < 24; s += 8) {
        uint32_t v = ((c >> s) & 0xff) + ((add >> s) & 0xff);
        out |= (v > 0xff ? 0xff : v) << s;
    }
    return out;
}

static void fsgrid_fill(uint32_t *px, int stride, int bw, int bh, int x, int y, int w, int h, uint32_t c) {
    if (x < 0) { w += x; x = 0; }
    if (y < 0) { h += y; y = 0; }
    if (x + w > bw) w = bw - x;
    if (y + h > bh) h = bh - y;
    for (int j = 0; j < h; ++j) {
        uint32_t *row = px + (size_t)(y + j) * stride + x;
        for (int i = 0; i < w; ++i) row[i] = c;
    }
}

/* 3x5 bitmap font: digits 0-9 and 'x'. Each row is 3 bits, MSB = left column. */
static const uint8_t fsgrid_glyph[11][5] = {
    {7, 5, 5, 5, 7}, {2, 6, 2, 2, 7}, {7, 1, 7, 4, 7}, {7, 1, 7, 1, 7}, {5, 5, 7, 1, 1},
    {7, 4, 7, 1, 7}, {7, 4, 7, 5, 7}, {7, 1, 1, 1, 1}, {7, 5, 7, 5, 7}, {7, 5, 7, 1, 7},
    {0, 5, 2, 5, 0},
};

static void fsgrid_text(uint32_t *px, int stride, int bw, int bh, int x, int y, int scale,
                        const char *s, uint32_t fg) {
    for (const char *p = s; *p; ++p) {
        int gi = (*p >= '0' && *p <= '9') ? (*p - '0') : (*p == 'x' ? 10 : -1);
        if (gi >= 0) {
            for (int row = 0; row < 5; ++row)
                for (int col = 0; col < 3; ++col)
                    if (fsgrid_glyph[gi][row] & (4 >> col))
                        fsgrid_fill(px, stride, bw, bh, x + col * scale, y + row * scale, scale, scale, fg);
        }
        x += 4 * scale;
    }
}

/* Deterministic grid frame for a buffer of bw x bh pixels. The logical size (lw x lh) is printed, so a
 * screenshot shows which size the client believes it has. Layout is fixed: every number is a pure function of
 * the arguments, so two runs with the same size and mode produce identical pixels. */
static void fsgrid_draw(uint32_t *px, int stride, int bw, int bh, int lw, int lh, const char *mode) {
    uint32_t bg = fsgrid_mode_bg(mode);
    uint32_t line = fsgrid_tint(bg, 0x40404040u & 0x00ffffffu);
    fsgrid_fill(px, stride, bw, bh, 0, 0, bw, bh, bg);
    for (int x = 0; x < bw; x += 64) fsgrid_fill(px, stride, bw, bh, x, 0, 1, bh, line);
    for (int y = 0; y < bh; y += 64) fsgrid_fill(px, stride, bw, bh, 0, y, bw, 1, line);
    /* Crosshair through the centre, 2 px thick. */
    fsgrid_fill(px, stride, bw, bh, bw / 2 - 1, 0, 2, bh, 0xff2020u);
    fsgrid_fill(px, stride, bw, bh, 0, bh / 2 - 1, bw, 2, 0xff2020u);
    /* Corner markers, 32 px squares, one colour per corner: TL red, TR green, BL blue, BR yellow. */
    fsgrid_fill(px, stride, bw, bh, 0, 0, 32, 32, 0xff0000u);
    fsgrid_fill(px, stride, bw, bh, bw - 32, 0, 32, 32, 0x00ff00u);
    fsgrid_fill(px, stride, bw, bh, 0, bh - 32, 32, 32, 0x0000ffu);
    fsgrid_fill(px, stride, bw, bh, bw - 32, bh - 32, 32, 32, 0xffff00u);
    /* Size label: black box with white "WxH" digits, centred near the top. */
    char label[32];
    snprintf(label, sizeof label, "%dx%d", lw, lh);
    int lbw = (int)strlen(label) * 24 + 16;
    int lbx = bw / 2 - lbw / 2;
    fsgrid_fill(px, stride, bw, bh, lbx, 48, lbw, 40, 0x000000u);
    fsgrid_text(px, stride, bw, bh, lbx + 8, 56, 5, label, 0xffffffu);
    /* Colour strip along the bottom edge: the mode colour, so the mode is visible in a capture. */
    fsgrid_fill(px, stride, bw, bh, 0, bh - 12, bw, 12, bg ^ 0x00808080u);
}

#endif
