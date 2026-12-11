#ifndef MAGNIFIER_LENS_LOGIC_H
#define MAGNIFIER_LENS_LOGIC_H

#include <math.h>

enum {
  LENS_MODE_DODGE = 0,
  LENS_MODE_FOLLOW = 1,
};

enum {
  LENS_SLOT_TOP_RIGHT = 0,
  LENS_SLOT_TOP_LEFT = 1,
  LENS_SLOT_BOTTOM_LEFT = 2,
  LENS_SLOT_BOTTOM_RIGHT = 3,
};

typedef struct {
  int x;
  int y;
  int w;
  int h;
} LensRect;

static inline int lens_clamp_i(int v, int lo, int hi) {
  if (hi < lo) return lo;
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

static inline double lens_clamp_d(double v, double lo, double hi) {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

static inline int lens_round_i(double v) {
  return (int)floor(v + 0.5);
}

static inline int lens_rects_overlap(LensRect a, LensRect b, int pad) {
  return (a.x < b.x + b.w + pad) && (a.x + a.w + pad > b.x) &&
         (a.y < b.y + b.h + pad) && (a.y + a.h + pad > b.y);
}

/* Compute an aspect-ratio-locked source viewport inside [0, 0, ow, oh]. */
static inline LensRect lens_compute_viewport(double cx, double cy, double zoom,
                                             int ow, int oh,
                                             int view_w, int view_h) {
  LensRect vp = {0, 0, 1, 1};
  if (ow <= 0 || oh <= 0 || view_w <= 0 || view_h <= 0) return vp;
  zoom = lens_clamp_d(zoom, 1.0, 12.0);
  int vw = lens_clamp_i(lens_round_i((double)view_w / zoom), 24, ow);
  int vh = lens_clamp_i(lens_round_i((double)vw * (double)view_h / (double)view_w), 16, oh);
  if (vw > ow) vw = ow;
  if (vh > oh) vh = oh;
  int vx = lens_clamp_i(lens_round_i(cx - (double)vw * 0.5), 0, ow - vw);
  int vy = lens_clamp_i(lens_round_i(cy - (double)vh * 0.5), 0, oh - vh);
  vp.x = vx;
  vp.y = vy;
  vp.w = vw;
  vp.h = vh;
  return vp;
}

static inline LensRect lens_slot_rect(int slot, int ow, int oh,
                                      int lw, int lh,
                                      int edge, int top_safe) {
  int left_x = edge;
  int right_x = ow - lw - edge;
  if (right_x < left_x) right_x = left_x;
  int top_y = top_safe;
  int bot_y = oh - lh - edge;
  if (bot_y < top_y) bot_y = top_y;
  LensRect r = {right_x, top_y, lw, lh};
  switch (slot) {
    case LENS_SLOT_TOP_LEFT:     r.x = left_x;  r.y = top_y; break;
    case LENS_SLOT_BOTTOM_LEFT:  r.x = left_x;  r.y = bot_y; break;
    case LENS_SLOT_BOTTOM_RIGHT: r.x = right_x; r.y = bot_y; break;
    case LENS_SLOT_TOP_RIGHT:
    default:                     r.x = right_x; r.y = top_y; break;
  }
  return r;
}

/* Choose a corner slot with hysteresis so the lens stays calm near the midline
 * and never overlaps the capture viewport (preventing mirror-in-mirror). */
static inline int lens_choose_dodge_slot(int cur_slot, double cx, double cy,
                                         LensRect vp, int ow, int oh,
                                         int lw, int lh,
                                         int edge, int top_safe) {
  const int safe_pad = 32;
  const int hyst = 90;
  LensRect cur = lens_slot_rect(cur_slot, ow, oh, lw, lh, edge, top_safe);
  int cur_blocked = lens_rects_overlap(cur, vp, safe_pad);
  int cur_is_right = (cur_slot == LENS_SLOT_TOP_RIGHT || cur_slot == LENS_SLOT_BOTTOM_RIGHT);
  int cur_is_top = (cur_slot == LENS_SLOT_TOP_RIGHT || cur_slot == LENS_SLOT_TOP_LEFT);

  /* Keep the current top slot unless the cursor crossed the hysteresis line
   * into the current half or the viewport actually encroaches on the lens. */
  if (!cur_blocked && cur_is_top) {
    if (cur_is_right && cx < (double)ow * 0.5 + (double)hyst) return cur_slot;
    if (!cur_is_right && cx > (double)ow * 0.5 - (double)hyst) return cur_slot;
  }

  int best_slot = cur_slot;
  double best_score = -1e18;
  /* Prefer top corners over bottom corners when equally safe. */
  const int order[4] = {
    LENS_SLOT_TOP_RIGHT, LENS_SLOT_TOP_LEFT,
    LENS_SLOT_BOTTOM_RIGHT, LENS_SLOT_BOTTOM_LEFT
  };
  for (int i = 0; i < 4; i++) {
    int s = order[i];
    LensRect sr = lens_slot_rect(s, ow, oh, lw, lh, edge, top_safe);
    int overlap = lens_rects_overlap(sr, vp, safe_pad);
    double scx = (double)sr.x + (double)sr.w * 0.5;
    double scy = (double)sr.y + (double)sr.h * 0.5;
    double dx = cx - scx;
    double dy = cy - scy;
    double dist2 = dx * dx + dy * dy;
    double score = dist2;
    if (!overlap) score += 1e12;
    if (s == LENS_SLOT_TOP_RIGHT || s == LENS_SLOT_TOP_LEFT) score += 1e8;
    if (s == cur_slot) score += 2e7;
    if (score > best_score) {
      best_score = score;
      best_slot = s;
    }
  }
  (void)cur_is_top;
  return best_slot;
}

/* Choose a cursor-adjacent position that stays completely outside `vp` + gap,
 * falling back to opposite-corner dodge when the viewport is too large to fit. */
static inline LensRect lens_choose_follow_rect(int cur_slot, double cx, double cy,
                                               LensRect vp, int ow, int oh,
                                               int lw, int lh,
                                               int edge, int top_safe) {
  const int gap = 16;
  int min_x = edge;
  int max_x = ow - lw - edge;
  int min_y = top_safe;
  int max_y = oh - lh - edge;
  if (max_x < min_x) max_x = min_x;
  if (max_y < min_y) max_y = min_y;

  int pref_x = lens_clamp_i(lens_round_i(cx - (double)lw * 0.5), min_x, max_x);
  int pref_y = lens_clamp_i(lens_round_i(cy - (double)lh * 0.5), min_y, max_y);

  LensRect cands[4] = {
    { lens_clamp_i(vp.x + vp.w + gap, min_x, max_x), pref_y, lw, lh },         /* right of vp */
    { lens_clamp_i(vp.x - gap - lw, min_x, max_x), pref_y, lw, lh },           /* left of vp */
    { pref_x, lens_clamp_i(vp.y + vp.h + gap, min_y, max_y), lw, lh },         /* below vp */
    { pref_x, lens_clamp_i(vp.y - gap - lh, min_y, max_y), lw, lh },           /* above vp */
  };

  int found = 0;
  LensRect best = cands[0];
  double best_dist = 1e18;
  for (int i = 0; i < 4; i++) {
    if (lens_rects_overlap(cands[i], vp, gap - 2)) continue;
    double rx = (double)cands[i].x + (double)lw * 0.5;
    double ry = (double)cands[i].y + (double)lh * 0.5;
    double d = (rx - cx) * (rx - cx) + (ry - cy) * (ry - cy);
    if (!found || d < best_dist) {
      found = 1;
      best_dist = d;
      best = cands[i];
    }
  }
  if (found) return best;

  int fallback = lens_choose_dodge_slot(cur_slot, cx, cy, vp, ow, oh, lw, lh, edge, top_safe);
  return lens_slot_rect(fallback, ow, oh, lw, lh, edge, top_safe);
}

#endif /* MAGNIFIER_LENS_LOGIC_H */
