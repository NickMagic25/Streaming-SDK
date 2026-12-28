#pragma once
// The isolated executable and the explicit native provider share the same
// policy. This file is never compiled into the presenter broker.
#include "wire.h"
#include "playout.h"

typedef struct {
  RepairClock clock;
#ifdef _WIN32
  Cadence timing;
#else
  uint32_t last, decode[8], draw[REPAIR_WINDOW], cursor;
#endif
} RepairPolicy;

#ifndef _WIN32
// Recent completed GPU commands, not CPU recording time. Let missing
// samples age out and ignore single spikes without waiting for a fence.
static void gpu_budget(RepairPolicy *p, const RepairRequest *r) {
  uint64_t decode = r->gpu_decode;
  uint64_t draw = r->gpu_draw;
  p->decode[p->cursor % 8] = decode > M7_REPAIR_AGE_US ? M7_REPAIR_AGE_US : (uint32_t)decode;
  p->draw[p->cursor % REPAIR_WINDOW] = draw > M7_REPAIR_AGE_US ? M7_REPAIR_AGE_US : (uint32_t)draw;
  ++p->cursor;
  uint32_t sorted[8];
  unsigned n = 0;
  for (unsigned i=0; i<8; ++i) {
    if (!p->decode[i]) continue;
    unsigned j = n++;
    while (j && sorted[j-1] > p->decode[i]) { sorted[j] = sorted[j-1]; --j; }
    sorted[j] = p->decode[i];
  }
  p->clock.gpu_decode_us = n >= 4 ? sorted[(n*3-1)/4] : 0;
  // Most draws can be cheap originals while the occasional repair is
  // expensive. Remember the peak for one fit window, plus 0.5 ms of
  // submission headroom. Never wait to measure the current picture.
  uint32_t peak = 0;
  for (unsigned i=0; i<REPAIR_WINDOW; ++i)
    if (p->draw[i] > peak) peak = p->draw[i];
  p->clock.gpu_draw_us = peak && n >= 4 ? peak+500 : 0;
}

// Only predict after several ordinary, consecutive frames. The oldest
// reference is the immediately preceding real picture, never a prediction.
static void stall_plan(const RepairClock *c, uint32_t gap, uint32_t refresh,
                       RepairDecision *out) {
  if (refresh < 6000 || refresh > 9000 || c->count < REPAIR_RECOVERY ||
      c->lost || gap < 720 || gap > 1710) return;
  const unsigned end = c->count-1;
  uint32_t average = (c->history[end].rtp-c->history[end-5].rtp)/5;
  if (average < 765 || average > 1575 ||
      gap*4 < average*3 || gap*4 > average*5) return;
  // Stay within 3/4 of the displacement and below one 120 Hz step.
  // Leave room for a real picture that arrives just after the decision.
  uint32_t ticks = gap*3/4;
  if (ticks > 740) ticks = 740;
  if (c->target && (int32_t)(c->phase-c->history[end].rtp) > (int32_t)ticks-450) return;
  out->stall_ticks = ticks;
}

#endif

static void repair_decision(RepairPolicy *p, const RepairRequest *r, RepairDecision *out) {
  if (r->flags & RX_RESET) *p = (RepairPolicy){0};
  uint32_t margin = r->flags & RX_LARGE ? 4000 : 2000;
  p->clock.overlap_us = r->overlap;
#ifdef _WIN32
  if (!(r->flags & RX_SCHEDULE)) {
    uint32_t last = p->timing.last.tags[1];
    uint32_t phase = 0;
    int candidate = repair_candidate(&p->timing, r->epoch, r->id, &r->frame, r->threshold, &phase);
    if (!r->previous) {
      p->timing.count = p->timing.cursor = 0;
      return;
    }
    out->flags = COPY_ORIGINAL;
    if (candidate) {
      out->flags |= CANDIDATE;
      if (repair_has_time(r->previous, r->now, phase-last, margin)) {
        out->flags |= RUN_REPAIR;
        out->phase = phase;
      }
    }
    return;
  }
  RepairSlot slot = repair_slot(&p->clock, r->epoch, r->id, &r->frame, r->decoded,
      r->now, r->previous, r->refresh, r->threshold, margin);
  p->timing.last = r->frame;
#else
  uint32_t gap = r->frame.tags[1] - p->last;
  p->last = r->frame.tags[1];
  p->clock.async_uhd = !!(r->flags & RX_ASYNC_UHD);
  p->clock.handoff_us = r->handoff;
  if (p->clock.async_uhd) gpu_budget(p, r);
  else p->clock.gpu_decode_us = p->clock.gpu_draw_us = 0;
  p->clock.elastic = !!(r->flags & RX_STALL);
  uint32_t prior_loss = p->clock.lost;
  if (p->clock.async_uhd && p->clock.count && r->frame.tags[2] &&
      p->clock.epoch == r->epoch && p->clock.sequence+1 == r->frame.tags[0] &&
      gap >= 1800 && gap <= 9000) out->flags |= LONG_GAP;
  if (p->clock.gpu_draw_us > margin) margin = p->clock.gpu_draw_us;
  RepairSlot slot = repair_slot_impl(&p->clock, r->epoch, r->id, &r->frame, r->decoded,
      r->now, r->previous, r->refresh, r->threshold,
      margin, r->flags & RX_ADAPTIVE ? REPAIR_ADAPTIVE : REPAIR_FIXED);
  if (r->flags & RX_OBSERVE) {
    // No virtual deadline or reconstructed phase may survive a bypass.
    slot = (RepairSlot){0};
    p->clock.target = p->clock.tail = p->clock.spike_remaining = 0;
    p->clock.phase = p->clock.shown = p->last;
    p->clock.original_offset_us = p->clock.rounding = 0;
    p->clock.quality = (RepairQuality){0};
    p->clock.adaptive_remaining = 0;
  }
  if ((r->flags & RX_EARLIEST) && slot.target)
    out->earliest = repair_gpu_ready(&p->clock, r->now, margin, slot.run);
  if ((r->flags & RX_STALL) && !prior_loss)
    stall_plan(&p->clock, gap, r->refresh, out);
#endif
  out->target = slot.target;
  out->period = slot.period;
  if (slot.candidate) out->flags |= CANDIDATE;
  if (!p->clock.tail && p->clock.count < repair_warmup(&p->clock)) return;
  out->flags |= COPY_ORIGINAL;
  if (slot.run) {
    out->flags |= RUN_REPAIR;
    out->phase = slot.phase;
  }
}
