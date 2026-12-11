#define _GNU_SOURCE
#include "lens.h"
#include "lens_logic.h"

#include <cairo/cairo.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <math.h>
#include <pango/pangocairo.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include "cursor-shape-v1.h"
#include "ext-background-effect-v1.h"
#include "wlr-layer-shell-unstable-v1.h"
#include "wlr-screencopy-unstable-v1.h"
#include "xdg-output-unstable-v1.h"

/* Geometry of the floating glass lens window. */
#define LENS_W 560
#define LENS_H 432
#define LENS_PAD 12
#define LENS_HEAD_H 34
#define LENS_FOOT_H 26
#define LENS_GAP 8
#define LENS_VIEW_W (LENS_W - LENS_PAD * 2) /* 536 */
#define LENS_VIEW_H (LENS_H - LENS_PAD * 2 - LENS_HEAD_H - LENS_FOOT_H - LENS_GAP * 2) /* 332 */
#define LENS_EDGE_MARGIN 20
#define LENS_TOP_SAFE 54
#define LENS_IDLE_MS 33
#define LENS_ZOOM_MIN 1.0
#define LENS_ZOOM_MAX 12.0
#define LENS_ZOOM_STEP 1.25
#define LENS_ZOOM_ANIM_MS 130.0
#define LENS_DODGE_ANIM_MS 140.0

typedef struct {
  double r, g, b;
} RGB;

typedef struct {
  RGB bg, fg, fg_dim, card, accent, accent_fg, amber, border, highlight;
  double shell_alpha;
  int dark;
} LensPalette;

typedef struct {
  struct wl_output *out;
  struct zxdg_output_v1 *xdg_out;
  uint32_t wl_name;
  char name[64];
  int x, y, w, h;
  int scale;
  int has_xdg;
} OutputInfo;

typedef struct {
  struct wl_buffer *wl_buf;
  void *data;
  size_t size;
  int width;
  int height;
  int stride;
  int busy;
} ShmBuf;

typedef struct {
  struct wl_display *dpy;
  struct wl_compositor *comp;
  struct wl_shm *shm;
  struct wl_seat *seat;
  struct wl_pointer *ptr;
  struct wl_keyboard *kbd;
  struct zwlr_layer_shell_v1 *ls;
  struct zwlr_screencopy_manager_v1 *sc_mgr;
  struct zxdg_output_manager_v1 *xdg_out_mgr;
  struct wp_cursor_shape_manager_v1 *cursor_mgr;
  struct wp_cursor_shape_device_v1 *cursor_dev;
  struct ext_background_effect_manager_v1 *bg_effect_mgr;
  struct ext_background_effect_surface_v1 *lens_bg_effect;

  struct xkb_context *xkb_ctx;
  struct xkb_keymap *xkb_keymap;
  struct xkb_state *xkb_state;

  OutputInfo outputs[16];
  int num_outputs;
  int active_out;

  /* Input overlay surface */
  struct wl_surface *trk_surf;
  struct zwlr_layer_surface_v1 *trk_lsurf;
  ShmBuf trk_buf;
  int trk_w, trk_h;
  int trk_configured;

  /* Floating lens surface */
  struct wl_surface *lens_surf;
  struct zwlr_layer_surface_v1 *lens_lsurf;
  ShmBuf lens_bufs[3];
  int lens_configured;
  int lens_mapped;

  /* Screencopy state */
  struct zwlr_screencopy_frame_v1 *sc_frame;
  ShmBuf cap_buf;
  uint32_t cap_fmt;
  int cap_w, cap_h, cap_stride;
  int cap_y_invert;
  int cap_buffer_done;
  int cap_in_flight;
  uint64_t cap_started_ms;
  LensRect cap_vp;
  int cap_dirty;
  uint64_t last_cap_ms;

  cairo_surface_t *frame_surf;
  LensRect frame_vp;
  int has_frame;

  /* Lens & interaction state */
  int follow;
  int mode; /* LENS_MODE_DODGE | LENS_MODE_FOLLOW */
  int force_grid;
  int copy_rgb;
  double cx, cy;
  double ptr_x, ptr_y;
  int has_pointer;
  double zoom;
  double zoom_from, zoom_to;
  uint64_t zoom_anim_start;
  int zoom_animating;

  double scroll_accum;
  int cur_slot;
  double cur_lx, cur_ly;
  double anim_from_x, anim_from_y, anim_to_x, anim_to_y;
  uint64_t pos_anim_start;
  int pos_animating;

  uint8_t sample_r, sample_g, sample_b;
  int has_sample;
  int need_redraw;

  /* Key repeat */
  int rep_rate;
  int rep_delay;
  xkb_keysym_t rep_sym;
  uint32_t rep_mods;
  uint64_t rep_next_ms;

  /* Lease / exit */
  char hb_path[512];
  char pid_path[512];
  char want_output[64];
  uint64_t start_ms;
  uint64_t last_state_emit_ms;
  int want_exit;

  LensPalette pal;
} LensApp;

static volatile sig_atomic_t g_sig_exit = 0;

static void on_sig(int sig) {
  (void)sig;
  g_sig_exit = 1;
}

static uint64_t now_ms(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000ULL);
}

/* ---------- Noctalia palette loading ---------- */
static RGB rgb_hex(uint32_t v) {
  return (RGB){((v >> 16) & 0xff) / 255.0, ((v >> 8) & 0xff) / 255.0, (v & 0xff) / 255.0};
}

static RGB rgb_mix(RGB a, RGB b, double t) {
  return (RGB){a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t};
}

static double rgb_lum(RGB c) {
  return 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
}

static int parse_hex_color(const char *s, RGB *out) {
  if (!s || s[0] != '#') return 0;
  size_t len = strlen(s);
  while (len > 0 && (s[len - 1] == ';' || s[len - 1] == '\r' || s[len - 1] == '\n' || s[len - 1] == ' '))
    len--;
  if (len != 7 && len != 9) return 0;
  char buf[7];
  memcpy(buf, s + 1, 6);
  buf[6] = '\0';
  char *end = NULL;
  unsigned long val = strtoul(buf, &end, 16);
  if (!end || *end != '\0') return 0;
  *out = rgb_hex((uint32_t)val);
  return 1;
}

static void load_palette(LensPalette *p) {
  RGB bg = rgb_hex(0x101417);
  RGB fg = rgb_hex(0xdfe3e7);
  RGB card = rgb_hex(0x1c2024);
  RGB accent = rgb_hex(0x93cdf6);
  RGB accent_fg = rgb_hex(0x00344c);

  const char *home = getenv("HOME");
  if (home && *home) {
    const char *rels[2] = {"/.config/gtk-4.0/noctalia.css", "/.config/gtk-3.0/noctalia.css"};
    for (int i = 0; i < 2; i++) {
      char path[512];
      snprintf(path, sizeof path, "%s%s", home, rels[i]);
      FILE *fp = fopen(path, "r");
      if (!fp) continue;
      char line[512];
      while (fgets(line, sizeof line, fp)) {
        char name[64], val[64];
        if (sscanf(line, " @define-color %63s %63s", name, val) == 2) {
          RGB c;
          if (!parse_hex_color(val, &c)) continue;
          if (!strcmp(name, "window_bg_color")) bg = c;
          else if (!strcmp(name, "window_fg_color")) fg = c;
          else if (!strcmp(name, "card_bg_color")) card = c;
          else if (!strcmp(name, "accent_bg_color")) accent = c;
          else if (!strcmp(name, "accent_fg_color")) accent_fg = c;
        }
      }
      fclose(fp);
      break;
    }
  }

  int dark = rgb_lum(bg) < 0.35;
  p->dark = dark;
  p->bg = dark ? rgb_mix(bg, fg, 0.08) : rgb_mix(bg, (RGB){1, 1, 1}, 0.15);
  p->fg = fg;
  p->fg_dim = rgb_mix(fg, bg, 0.36);
  p->card = card;
  p->accent = accent;
  p->accent_fg = accent_fg;
  p->amber = dark ? rgb_hex(0xe3b341) : rgb_hex(0x9a6a00);
  p->border = dark ? rgb_mix(bg, fg, 0.20) : rgb_mix(bg, (RGB){0, 0, 0}, 0.16);
  p->highlight = dark ? (RGB){1, 1, 1} : (RGB){1, 1, 1};
  p->shell_alpha = dark ? 0.78 : 0.88;
}

/* ---------- SHM helpers ---------- */
static void destroy_shm_buf(ShmBuf *b) {
  if (b->wl_buf) { wl_buffer_destroy(b->wl_buf); b->wl_buf = NULL; }
  if (b->data && b->data != MAP_FAILED) { munmap(b->data, b->size); b->data = NULL; }
  b->size = 0;
  b->width = 0;
  b->height = 0;
  b->stride = 0;
  b->busy = 0;
}

static void on_buf_release(void *data, struct wl_buffer *wl_buf) {
  (void)wl_buf;
  ShmBuf *b = (ShmBuf *)data;
  b->busy = 0;
}

static const struct wl_buffer_listener g_buf_listener = {
  .release = on_buf_release,
};

static int alloc_shm_buf(struct wl_shm *shm, ShmBuf *b, int w, int h, int stride,
                         uint32_t fmt, int attach_release) {
  size_t size = (size_t)stride * (size_t)h;
  if (b->wl_buf && b->width == w && b->height == h && b->stride == stride && b->size == size) {
    return 0;
  }
  destroy_shm_buf(b);
  int fd = memfd_create("noctalia-magnifier", MFD_CLOEXEC);
  if (fd < 0) return -1;
  if (ftruncate(fd, (off_t)size) < 0) { close(fd); return -1; }
  void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  if (data == MAP_FAILED) { close(fd); return -1; }
  memset(data, 0, size);
  struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)size);
  struct wl_buffer *wl_buf = wl_shm_pool_create_buffer(pool, 0, w, h, stride, fmt);
  wl_shm_pool_destroy(pool);
  close(fd);
  if (!wl_buf) { munmap(data, size); return -1; }
  b->wl_buf = wl_buf;
  b->data = data;
  b->size = size;
  b->width = w;
  b->height = h;
  b->stride = stride;
  b->busy = 0;
  if (attach_release) wl_buffer_add_listener(wl_buf, &g_buf_listener, b);
  return 0;
}

/* ---------- Lease & IPC stdout ---------- */
static void emit_copy(LensApp *app) {
  if (!app->has_sample) return;
  if (app->copy_rgb) {
    printf("COPY rgb(%u, %u, %u)\n", app->sample_r, app->sample_g, app->sample_b);
  } else {
    printf("COPY #%02X%02X%02X\n", app->sample_r, app->sample_g, app->sample_b);
  }
  fflush(stdout);
}

static void emit_state(LensApp *app, int force) {
  uint64_t now = now_ms();
  if (!force && now - app->last_state_emit_ms < 400) return;
  app->last_state_emit_ms = now;
  printf("STATE %.3f %.1f %.1f %d %d\n",
         app->zoom_animating ? app->zoom_to : app->zoom,
         app->cx, app->cy, app->mode, app->force_grid);
  fflush(stdout);
}

static int heartbeat_expired(LensApp *app) {
  if (g_sig_exit) return 1;
  if (app->hb_path[0]) {
    struct stat st;
    if (stat(app->hb_path, &st) != 0 || !S_ISREG(st.st_mode)) return 1;
    time_t now = time(NULL);
    if (difftime(now, st.st_mtime) > 4.0) return 1;
  }
  if (now_ms() - app->start_ms > 2ULL * 3600ULL * 1000ULL) return 1;
  return 0;
}

/* ---------- Target selection & dodge placement ---------- */
static OutputInfo *current_output(LensApp *app) {
  if (app->num_outputs <= 0) return NULL;
  if (app->active_out >= 0 && app->active_out < app->num_outputs)
    return &app->outputs[app->active_out];
  return &app->outputs[0];
}

static LensRect current_viewport(LensApp *app) {
  OutputInfo *o = current_output(app);
  int ow = (o && o->w > 0) ? o->w : (app->trk_w > 0 ? app->trk_w : 1920);
  int oh = (o && o->h > 0) ? o->h : (app->trk_h > 0 ? app->trk_h : 1080);
  return lens_compute_viewport(app->cx, app->cy, app->zoom, ow, oh, LENS_VIEW_W, LENS_VIEW_H);
}

static void update_lens_target_position(LensApp *app, int snap) {
  OutputInfo *o = current_output(app);
  int ow = (o && o->w > 0) ? o->w : (app->trk_w > 0 ? app->trk_w : 1920);
  int oh = (o && o->h > 0) ? o->h : (app->trk_h > 0 ? app->trk_h : 1080);
  LensRect vp = current_viewport(app);
  LensRect want;

  if (app->mode == LENS_MODE_FOLLOW) {
    want = lens_choose_follow_rect(app->cur_slot, app->cx, app->cy, vp, ow, oh,
                                   LENS_W, LENS_H, LENS_EDGE_MARGIN, LENS_TOP_SAFE);
  } else {
    int slot = lens_choose_dodge_slot(app->cur_slot, app->cx, app->cy, vp, ow, oh,
                                      LENS_W, LENS_H, LENS_EDGE_MARGIN, LENS_TOP_SAFE);
    app->cur_slot = slot;
    want = lens_slot_rect(slot, ow, oh, LENS_W, LENS_H, LENS_EDGE_MARGIN, LENS_TOP_SAFE);
  }

  if (snap || !app->lens_mapped) {
    app->cur_lx = (double)want.x;
    app->cur_ly = (double)want.y;
    app->anim_to_x = (double)want.x;
    app->anim_to_y = (double)want.y;
    app->pos_animating = 0;
    return;
  }

  if (fabs((double)want.x - app->anim_to_x) > 1.5 || fabs((double)want.y - app->anim_to_y) > 1.5) {
    app->anim_from_x = app->cur_lx;
    app->anim_from_y = app->cur_ly;
    app->anim_to_x = (double)want.x;
    app->anim_to_y = (double)want.y;
    app->pos_anim_start = now_ms();
    app->pos_animating = 1;
  }
}

static void apply_lens_margin(LensApp *app) {
  if (!app->lens_lsurf) return;
  int mx = lens_round_i(app->cur_lx);
  int my = lens_round_i(app->cur_ly);
  zwlr_layer_surface_v1_set_margin(app->lens_lsurf, my, 0, 0, mx);
  wl_surface_commit(app->lens_surf);
}

static void start_zoom_anim(LensApp *app, double target_z) {
  target_z = lens_clamp_d(target_z, LENS_ZOOM_MIN, LENS_ZOOM_MAX);
  app->zoom_from = app->zoom;
  app->zoom_to = target_z;
  app->zoom_anim_start = now_ms();
  app->zoom_animating = (fabs(app->zoom_to - app->zoom_from) > 0.005);
  if (!app->zoom_animating) app->zoom = app->zoom_to;
  app->cap_dirty = 1;
  app->need_redraw = 1;
}

static void pan_pixels(LensApp *app, double dx, double dy) {
  OutputInfo *o = current_output(app);
  int ow = (o && o->w > 0) ? o->w : 1920;
  int oh = (o && o->h > 0) ? o->h : 1080;
  app->follow = 0;
  app->cx = lens_clamp_d(app->cx + dx, 0.0, (double)(ow - 1));
  app->cy = lens_clamp_d(app->cy + dy, 0.0, (double)(oh - 1));
  update_lens_target_position(app, 0);
  app->cap_dirty = 1;
  app->need_redraw = 1;
}

static void pan_by(LensApp *app, double dx_frac, double dy_frac) {
  LensRect vp = current_viewport(app);
  double step_x = dx_frac * (double)vp.w;
  double step_y = dy_frac * (double)vp.h;
  if (fabs(dx_frac) > 0 && fabs(step_x) < 1.0) step_x = (dx_frac > 0) ? 1.0 : -1.0;
  if (fabs(dy_frac) > 0 && fabs(step_y) < 1.0) step_y = (dy_frac > 0) ? 1.0 : -1.0;
  pan_pixels(app, step_x, step_y);
}

/* ---------- Screencopy ---------- */
static void sc_frame_destroy(LensApp *app) {
  if (app->sc_frame) {
    zwlr_screencopy_frame_v1_destroy(app->sc_frame);
    app->sc_frame = NULL;
  }
  app->cap_in_flight = 0;
  app->cap_buffer_done = 0;
}

static void on_sc_buffer(void *data, struct zwlr_screencopy_frame_v1 *f,
                         uint32_t format, uint32_t width, uint32_t height, uint32_t stride) {
  (void)f;
  LensApp *app = (LensApp *)data;
  app->cap_fmt = format;
  app->cap_w = (int)width;
  app->cap_h = (int)height;
  app->cap_stride = (int)stride;
}

static void on_sc_flags(void *data, struct zwlr_screencopy_frame_v1 *f, uint32_t flags) {
  (void)f;
  LensApp *app = (LensApp *)data;
  app->cap_y_invert = (flags & ZWLR_SCREENCOPY_FRAME_V1_FLAGS_Y_INVERT) != 0;
}

static void on_sc_linux_dmabuf(void *data, struct zwlr_screencopy_frame_v1 *f,
                               uint32_t fmt, uint32_t w, uint32_t h) {
  (void)data; (void)f; (void)fmt; (void)w; (void)h;
}

static void on_sc_buffer_done(void *data, struct zwlr_screencopy_frame_v1 *f) {
  LensApp *app = (LensApp *)data;
  app->cap_buffer_done = 1;
  if (app->cap_w <= 0 || app->cap_h <= 0 || app->cap_stride <= 0) {
    sc_frame_destroy(app);
    return;
  }
  if (alloc_shm_buf(app->shm, &app->cap_buf, app->cap_w, app->cap_h,
                    app->cap_stride, app->cap_fmt, 0) < 0) {
    sc_frame_destroy(app);
    return;
  }
  zwlr_screencopy_frame_v1_copy(f, app->cap_buf.wl_buf);
}

static void commit_captured_frame(LensApp *app) {
  int w = app->cap_w;
  int h = app->cap_h;
  if (w <= 0 || h <= 0 || !app->cap_buf.data) return;

  if (!app->frame_surf ||
      cairo_image_surface_get_width(app->frame_surf) != w ||
      cairo_image_surface_get_height(app->frame_surf) != h) {
    if (app->frame_surf) cairo_surface_destroy(app->frame_surf);
    app->frame_surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, w, h);
  }
  if (cairo_surface_status(app->frame_surf) != CAIRO_STATUS_SUCCESS) return;

  cairo_surface_flush(app->frame_surf);
  unsigned char *dst_base = cairo_image_surface_get_data(app->frame_surf);
  int dst_stride = cairo_image_surface_get_stride(app->frame_surf);
  const unsigned char *src_base = (const unsigned char *)app->cap_buf.data;
  int src_stride = app->cap_stride;
  int is_bgr = (app->cap_fmt == WL_SHM_FORMAT_ABGR8888 ||
                app->cap_fmt == WL_SHM_FORMAT_XBGR8888);

  for (int y = 0; y < h; y++) {
    int sy = app->cap_y_invert ? (h - 1 - y) : y;
    const uint32_t *src = (const uint32_t *)(src_base + (size_t)sy * (size_t)src_stride);
    uint32_t *dst = (uint32_t *)(dst_base + (size_t)y * (size_t)dst_stride);
    if (!is_bgr) {
      for (int x = 0; x < w; x++) {
        dst[x] = src[x] | 0xFF000000u;
      }
    } else {
      for (int x = 0; x < w; x++) {
        uint32_t p = src[x];
        uint32_t r = p & 0xffu;
        uint32_t g = (p >> 8) & 0xffu;
        uint32_t b = (p >> 16) & 0xffu;
        dst[x] = 0xFF000000u | (r << 16) | (g << 8) | b;
      }
    }
  }
  cairo_surface_mark_dirty(app->frame_surf);
  app->frame_vp = app->cap_vp;
  app->has_frame = 1;

  /* Sample exact pixel under (cx, cy). */
  int sx = lens_clamp_i(lens_round_i(((app->cx - (double)app->frame_vp.x) * (double)w) / (double)app->frame_vp.w), 0, w - 1);
  int sy = lens_clamp_i(lens_round_i(((app->cy - (double)app->frame_vp.y) * (double)h) / (double)app->frame_vp.h), 0, h - 1);
  const uint32_t *row = (const uint32_t *)(dst_base + (size_t)sy * (size_t)dst_stride);
  uint32_t px = row[sx];
  app->sample_r = (uint8_t)((px >> 16) & 0xffu);
  app->sample_g = (uint8_t)((px >> 8) & 0xffu);
  app->sample_b = (uint8_t)(px & 0xffu);
  app->has_sample = 1;
  app->need_redraw = 1;
}

static void on_sc_ready(void *data, struct zwlr_screencopy_frame_v1 *f,
                        uint32_t tv_sec_hi, uint32_t tv_sec_lo, uint32_t tv_nsec) {
  (void)f; (void)tv_sec_hi; (void)tv_sec_lo; (void)tv_nsec;
  LensApp *app = (LensApp *)data;
  commit_captured_frame(app);
  sc_frame_destroy(app);
}

static void on_sc_failed(void *data, struct zwlr_screencopy_frame_v1 *f) {
  (void)f;
  LensApp *app = (LensApp *)data;
  sc_frame_destroy(app);
}

static void on_sc_damage(void *data, struct zwlr_screencopy_frame_v1 *f,
                         uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
  (void)data; (void)f; (void)x; (void)y; (void)w; (void)h;
}

static const struct zwlr_screencopy_frame_v1_listener g_sc_listener = {
  .buffer = on_sc_buffer,
  .flags = on_sc_flags,
  .ready = on_sc_ready,
  .failed = on_sc_failed,
  .damage = on_sc_damage,
  .linux_dmabuf = on_sc_linux_dmabuf,
  .buffer_done = on_sc_buffer_done,
};

static void maybe_start_capture(LensApp *app) {
  if (!app->sc_mgr || !app->lens_configured) return;
  OutputInfo *o = current_output(app);
  if (!o || !o->out) return;

  uint64_t now = now_ms();
  if (app->cap_in_flight) {
    if (now - app->cap_started_ms > 1500) {
      sc_frame_destroy(app);
    } else {
      return;
    }
  }

  LensRect vp = current_viewport(app);
  LensRect lens_r = {lens_round_i(app->cur_lx), lens_round_i(app->cur_ly), LENS_W, LENS_H};
  /* Never capture while the gliding lens temporarily crosses the target viewport. */
  if (app->lens_mapped && lens_rects_overlap(lens_r, vp, 2)) {
    return;
  }

  app->cap_in_flight = 1;
  app->cap_started_ms = now;
  app->cap_dirty = 0;
  app->last_cap_ms = now;
  app->cap_y_invert = 0;
  app->cap_buffer_done = 0;
  app->cap_vp = vp;
  app->sc_frame = zwlr_screencopy_manager_v1_capture_output_region(
      app->sc_mgr, 0 /* no cursor */, o->out, vp.x, vp.y, vp.w, vp.h);
  if (!app->sc_frame) {
    app->cap_in_flight = 0;
    return;
  }
  zwlr_screencopy_frame_v1_add_listener(app->sc_frame, &g_sc_listener, app);
}

/* ---------- Cairo / Pango rendering ---------- */
static void rounded_rect_path(cairo_t *cr, double x, double y, double w, double h, double r) {
  double deg = M_PI / 180.0;
  cairo_new_sub_path(cr);
  cairo_arc(cr, x + w - r, y + r, r, -90 * deg, 0 * deg);
  cairo_arc(cr, x + w - r, y + h - r, r, 0 * deg, 90 * deg);
  cairo_arc(cr, x + r, y + h - r, r, 90 * deg, 180 * deg);
  cairo_arc(cr, x + r, y + r, r, 180 * deg, 270 * deg);
  cairo_close_path(cr);
}

static void draw_pango_text(cairo_t *cr, const char *text, const char *font_desc,
                            double x, double y, RGB col, double alpha,
                            int max_w, PangoAlignment align, int *out_w, int *out_h) {
  PangoLayout *layout = pango_cairo_create_layout(cr);
  PangoFontDescription *desc = pango_font_description_from_string(font_desc);
  pango_layout_set_font_description(layout, desc);
  pango_layout_set_text(layout, text, -1);
  if (max_w > 0) pango_layout_set_width(layout, max_w * PANGO_SCALE);
  pango_layout_set_alignment(layout, align);
  pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
  int tw = 0, th = 0;
  pango_layout_get_pixel_size(layout, &tw, &th);
  if (out_w) *out_w = tw;
  if (out_h) *out_h = th;
  cairo_save(cr);
  cairo_set_source_rgba(cr, col.r, col.g, col.b, alpha);
  cairo_move_to(cr, x, y);
  pango_cairo_show_layout(cr, layout);
  cairo_restore(cr);
  pango_font_description_free(desc);
  g_object_unref(layout);
}

static void render_lens(LensApp *app) {
  if (!app->lens_configured || !app->lens_surf) return;

  ShmBuf *buf = NULL;
  for (int i = 0; i < 3; i++) {
    if (!app->lens_bufs[i].busy) {
      buf = &app->lens_bufs[i];
      break;
    }
  }
  if (!buf) return;

  int stride = cairo_format_stride_for_width(CAIRO_FORMAT_ARGB32, LENS_W);
  if (alloc_shm_buf(app->shm, buf, LENS_W, LENS_H, stride, WL_SHM_FORMAT_ARGB8888, 1) < 0)
    return;

  cairo_surface_t *cs = cairo_image_surface_create_for_data(
      (unsigned char *)buf->data, CAIRO_FORMAT_ARGB32, LENS_W, LENS_H, stride);
  cairo_t *cr = cairo_create(cs);
  const LensPalette *pal = &app->pal;

  /* Clear whole buffer to fully transparent so rounded corners stay crisp. */
  cairo_save(cr);
  cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
  cairo_set_source_rgba(cr, 0, 0, 0, 0);
  cairo_paint(cr);
  cairo_restore(cr);

  /* Shell smoked-glass background (niri blur blurs behind it). */
  cairo_save(cr);
  rounded_rect_path(cr, 0.5, 0.5, LENS_W - 1.0, LENS_H - 1.0, 20.0);
  cairo_clip_preserve(cr);
  cairo_set_source_rgba(cr, pal->bg.r, pal->bg.g, pal->bg.b, pal->shell_alpha);
  cairo_fill_preserve(cr);

  cairo_pattern_t *sheen = cairo_pattern_create_linear(0, 0, 0, LENS_H);
  cairo_pattern_add_color_stop_rgba(sheen, 0.0, 1, 1, 1, pal->dark ? 0.045 : 0.24);
  cairo_pattern_add_color_stop_rgba(sheen, 0.25, 1, 1, 1, 0.0);
  cairo_pattern_add_color_stop_rgba(sheen, 1.0, 0, 0, 0, pal->dark ? 0.14 : 0.05);
  cairo_set_source(cr, sheen);
  cairo_fill_preserve(cr);
  cairo_pattern_destroy(sheen);

  cairo_set_line_width(cr, 1.0);
  cairo_set_source_rgba(cr, pal->border.r, pal->border.g, pal->border.b, 0.85);
  cairo_stroke(cr);

  /* Top 1px inner glass highlight. */
  rounded_rect_path(cr, 1.5, 1.5, LENS_W - 3.0, LENS_H - 3.0, 19.0);
  cairo_set_source_rgba(cr, 1, 1, 1, pal->dark ? 0.08 : 0.45);
  cairo_set_line_width(cr, 1.0);
  cairo_stroke(cr);
  cairo_restore(cr);

  /* ---------- Top HUD bar ---------- */
  double hx = LENS_PAD;
  double hy = LENS_PAD;
  RGB status_col = app->follow ? pal->accent : pal->amber;

  /* Status dot */
  cairo_set_source_rgba(cr, status_col.r, status_col.g, status_col.b, 0.95);
  cairo_arc(cr, hx + 6, hy + LENS_HEAD_H * 0.5, 4.0, 0, 2 * M_PI);
  cairo_fill(cr);

  int tw = 0, th = 0;
  const char *st_label = app->follow ? "跟随" : "定格";
  draw_pango_text(cr, st_label, "Inter, Noto Sans CJK SC SemiBold 10",
                  hx + 16, hy + 8, pal->fg, 0.96, 0, PANGO_ALIGN_LEFT, &tw, &th);

  /* Zoom badge pill */
  char zoom_buf[24];
  snprintf(zoom_buf, sizeof zoom_buf, "%d%%", lens_round_i(app->zoom * 100.0));
  double px = hx + 16 + tw + 8;
  rounded_rect_path(cr, px, hy + 6, 54, 22, 11);
  cairo_set_source_rgba(cr, pal->accent.r, pal->accent.g, pal->accent.b, 0.18);
  cairo_fill_preserve(cr);
  cairo_set_source_rgba(cr, pal->accent.r, pal->accent.g, pal->accent.b, 0.42);
  cairo_set_line_width(cr, 1.0);
  cairo_stroke(cr);
  draw_pango_text(cr, zoom_buf, "Inter SemiBold 9.5",
                  px, hy + 8.5, pal->accent, 1.0, 54, PANGO_ALIGN_CENTER, NULL, NULL);

  /* Coordinates & viewport dimensions */
  LensRect vp = current_viewport(app);
  char coord_buf[64];
  snprintf(coord_buf, sizeof coord_buf, "%d, %d · %d×%d",
           lens_round_i(app->cx), lens_round_i(app->cy), vp.w, vp.h);
  draw_pango_text(cr, coord_buf, "Inter 9",
                  px + 62, hy + 9.5, pal->fg_dim, 0.9, 155, PANGO_ALIGN_LEFT, NULL, NULL);

  /* Right side: mode badge + color swatch + HEX */
  const char *mode_txt = (app->mode == LENS_MODE_FOLLOW) ? "悬浮" : "避让";
  double mx = LENS_W - LENS_PAD - 44;
  rounded_rect_path(cr, mx, hy + 6, 44, 22, 11);
  cairo_set_source_rgba(cr, pal->fg.r, pal->fg.g, pal->fg.b, 0.08);
  cairo_fill_preserve(cr);
  cairo_set_source_rgba(cr, pal->border.r, pal->border.g, pal->border.b, 0.6);
  cairo_set_line_width(cr, 1.0);
  cairo_stroke(cr);
  draw_pango_text(cr, mode_txt, "Noto Sans CJK SC Medium 8.5",
                  mx, hy + 8.0, pal->fg_dim, 0.95, 44, PANGO_ALIGN_CENTER, NULL, NULL);

  if (app->has_sample) {
    char hex_buf[16];
    snprintf(hex_buf, sizeof hex_buf, "#%02X%02X%02X",
             app->sample_r, app->sample_g, app->sample_b);
    double sx_box = mx - 96;
    rounded_rect_path(cr, sx_box, hy + 10, 14, 14, 4);
    cairo_set_source_rgba(cr, app->sample_r / 255.0, app->sample_g / 255.0, app->sample_b / 255.0, 1.0);
    cairo_fill_preserve(cr);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.35);
    cairo_set_line_width(cr, 1.0);
    cairo_stroke(cr);
    draw_pango_text(cr, hex_buf, "Maple Mono NF CN, Inter Medium 9",
                    sx_box + 18, hy + 9.5, pal->fg, 0.92, 74, PANGO_ALIGN_LEFT, NULL, NULL);
  }

  /* ---------- Viewport Canvas ---------- */
  double vx = LENS_PAD;
  double vy = LENS_PAD + LENS_HEAD_H + LENS_GAP;
  cairo_save(cr);
  rounded_rect_path(cr, vx, vy, LENS_VIEW_W, LENS_VIEW_H, 12.0);
  cairo_clip(cr);

  if (app->has_frame && app->frame_surf) {
    int fw = cairo_image_surface_get_width(app->frame_surf);
    int fh = cairo_image_surface_get_height(app->frame_surf);
    if (fw > 0 && fh > 0) {
      cairo_save(cr);
      cairo_translate(cr, vx, vy);
      cairo_scale(cr, (double)LENS_VIEW_W / (double)fw, (double)LENS_VIEW_H / (double)fh);
      cairo_set_source_surface(cr, app->frame_surf, 0, 0);
      int crisp = app->force_grid || app->zoom >= 2.8;
      cairo_pattern_set_filter(cairo_get_source(cr),
                               crisp ? CAIRO_FILTER_NEAREST : CAIRO_FILTER_BILINEAR);
      cairo_paint(cr);
      cairo_restore(cr);

      double cell_w = (double)LENS_VIEW_W / (double)fw;
      double cell_h = (double)LENS_VIEW_H / (double)fh;

      /* Subtle pixel grid when zoomed in >= 5.5x (or forced with G). */
      if ((app->force_grid && cell_w >= 4.0) || cell_w >= 6.0) {
        cairo_save(cr);
        cairo_set_line_width(cr, 1.0);
        cairo_set_source_rgba(cr, 1, 1, 1, 0.10);
        for (int gx = 1; gx < fw; gx++) {
          double px_line = floor(vx + gx * cell_w) + 0.5;
          cairo_move_to(cr, px_line, vy);
          cairo_line_to(cr, px_line, vy + LENS_VIEW_H);
        }
        for (int gy = 1; gy < fh; gy++) {
          double py_line = floor(vy + gy * cell_h) + 0.5;
          cairo_move_to(cr, vx, py_line);
          cairo_line_to(cr, vx + LENS_VIEW_W, py_line);
        }
        cairo_stroke(cr);
        cairo_restore(cr);
      }

      /* Precision center reticle tracking exact (cx, cy) inside frame_vp. */
      double u = (app->cx - (double)app->frame_vp.x) / (double)app->frame_vp.w;
      double v = (app->cy - (double)app->frame_vp.y) / (double)app->frame_vp.h;
      u = lens_clamp_d(u, 0.0, 1.0);
      v = lens_clamp_d(v, 0.0, 1.0);
      double tx = vx + u * (double)LENS_VIEW_W;
      double ty = vy + v * (double)LENS_VIEW_H;

      /* Outer crosshair shadow + inner accent arms leaving center pixel unobscured. */
      double gap = (cell_w >= 6.0) ? cell_w * 0.65 : 5.0;
      double arm = 14.0;
      for (int pass = 0; pass < 2; pass++) {
        cairo_set_line_width(cr, pass == 0 ? 3.0 : 1.2);
        if (pass == 0) cairo_set_source_rgba(cr, 0, 0, 0, 0.55);
        else cairo_set_source_rgba(cr, pal->accent.r, pal->accent.g, pal->accent.b, 0.95);
        cairo_move_to(cr, tx - gap - arm, ty); cairo_line_to(cr, tx - gap, ty);
        cairo_move_to(cr, tx + gap, ty); cairo_line_to(cr, tx + gap + arm, ty);
        cairo_move_to(cr, tx, ty - gap - arm); cairo_line_to(cr, tx, ty - gap);
        cairo_move_to(cr, tx, ty + gap); cairo_line_to(cr, tx, ty + gap + arm);
        cairo_stroke(cr);
      }

      if (cell_w >= 5.0) {
        int px_i = lens_clamp_i(lens_round_i(u * (double)fw), 0, fw - 1);
        int py_i = lens_clamp_i(lens_round_i(v * (double)fh), 0, fh - 1);
        double bx = vx + px_i * cell_w;
        double by = vy + py_i * cell_h;
        cairo_set_line_width(cr, 1.2);
        cairo_set_source_rgba(cr, pal->accent.r, pal->accent.g, pal->accent.b, 0.95);
        cairo_rectangle(cr, floor(bx) + 0.5, floor(by) + 0.5,
                        ceil(cell_w), ceil(cell_h));
        cairo_stroke(cr);
      }
    }
  } else {
    cairo_set_source_rgba(cr, pal->card.r, pal->card.g, pal->card.b, 0.6);
    cairo_paint(cr);
  }
  cairo_restore(cr);

  /* Crisp inner border around viewport canvas. */
  rounded_rect_path(cr, vx + 0.5, vy + 0.5, LENS_VIEW_W - 1.0, LENS_VIEW_H - 1.0, 12.0);
  cairo_set_source_rgba(cr, pal->border.r, pal->border.g, pal->border.b, 0.75);
  cairo_set_line_width(cr, 1.0);
  cairo_stroke(cr);

  /* ---------- Bottom single-line key hint strip ---------- */
  double fy = vy + LENS_VIEW_H + LENS_GAP;
  const char *hint = app->follow
    ? "滚轮 / = / - 缩放 · 空格 定格 · M 换位 · G 网格 · C 复制色值 · 点击 / Esc 退出"
    : "方向键 平移 · = / - 缩放 · 空格 跟随 · P 回位 · C 复制色值 · 点击 / Esc 退出";
  draw_pango_text(cr, hint, "Inter, Noto Sans CJK SC 8.5",
                  LENS_PAD, fy + 4, pal->fg_dim, 0.88, LENS_VIEW_W, PANGO_ALIGN_CENTER, NULL, NULL);

  cairo_destroy(cr);
  cairo_surface_destroy(cs);

  buf->busy = 1;
  wl_surface_attach(app->lens_surf, buf->wl_buf, 0, 0);
  wl_surface_damage_buffer(app->lens_surf, 0, 0, LENS_W, LENS_H);
  wl_surface_commit(app->lens_surf);
  app->lens_mapped = 1;
  app->need_redraw = 0;
}

/* ---------- Layer surface callbacks ---------- */
static void trk_ls_configure(void *data, struct zwlr_layer_surface_v1 *l,
                             uint32_t serial, uint32_t w, uint32_t h) {
  LensApp *app = (LensApp *)data;
  zwlr_layer_surface_v1_ack_configure(l, serial);
  if (w > 0 && h > 0) {
    app->trk_w = (int)w;
    app->trk_h = (int)h;
    int stride = (int)w * 4;
    if (alloc_shm_buf(app->shm, &app->trk_buf, (int)w, (int)h, stride, WL_SHM_FORMAT_ARGB8888, 0) == 0) {
      wl_surface_attach(app->trk_surf, app->trk_buf.wl_buf, 0, 0);
      wl_surface_damage_buffer(app->trk_surf, 0, 0, (int32_t)w, (int32_t)h);
    }
  }
  app->trk_configured = 1;
  wl_surface_commit(app->trk_surf);
}

static void trk_ls_closed(void *data, struct zwlr_layer_surface_v1 *l) {
  (void)l;
  ((LensApp *)data)->want_exit = 1;
}

static const struct zwlr_layer_surface_v1_listener g_trk_ls_listener = {
  .configure = trk_ls_configure,
  .closed = trk_ls_closed,
};

static void lens_ls_configure(void *data, struct zwlr_layer_surface_v1 *l,
                              uint32_t serial, uint32_t w, uint32_t h) {
  (void)w; (void)h;
  LensApp *app = (LensApp *)data;
  zwlr_layer_surface_v1_ack_configure(l, serial);
  app->lens_configured = 1;
  app->need_redraw = 1;
  app->cap_dirty = 1;
}

static void lens_ls_closed(void *data, struct zwlr_layer_surface_v1 *l) {
  (void)l;
  ((LensApp *)data)->want_exit = 1;
}

static const struct zwlr_layer_surface_v1_listener g_lens_ls_listener = {
  .configure = lens_ls_configure,
  .closed = lens_ls_closed,
};

/* ---------- Pointer & Keyboard input ---------- */
static void ptr_enter(void *data, struct wl_pointer *p, uint32_t serial,
                      struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
  (void)p;
  LensApp *app = (LensApp *)data;
  if (s != app->trk_surf) return;
  if (app->cursor_dev) {
    wp_cursor_shape_device_v1_set_shape(app->cursor_dev, serial, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_CROSSHAIR);
  }
  double x = wl_fixed_to_double(sx);
  double y = wl_fixed_to_double(sy);
  app->ptr_x = x;
  app->ptr_y = y;
  app->has_pointer = 1;
  if (app->follow) {
    app->cx = x;
    app->cy = y;
    update_lens_target_position(app, !app->lens_mapped);
    app->cap_dirty = 1;
    app->need_redraw = 1;
  }
}

static void ptr_leave(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {
  (void)data; (void)p; (void)serial; (void)s;
}

static void ptr_motion(void *data, struct wl_pointer *p, uint32_t time, wl_fixed_t sx, wl_fixed_t sy) {
  (void)p; (void)time;
  LensApp *app = (LensApp *)data;
  double x = wl_fixed_to_double(sx);
  double y = wl_fixed_to_double(sy);
  app->ptr_x = x;
  app->ptr_y = y;
  app->has_pointer = 1;
  if (!app->follow) return;
  if (fabs(x - app->cx) < 0.8 && fabs(y - app->cy) < 0.8) return;
  app->cx = x;
  app->cy = y;
  update_lens_target_position(app, 0);
  app->cap_dirty = 1;
  app->need_redraw = 1;
}

static void ptr_button(void *data, struct wl_pointer *p, uint32_t serial,
                       uint32_t time, uint32_t button, uint32_t state) {
  (void)p; (void)serial; (void)time;
  LensApp *app = (LensApp *)data;
  if (state != WL_POINTER_BUTTON_STATE_PRESSED) return;
  if (button == BTN_LEFT || button == BTN_RIGHT) {
    app->want_exit = 1;
  }
}

static void ptr_axis(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis, wl_fixed_t value) {
  (void)p; (void)time;
  LensApp *app = (LensApp *)data;
  if (axis != WL_POINTER_AXIS_VERTICAL_SCROLL) return;
  double v = wl_fixed_to_double(value);
  app->scroll_accum += v;
  /* Traditional wheel notch is 15.0; trackpad sends smaller increments. */
  while (app->scroll_accum <= -10.0) {
    app->scroll_accum += 10.0;
    double cur = app->zoom_animating ? app->zoom_to : app->zoom;
    start_zoom_anim(app, cur * 1.15);
  }
  while (app->scroll_accum >= 10.0) {
    app->scroll_accum -= 10.0;
    double cur = app->zoom_animating ? app->zoom_to : app->zoom;
    start_zoom_anim(app, cur / 1.15);
  }
}

static void ptr_frame(void *d, struct wl_pointer *p) { (void)d; (void)p; }
static void ptr_axis_src(void *d, struct wl_pointer *p, uint32_t s) { (void)d; (void)p; (void)s; }
static void ptr_axis_stop(void *d, struct wl_pointer *p, uint32_t t, uint32_t a) { (void)d; (void)p; (void)t; (void)a; }
static void ptr_axis_disc(void *d, struct wl_pointer *p, uint32_t a, int32_t v) { (void)d; (void)p; (void)a; (void)v; }

static const struct wl_pointer_listener g_ptr_listener = {
  .enter = ptr_enter, .leave = ptr_leave, .motion = ptr_motion,
  .button = ptr_button, .axis = ptr_axis, .frame = ptr_frame,
  .axis_source = ptr_axis_src, .axis_stop = ptr_axis_stop, .axis_discrete = ptr_axis_disc,
};

static void handle_keysym(LensApp *app, xkb_keysym_t sym, uint32_t mods) {
  int shift = (mods & 1u) != 0;
  int ctrl = (mods & 2u) != 0;
  switch (sym) {
    case XKB_KEY_Escape:
    case XKB_KEY_q:
    case XKB_KEY_Q:
      app->want_exit = 1;
      break;
    case XKB_KEY_equal:
    case XKB_KEY_plus:
    case XKB_KEY_KP_Add:
      start_zoom_anim(app, (app->zoom_animating ? app->zoom_to : app->zoom) * LENS_ZOOM_STEP);
      break;
    case XKB_KEY_minus:
    case XKB_KEY_KP_Subtract:
      start_zoom_anim(app, (app->zoom_animating ? app->zoom_to : app->zoom) / LENS_ZOOM_STEP);
      break;
    case XKB_KEY_0:
    case XKB_KEY_KP_0:
      start_zoom_anim(app, 1.0);
      break;
    case XKB_KEY_space:
    case XKB_KEY_l:
    case XKB_KEY_L:
      app->follow = !app->follow;
      app->need_redraw = 1;
      if (app->follow) {
        if (app->has_pointer) { app->cx = app->ptr_x; app->cy = app->ptr_y; }
        update_lens_target_position(app, 0);
        app->cap_dirty = 1;
      }
      break;
    case XKB_KEY_p:
    case XKB_KEY_P:
      app->follow = 1;
      if (app->has_pointer) { app->cx = app->ptr_x; app->cy = app->ptr_y; }
      update_lens_target_position(app, 0);
      app->cap_dirty = 1;
      app->need_redraw = 1;
      break;
    case XKB_KEY_r:
    case XKB_KEY_R:
      app->cap_dirty = 1;
      break;
    case XKB_KEY_c:
    case XKB_KEY_C:
      emit_copy(app);
      break;
    case XKB_KEY_m:
    case XKB_KEY_M:
      app->mode = (app->mode == LENS_MODE_DODGE) ? LENS_MODE_FOLLOW : LENS_MODE_DODGE;
      update_lens_target_position(app, 0);
      app->need_redraw = 1;
      emit_state(app, 1);
      break;
    case XKB_KEY_g:
    case XKB_KEY_G:
      app->force_grid = !app->force_grid;
      app->need_redraw = 1;
      emit_state(app, 1);
      break;
    case XKB_KEY_Up:
      if (ctrl) pan_pixels(app, 0.0, -1.0);
      else pan_by(app, 0.0, shift ? -0.35 : -0.15);
      break;
    case XKB_KEY_Down:
      if (ctrl) pan_pixels(app, 0.0, 1.0);
      else pan_by(app, 0.0, shift ? 0.35 : 0.15);
      break;
    case XKB_KEY_Left:
      if (ctrl) pan_pixels(app, -1.0, 0.0);
      else pan_by(app, shift ? -0.35 : -0.15, 0.0);
      break;
    case XKB_KEY_Right:
      if (ctrl) pan_pixels(app, 1.0, 0.0);
      else pan_by(app, shift ? 0.35 : 0.15, 0.0);
      break;
    default:
      break;
  }
}

static void kbd_keymap(void *data, struct wl_keyboard *k, uint32_t format, int32_t fd, uint32_t size) {
  (void)k;
  LensApp *app = (LensApp *)data;
  if (format != WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1) { close(fd); return; }
  char *map = mmap(NULL, size, PROT_READ, MAP_PRIVATE, fd, 0);
  if (map == MAP_FAILED) { close(fd); return; }
  if (app->xkb_state) { xkb_state_unref(app->xkb_state); app->xkb_state = NULL; }
  if (app->xkb_keymap) { xkb_keymap_unref(app->xkb_keymap); app->xkb_keymap = NULL; }
  app->xkb_keymap = xkb_keymap_new_from_string(app->xkb_ctx, map, XKB_KEYMAP_FORMAT_TEXT_V1, XKB_KEYMAP_COMPILE_NO_FLAGS);
  munmap(map, size);
  close(fd);
  if (app->xkb_keymap) app->xkb_state = xkb_state_new(app->xkb_keymap);
}

static void kbd_enter(void *d, struct wl_keyboard *k, uint32_t s, struct wl_surface *sf, struct wl_array *keys) {
  (void)d; (void)k; (void)s; (void)sf; (void)keys;
}
static void kbd_leave(void *d, struct wl_keyboard *k, uint32_t s, struct wl_surface *sf) {
  (void)k; (void)s; (void)sf;
  ((LensApp *)d)->rep_sym = 0;
}

static void kbd_key(void *data, struct wl_keyboard *k, uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
  (void)k; (void)serial; (void)time;
  LensApp *app = (LensApp *)data;
  if (!app->xkb_state) return;
  xkb_keycode_t code = key + 8;
  xkb_keysym_t sym = xkb_state_key_get_one_sym(app->xkb_state, code);
  if (state == WL_KEYBOARD_KEY_STATE_PRESSED) {
    uint32_t mods = 0;
    if (xkb_state_mod_name_is_active(app->xkb_state, XKB_MOD_NAME_SHIFT, XKB_STATE_MODS_EFFECTIVE) > 0) mods |= 1u;
    if (xkb_state_mod_name_is_active(app->xkb_state, XKB_MOD_NAME_CTRL, XKB_STATE_MODS_EFFECTIVE) > 0) mods |= 2u;
    handle_keysym(app, sym, mods);
    if (app->xkb_keymap && xkb_keymap_key_repeats(app->xkb_keymap, code) && app->rep_rate > 0) {
      app->rep_sym = sym;
      app->rep_mods = mods;
      app->rep_next_ms = now_ms() + (uint64_t)app->rep_delay;
    }
  } else if (state == WL_KEYBOARD_KEY_STATE_RELEASED) {
    if (sym == app->rep_sym) app->rep_sym = 0;
  }
}

static void kbd_modifiers(void *data, struct wl_keyboard *k, uint32_t serial,
                          uint32_t dep, uint32_t lat, uint32_t lock, uint32_t group) {
  (void)k; (void)serial;
  LensApp *app = (LensApp *)data;
  if (app->xkb_state) xkb_state_update_mask(app->xkb_state, dep, lat, lock, 0, 0, group);
}

static void kbd_repeat_info(void *data, struct wl_keyboard *k, int32_t rate, int32_t delay) {
  (void)k;
  LensApp *app = (LensApp *)data;
  app->rep_rate = rate > 0 ? rate : 25;
  app->rep_delay = delay > 0 ? delay : 350;
}

static const struct wl_keyboard_listener g_kbd_listener = {
  .keymap = kbd_keymap, .enter = kbd_enter, .leave = kbd_leave,
  .key = kbd_key, .modifiers = kbd_modifiers, .repeat_info = kbd_repeat_info,
};

static void seat_caps(void *data, struct wl_seat *s, uint32_t caps) {
  LensApp *app = (LensApp *)data;
  if ((caps & WL_SEAT_CAPABILITY_POINTER) && !app->ptr) {
    app->ptr = wl_seat_get_pointer(s);
    wl_pointer_add_listener(app->ptr, &g_ptr_listener, app);
    if (app->cursor_mgr && !app->cursor_dev) {
      app->cursor_dev = wp_cursor_shape_manager_v1_get_pointer(app->cursor_mgr, app->ptr);
    }
  } else if (!(caps & WL_SEAT_CAPABILITY_POINTER) && app->ptr) {
    if (app->cursor_dev) { wp_cursor_shape_device_v1_destroy(app->cursor_dev); app->cursor_dev = NULL; }
    wl_pointer_destroy(app->ptr);
    app->ptr = NULL;
  }
  if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !app->kbd) {
    app->kbd = wl_seat_get_keyboard(s);
    wl_keyboard_add_listener(app->kbd, &g_kbd_listener, app);
  } else if (!(caps & WL_SEAT_CAPABILITY_KEYBOARD) && app->kbd) {
    wl_keyboard_destroy(app->kbd);
    app->kbd = NULL;
  }
}

static void seat_name(void *d, struct wl_seat *s, const char *n) { (void)d; (void)s; (void)n; }
static const struct wl_seat_listener g_seat_listener = { .capabilities = seat_caps, .name = seat_name };

/* ---------- Output & Registry ---------- */
static void xdg_out_pos(void *d, struct zxdg_output_v1 *o, int32_t x, int32_t y) {
  (void)o;
  OutputInfo *oi = (OutputInfo *)d;
  oi->x = x; oi->y = y; oi->has_xdg = 1;
}
static void xdg_out_size(void *d, struct zxdg_output_v1 *o, int32_t w, int32_t h) {
  (void)o;
  OutputInfo *oi = (OutputInfo *)d;
  oi->w = w; oi->h = h; oi->has_xdg = 1;
}
static void xdg_out_done(void *d, struct zxdg_output_v1 *o) { (void)d; (void)o; }
static void xdg_out_name(void *d, struct zxdg_output_v1 *o, const char *name) {
  (void)o;
  OutputInfo *oi = (OutputInfo *)d;
  snprintf(oi->name, sizeof oi->name, "%s", name ? name : "");
}
static void xdg_out_desc(void *d, struct zxdg_output_v1 *o, const char *desc) { (void)d; (void)o; (void)desc; }
static const struct zxdg_output_v1_listener g_xdg_out_listener = {
  .logical_position = xdg_out_pos, .logical_size = xdg_out_size,
  .done = xdg_out_done, .name = xdg_out_name, .description = xdg_out_desc,
};

static void wl_out_geom(void *d, struct wl_output *o, int32_t x, int32_t y, int32_t pw, int32_t ph,
                        int32_t sub, const char *make, const char *model, int32_t tf) {
  (void)o; (void)pw; (void)ph; (void)sub; (void)make; (void)model; (void)tf;
  OutputInfo *oi = (OutputInfo *)d;
  if (!oi->has_xdg) { oi->x = x; oi->y = y; }
}
static void wl_out_mode(void *d, struct wl_output *o, uint32_t flags, int32_t w, int32_t h, int32_t ref) {
  (void)o; (void)ref;
  OutputInfo *oi = (OutputInfo *)d;
  if ((flags & WL_OUTPUT_MODE_CURRENT) && !oi->has_xdg) { oi->w = w; oi->h = h; }
}
static void wl_out_done(void *d, struct wl_output *o) { (void)d; (void)o; }
static void wl_out_scale(void *d, struct wl_output *o, int32_t f) { (void)o; ((OutputInfo *)d)->scale = f > 0 ? f : 1; }
static void wl_out_name(void *d, struct wl_output *o, const char *n) {
  (void)o;
  OutputInfo *oi = (OutputInfo *)d;
  if (!oi->name[0]) snprintf(oi->name, sizeof oi->name, "%s", n ? n : "");
}
static void wl_out_desc(void *d, struct wl_output *o, const char *desc) { (void)d; (void)o; (void)desc; }
static const struct wl_output_listener g_wl_out_listener = {
  .geometry = wl_out_geom, .mode = wl_out_mode, .done = wl_out_done,
  .scale = wl_out_scale, .name = wl_out_name, .description = wl_out_desc,
};

static void on_bg_caps(void *d, struct ext_background_effect_manager_v1 *m, uint32_t flags) {
  (void)d; (void)m; (void)flags;
}
static const struct ext_background_effect_manager_v1_listener g_bg_listener = {
  .capabilities = on_bg_caps,
};

static void set_rounded_blur_region(LensApp *app, int w, int h, int r) {
  if (!app->bg_effect_mgr || !app->lens_surf) return;
  if (!app->lens_bg_effect) {
    app->lens_bg_effect = ext_background_effect_manager_v1_get_background_effect(
        app->bg_effect_mgr, app->lens_surf);
  }
  struct wl_region *reg = wl_compositor_create_region(app->comp);
  if (r * 2 >= w || r * 2 >= h) {
    wl_region_add(reg, 0, 0, w, h);
  } else {
    wl_region_add(reg, 0, r, w, h - 2 * r);
    for (int i = 0; i < r; i++) {
      double dy = (double)r - ((double)i + 0.5);
      int inset = r - (int)floor(sqrt((double)(r * r) - dy * dy) + 0.5);
      if (inset < 0) inset = 0;
      if (inset * 2 < w) {
        wl_region_add(reg, inset, i, w - 2 * inset, 1);
        wl_region_add(reg, inset, h - 1 - i, w - 2 * inset, 1);
      }
    }
  }
  ext_background_effect_surface_v1_set_blur_region(app->lens_bg_effect, reg);
  wl_region_destroy(reg);
}

static void reg_global(void *data, struct wl_registry *r, uint32_t name, const char *iface, uint32_t ver) {
  LensApp *app = (LensApp *)data;
  if (!strcmp(iface, wl_compositor_interface.name)) {
    uint32_t v = ver < 6 ? ver : 6;
    app->comp = wl_registry_bind(r, name, &wl_compositor_interface, v);
  } else if (!strcmp(iface, wl_shm_interface.name)) {
    app->shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
  } else if (!strcmp(iface, wl_seat_interface.name)) {
    uint32_t v = ver < 8 ? ver : 8;
    app->seat = wl_registry_bind(r, name, &wl_seat_interface, v);
    wl_seat_add_listener(app->seat, &g_seat_listener, app);
  } else if (!strcmp(iface, zwlr_layer_shell_v1_interface.name)) {
    uint32_t v = ver < 4 ? ver : 4;
    app->ls = wl_registry_bind(r, name, &zwlr_layer_shell_v1_interface, v);
  } else if (!strcmp(iface, zwlr_screencopy_manager_v1_interface.name)) {
    uint32_t v = ver < 3 ? ver : 3;
    app->sc_mgr = wl_registry_bind(r, name, &zwlr_screencopy_manager_v1_interface, v);
  } else if (!strcmp(iface, zxdg_output_manager_v1_interface.name)) {
    uint32_t v = ver < 3 ? ver : 3;
    app->xdg_out_mgr = wl_registry_bind(r, name, &zxdg_output_manager_v1_interface, v);
  } else if (!strcmp(iface, wp_cursor_shape_manager_v1_interface.name)) {
    uint32_t v = ver < 2 ? ver : 2;
    app->cursor_mgr = wl_registry_bind(r, name, &wp_cursor_shape_manager_v1_interface, v);
    if (app->ptr && !app->cursor_dev) {
      app->cursor_dev = wp_cursor_shape_manager_v1_get_pointer(app->cursor_mgr, app->ptr);
    }
  } else if (!strcmp(iface, ext_background_effect_manager_v1_interface.name)) {
    app->bg_effect_mgr = wl_registry_bind(r, name, &ext_background_effect_manager_v1_interface, 1);
    ext_background_effect_manager_v1_add_listener(app->bg_effect_mgr, &g_bg_listener, app);
  } else if (!strcmp(iface, wl_output_interface.name) && app->num_outputs < 16) {
    OutputInfo *oi = &app->outputs[app->num_outputs++];
    memset(oi, 0, sizeof *oi);
    oi->wl_name = name;
    oi->scale = 1;
    uint32_t v = ver < 4 ? ver : 4;
    oi->out = wl_registry_bind(r, name, &wl_output_interface, v);
    wl_output_add_listener(oi->out, &g_wl_out_listener, oi);
    if (app->xdg_out_mgr) {
      oi->xdg_out = zxdg_output_manager_v1_get_xdg_output(app->xdg_out_mgr, oi->out);
      zxdg_output_v1_add_listener(oi->xdg_out, &g_xdg_out_listener, oi);
    }
  }
}

static void reg_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener g_reg_listener = { .global = reg_global, .global_remove = reg_remove };

int lens_main(int argc, char **argv) {
  LensApp app;
  memset(&app, 0, sizeof app);
  app.follow = 1;
  app.zoom = 2.0;
  app.mode = LENS_MODE_DODGE;
  app.rep_rate = 25;
  app.rep_delay = 350;
  app.start_ms = now_ms();

  for (int i = 1; i < argc; i++) {
    if (!strcmp(argv[i], "--zoom") && i + 1 < argc) app.zoom = lens_clamp_d(atof(argv[++i]), LENS_ZOOM_MIN, LENS_ZOOM_MAX);
    else if (!strcmp(argv[i], "--freeze")) app.follow = 0;
    else if (!strcmp(argv[i], "--mode") && i + 1 < argc) {
      const char *m = argv[++i];
      app.mode = (!strcmp(m, "follow")) ? LENS_MODE_FOLLOW : LENS_MODE_DODGE;
    } else if (!strcmp(argv[i], "--grid")) app.force_grid = 1;
    else if (!strcmp(argv[i], "--copy-format") && i + 1 < argc) {
      app.copy_rgb = (!strcmp(argv[++i], "rgb"));
    } else if (!strcmp(argv[i], "--output") && i + 1 < argc) {
      snprintf(app.want_output, sizeof app.want_output, "%s", argv[++i]);
    } else if (!strcmp(argv[i], "--heartbeat") && i + 1 < argc) {
      snprintf(app.hb_path, sizeof app.hb_path, "%s", argv[++i]);
    } else if (!strcmp(argv[i], "--pid-file") && i + 1 < argc) {
      snprintf(app.pid_path, sizeof app.pid_path, "%s", argv[++i]);
    } else if (!strcmp(argv[i], "--cx") && i + 1 < argc) {
      app.cx = atof(argv[++i]);
    } else if (!strcmp(argv[i], "--cy") && i + 1 < argc) {
      app.cy = atof(argv[++i]);
    }
  }

  struct sigaction sa;
  memset(&sa, 0, sizeof sa);
  sa.sa_handler = on_sig;
  sigaction(SIGTERM, &sa, NULL);
  sigaction(SIGINT, &sa, NULL);

  if (app.pid_path[0]) {
    FILE *pf = fopen(app.pid_path, "w");
    if (pf) { fprintf(pf, "%ld\n", (long)getpid()); fclose(pf); }
  }
  printf("PID %ld\n", (long)getpid());
  fflush(stdout);

  load_palette(&app.pal);
  app.xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);

  app.dpy = wl_display_connect(NULL);
  if (!app.dpy) { fprintf(stderr, "magnifier: cannot connect to Wayland\n"); return 2; }
  struct wl_registry *reg = wl_display_get_registry(app.dpy);
  wl_registry_add_listener(reg, &g_reg_listener, &app);
  wl_display_roundtrip(app.dpy);

  /* Bind xdg_output for outputs registered before xdg_output_manager arrived. */
  if (app.xdg_out_mgr) {
    for (int i = 0; i < app.num_outputs; i++) {
      if (!app.outputs[i].xdg_out) {
        app.outputs[i].xdg_out = zxdg_output_manager_v1_get_xdg_output(app.xdg_out_mgr, app.outputs[i].out);
        zxdg_output_v1_add_listener(app.outputs[i].xdg_out, &g_xdg_out_listener, &app.outputs[i]);
      }
    }
    wl_display_roundtrip(app.dpy);
  }

  if (!app.comp || !app.shm || !app.ls || !app.sc_mgr) {
    fprintf(stderr, "magnifier: missing required Wayland globals (compositor/shm/layer_shell/screencopy)\n");
    return 3;
  }

  for (int i = 0; i < app.num_outputs; i++) {
    if (app.want_output[0] && !strcmp(app.outputs[i].name, app.want_output)) {
      app.active_out = i;
      break;
    }
  }

  OutputInfo *target_out = current_output(&app);
  if (app.cx <= 0 && app.cy <= 0 && target_out && target_out->w > 0) {
    app.cx = (double)target_out->w * 0.5;
    app.cy = (double)target_out->h * 0.5;
  }

  /* 1) Map full-screen transparent input surface first so wl_pointer.enter lands immediately. */
  app.trk_surf = wl_compositor_create_surface(app.comp);
  app.trk_lsurf = zwlr_layer_shell_v1_get_layer_surface(
      app.ls, app.trk_surf, target_out ? target_out->out : NULL,
      ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, "noctalia-magnifier-input");
  zwlr_layer_surface_v1_add_listener(app.trk_lsurf, &g_trk_ls_listener, &app);
  zwlr_layer_surface_v1_set_anchor(app.trk_lsurf,
      ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP | ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM |
      ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
  zwlr_layer_surface_v1_set_exclusive_zone(app.trk_lsurf, -1);
  zwlr_layer_surface_v1_set_keyboard_interactivity(app.trk_lsurf,
      ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_EXCLUSIVE);
  zwlr_layer_surface_v1_set_size(app.trk_lsurf, 0, 0);
  wl_surface_commit(app.trk_surf);
  wl_display_roundtrip(app.dpy);
  wl_display_roundtrip(app.dpy);

  /* Brief wait (up to 35ms) for initial pointer enter before placing the lens. */
  uint64_t wait_start = now_ms();
  while (!app.has_pointer && !app.want_exit && now_ms() - wait_start < 35) {
    wl_display_dispatch_pending(app.dpy);
    wl_display_flush(app.dpy);
    struct pollfd pfd = { .fd = wl_display_get_fd(app.dpy), .events = POLLIN };
    if (poll(&pfd, 1, 10) > 0 && (pfd.revents & POLLIN)) wl_display_dispatch(app.dpy);
  }

  /* 2) Place lens in the non-overlapping dodge slot right from frame 1. */
  update_lens_target_position(&app, 1);

  app.lens_surf = wl_compositor_create_surface(app.comp);
  struct wl_region *empty_reg = wl_compositor_create_region(app.comp);
  wl_surface_set_input_region(app.lens_surf, empty_reg);
  wl_region_destroy(empty_reg);

  app.lens_lsurf = zwlr_layer_shell_v1_get_layer_surface(
      app.ls, app.lens_surf, target_out ? target_out->out : NULL,
      ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, "noctalia-magnifier");
  zwlr_layer_surface_v1_add_listener(app.lens_lsurf, &g_lens_ls_listener, &app);
  zwlr_layer_surface_v1_set_anchor(app.lens_lsurf,
      ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT);
  zwlr_layer_surface_v1_set_exclusive_zone(app.lens_lsurf, -1);
  zwlr_layer_surface_v1_set_keyboard_interactivity(app.lens_lsurf,
      ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_NONE);
  zwlr_layer_surface_v1_set_size(app.lens_lsurf, LENS_W, LENS_H);
  set_rounded_blur_region(&app, LENS_W, LENS_H, 20);
  apply_lens_margin(&app);
  wl_display_roundtrip(app.dpy);

  app.cap_dirty = 1;
  maybe_start_capture(&app);

  while (!app.want_exit && !heartbeat_expired(&app)) {
    if (wl_display_dispatch_pending(app.dpy) < 0 || app.want_exit) break;

    uint64_t now = now_ms();

    /* Advance smooth zoom animation */
    if (app.zoom_animating) {
      double t = (double)(now - app.zoom_anim_start) / LENS_ZOOM_ANIM_MS;
      if (t >= 1.0) {
        app.zoom = app.zoom_to;
        app.zoom_animating = 0;
        emit_state(&app, 1);
      } else {
        double e = 1.0 - pow(1.0 - t, 3.0);
        app.zoom = app.zoom_from + (app.zoom_to - app.zoom_from) * e;
      }
      update_lens_target_position(&app, 0);
      app.cap_dirty = 1;
      app.need_redraw = 1;
    }

    /* Advance smooth corner-dodge glide */
    if (app.pos_animating) {
      double t = (double)(now - app.pos_anim_start) / LENS_DODGE_ANIM_MS;
      if (t >= 1.0) {
        app.cur_lx = app.anim_to_x;
        app.cur_ly = app.anim_to_y;
        app.pos_animating = 0;
      } else {
        double e = 1.0 - pow(1.0 - t, 3.0);
        app.cur_lx = app.anim_from_x + (app.anim_to_x - app.anim_from_x) * e;
        app.cur_ly = app.anim_from_y + (app.anim_to_y - app.anim_from_y) * e;
      }
      apply_lens_margin(&app);
    }

    /* Key repeat */
    if (app.rep_sym && now >= app.rep_next_ms) {
      handle_keysym(&app, app.rep_sym, app.rep_mods);
      app.rep_next_ms = now + (uint64_t)(1000 / (app.rep_rate > 0 ? app.rep_rate : 25));
    }

    if (app.cap_dirty || (app.follow && now - app.last_cap_ms >= LENS_IDLE_MS)) {
      maybe_start_capture(&app);
    }

    if (app.need_redraw) {
      render_lens(&app);
    }

    emit_state(&app, 0);
    wl_display_flush(app.dpy);

    int timeout_ms = (app.zoom_animating || app.pos_animating) ? 7 :
                     (app.follow ? 16 : 60);
    struct pollfd pfd = { .fd = wl_display_get_fd(app.dpy), .events = POLLIN };
    int pr = poll(&pfd, 1, timeout_ms);
    if (pr < 0) { if (errno == EINTR) continue; break; }
    if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) break;
    if (pr > 0 && (pfd.revents & POLLIN)) {
      if (wl_display_dispatch(app.dpy) < 0) break;
    }
  }

  emit_state(&app, 1);
  if (app.pid_path[0]) unlink(app.pid_path);
  sc_frame_destroy(&app);
  if (app.frame_surf) cairo_surface_destroy(app.frame_surf);
  destroy_shm_buf(&app.cap_buf);
  destroy_shm_buf(&app.trk_buf);
  for (int i = 0; i < 3; i++) destroy_shm_buf(&app.lens_bufs[i]);
  if (app.lens_bg_effect) ext_background_effect_surface_v1_destroy(app.lens_bg_effect);
  if (app.lens_lsurf) zwlr_layer_surface_v1_destroy(app.lens_lsurf);
  if (app.lens_surf) wl_surface_destroy(app.lens_surf);
  if (app.trk_lsurf) zwlr_layer_surface_v1_destroy(app.trk_lsurf);
  if (app.trk_surf) wl_surface_destroy(app.trk_surf);
  if (app.bg_effect_mgr) ext_background_effect_manager_v1_destroy(app.bg_effect_mgr);
  if (app.cursor_dev) wp_cursor_shape_device_v1_destroy(app.cursor_dev);
  if (app.cursor_mgr) wp_cursor_shape_manager_v1_destroy(app.cursor_mgr);
  if (app.ptr) wl_pointer_destroy(app.ptr);
  if (app.kbd) wl_keyboard_destroy(app.kbd);
  if (app.seat) wl_seat_destroy(app.seat);
  if (app.xkb_state) xkb_state_unref(app.xkb_state);
  if (app.xkb_keymap) xkb_keymap_unref(app.xkb_keymap);
  if (app.xkb_ctx) xkb_context_unref(app.xkb_ctx);
  for (int i = 0; i < app.num_outputs; i++) {
    if (app.outputs[i].xdg_out) zxdg_output_v1_destroy(app.outputs[i].xdg_out);
    if (app.outputs[i].out) wl_output_destroy(app.outputs[i].out);
  }
  if (app.xdg_out_mgr) zxdg_output_manager_v1_destroy(app.xdg_out_mgr);
  if (app.sc_mgr) zwlr_screencopy_manager_v1_destroy(app.sc_mgr);
  if (app.ls) zwlr_layer_shell_v1_destroy(app.ls);
  if (app.shm) wl_shm_destroy(app.shm);
  if (app.comp) wl_compositor_destroy(app.comp);
  wl_display_disconnect(app.dpy);
  return 0;
}
