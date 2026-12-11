#define CURSOR_TRACK_HEARTBEAT_TEST
#include "../tools/cursor-track/cursor-track.c"
#include "../tools/cursor-track/lens_logic.h"
#include <assert.h>

static void touch_at(const char *path, time_t t) {
  int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
  assert(fd >= 0); assert(write(fd, "1", 1) == 1); assert(close(fd) == 0);
  struct timespec times[2] = { { .tv_sec = t }, { .tv_sec = t } };
  assert(utimensat(AT_FDCWD, path, times, 0) == 0);
}

static void test_lease(void) {
  char dir[] = "/tmp/desktop-polish-lease-XXXXXX";
  assert(mkdtemp(dir) != NULL);
  assert(strncmp(dir, "/tmp/desktop-polish-lease-", 26) == 0);
  char output[256], heartbeat[256];
  assert(snprintf(output, sizeof output, "%s/cursor.pos", dir) > 0);
  assert(snprintf(heartbeat, sizeof heartbeat, "%s/heartbeat.txt", dir) > 0);
  const time_t now = 1700000100;
  touch_at(output, now); touch_at(heartbeat, now);
  assert(tracker_should_exit(output, heartbeat, now, now - 10) == 0);
  assert(tracker_should_exit(output, heartbeat, now + 2, now - 10) == 0);
  assert(tracker_should_exit(output, heartbeat, now + 3, now - 10) == 1);
  assert(tracker_should_exit(output, NULL, now, now - 7201) == 1);
  assert(tracker_should_exit(output, NULL, now, now - 10) == 0);
  assert(unlink(heartbeat) == 0);
  /* Even repeated busy-event turns see a removed lease immediately. */
  for (int i = 0; i < 1000; i++)
    assert(tracker_should_exit(output, heartbeat, now, now - 10) == 1);
  assert(tracker_should_exit(NULL, heartbeat, now, now) == 1);
  touch_at(heartbeat, now + 20);
  assert(tracker_should_exit(output, heartbeat, now, now - 10) == 0);
  assert(unlink(output) == 0);
  assert(tracker_should_exit(output, heartbeat, now, now - 10) == 1);
  touch_at(output, now);
  assert(unlink(heartbeat) == 0); assert(mkdir(heartbeat, 0700) == 0);
  assert(tracker_should_exit(output, heartbeat, now, now - 10) == 1);
  assert(rmdir(heartbeat) == 0);
  assert(unlink(output) == 0); assert(rmdir(dir) == 0);
}

static void test_lens_logic(void) {
  const int ow = 1920, oh = 1080;
  const int vw_canvas = 536, vh_canvas = 332;
  const int lw = 560, lh = 432;
  const int edge = 20, top_safe = 54;

  /* 1) Aspect ratio preserved across zoom levels & viewport stays inside screen. */
  const double zooms[] = {1.0, 1.25, 2.0, 3.5, 8.0, 12.0};
  for (size_t i = 0; i < sizeof zooms / sizeof zooms[0]; i++) {
    LensRect vp = lens_compute_viewport(1915, 5, zooms[i], ow, oh, vw_canvas, vh_canvas);
    assert(vp.x >= 0 && vp.y >= 0 && vp.x + vp.w <= ow && vp.y + vp.h <= oh);
    double r_vp = (double)vp.w / (double)vp.h;
    double r_can = (double)vw_canvas / (double)vh_canvas;
    assert(fabs(r_vp - r_can) < 0.06);
  }

  /* 2) Smart dodge moves lens to opposite corner so right side is 100% inspectable. */
  LensRect vp_right = lens_compute_viewport(1860, 120, 2.0, ow, oh, vw_canvas, vh_canvas);
  int slot_r = lens_choose_dodge_slot(LENS_SLOT_TOP_RIGHT, 1860, 120, vp_right, ow, oh, lw, lh, edge, top_safe);
  assert(slot_r == LENS_SLOT_TOP_LEFT || slot_r == LENS_SLOT_BOTTOM_LEFT);
  LensRect r_dodge = lens_slot_rect(slot_r, ow, oh, lw, lh, edge, top_safe);
  assert(!lens_rects_overlap(r_dodge, vp_right, 0));

  /* 3) Hysteresis keeps top-right stable slightly past center, flips once cursor moves well right. */
  LensRect vp_mid = lens_compute_viewport(1000, 300, 2.0, ow, oh, vw_canvas, vh_canvas);
  int slot_mid = lens_choose_dodge_slot(LENS_SLOT_TOP_RIGHT, 1000, 300, vp_mid, ow, oh, lw, lh, edge, top_safe);
  assert(slot_mid == LENS_SLOT_TOP_RIGHT);

  /* 4) Across every grid point & zoom level, smart dodge never overlaps the capture viewport. */
  for (size_t zi = 0; zi < sizeof zooms / sizeof zooms[0]; zi++) {
    int cur = LENS_SLOT_TOP_RIGHT;
    for (int cx = 0; cx <= ow; cx += 160) {
      for (int cy = 0; cy <= oh; cy += 180) {
        LensRect vp = lens_compute_viewport(cx, cy, zooms[zi], ow, oh, vw_canvas, vh_canvas);
        cur = lens_choose_dodge_slot(cur, cx, cy, vp, ow, oh, lw, lh, edge, top_safe);
        LensRect lr = lens_slot_rect(cur, ow, oh, lw, lh, edge, top_safe);
        assert(!lens_rects_overlap(lr, vp, 0));
      }
    }
  }

  /* 5) Follow-beside-cursor mode never overlaps the capture viewport (zero mirror-in-mirror). */
  for (size_t zi = 0; zi < sizeof zooms / sizeof zooms[0]; zi++) {
    for (int cx = 40; cx < ow; cx += 240) {
      for (int cy = 60; cy < oh; cy += 220) {
        LensRect vp = lens_compute_viewport(cx, cy, zooms[zi], ow, oh, vw_canvas, vh_canvas);
        LensRect fr = lens_choose_follow_rect(LENS_SLOT_TOP_RIGHT, cx, cy, vp, ow, oh, lw, lh, edge, top_safe);
        assert(fr.x >= edge && fr.y >= top_safe && fr.x + fr.w <= ow - edge && fr.y + fr.h <= oh - edge);
        assert(!lens_rects_overlap(fr, vp, 0));
      }
    }
  }
}

int main(void) {
  test_lease();
  test_lens_logic();
  puts("PASS: tracker lease + smart dodge/follow geometry invariants (no Wayland connection)");
  return 0;
}
