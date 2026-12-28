#pragma once
#include "wire.h"
#include "../repair_budget.h"
#include "../repair_provider.h"
#ifdef M7_REPAIR_BROKER
#include "../sdk_worker.h"
#ifdef _WIN32
#include "../dxgi_planning.h"
#endif
#else
#include "policy.h"
#endif

typedef struct {
#ifdef M7_REPAIR_BROKER
  void *worker;
#else
  RepairPolicy policy;
#endif
  uint32_t serial, pending_reset, retained, epoch, sequence, rtp, hdr;
  uint64_t id;
} RepairControl;

static void close_control(RepairControl *control) {
#ifdef M7_REPAIR_BROKER
  if (control->worker) m7_sdk_stop(control->worker);
  control->worker = NULL;
#else
  (void)control;
#endif
}

static void reset_control(RepairControl *control) {
  control->pending_reset = 1;
  control->retained = 0;
  control->rtp = 0;
}

// Keep host-side safety checks independent of the worker's cadence algorithm.
// Time may only be proposed inside the current frame's bounded budget. Pixel
// commands use the host's two consecutive originals and built-in shaders.
static int valid_decision(const RepairControl *c, const RepairRequest *r, const RepairDecision *d) {
  if (d->abi != REPAIR_WIRE_V1 || d->serial != r->serial ||
      d->flags & ~(COPY_ORIGINAL | RUN_REPAIR | CANDIDATE | LONG_GAP)) return 0;
  if (d->target) {
    uint64_t received = r->frame.receive_us && r->frame.receive_us <= r->frame.reassembled_us ?
        r->frame.receive_us : r->frame.reassembled_us;
    if (!(r->flags & RX_SCHEDULE) || r->flags & RX_OBSERVE ||
        !d->period || d->period > M7_REPAIR_AGE_US || d->target <= r->previous ||
        d->target < r->now || d->target-r->now > M7_REPAIR_AGE_US || d->target < received ||
        d->target-received > M7_REPAIR_AGE_US) return 0;
  } else if (d->period) return 0;
  if (d->earliest && (!(r->flags & RX_EARLIEST) || d->earliest < r->now ||
                       d->earliest > d->target)) return 0;
  uint32_t gap = r->frame.tags[1] - c->rtp;
  int continuous = !c->pending_reset && c->serial > 1 && c->epoch == r->epoch && c->id+1 == r->id &&
      c->sequence+1 == r->frame.tags[0] && c->hdr == r->frame.tags[3] &&
      r->frame.tags[2] && !r->frame.lost_packets;
  if (d->stall_ticks && (!continuous || !(r->flags & RX_STALL) || gap < 720 || gap > 1710 ||
                         d->stall_ticks > 740 || d->stall_ticks*4 > gap*3)) return 0;
  if (!(d->flags & RUN_REPAIR)) return !d->phase;
  uint32_t offset = d->phase - c->rtp;
  return (d->flags & COPY_ORIGINAL) && c->retained && continuous &&
      (!(r->flags & RX_SCHEDULE) || d->target) &&
      gap && gap <= 4500 && offset <= 5625 && offset*2 >= gap && offset*4 <= gap*5;
}

enum RepairSurface { REPAIR_OPENGL, REPAIR_VULKAN, REPAIR_DXGI_NEW, REPAIR_DXGI_READY };

// Copy just the timing fields used by the policy. Never serialize an open
// request, frame, or scheduling extension containing a process-local address.
static int decide(RepairControl *c, const M7RepairFrameV1 *f, uint32_t threshold,
                  int width, int height, enum RepairSurface surface, RepairDecision *d) {
  const M7FrameMeta *m = f->frame;
  RepairRequest r = {
    .abi=REPAIR_WIRE_V1, .serial=++c->serial, .epoch=f->epoch, .threshold=threshold,
    .id=f->id, .now=f->now_us, .previous=f->previous_target_us,
    .frame={.tags={m->tags[0], m->tags[1], m->tags[2], m->tags[3]},
            .receive_us=m->receive_us, .reassembled_us=m->reassembled_us,
            .decode_submit_us=m->decode_submit_us, .lost_packets=m->lost_packets}
  };
  if (c->pending_reset) r.flags |= RX_RESET;
  if (width > 1920 || height > 1080) r.flags |= RX_LARGE;
  M7RepairScheduleV1 *s = f->size >= sizeof(*f) ? f->schedule : NULL;
  if (s) {
    r.flags |= RX_SCHEDULE;
    r.refresh = s->refresh_us;
    r.decoded = s->decoded_us;
  }
#ifdef _WIN32
  (void)surface;
  if (s && f->size >= sizeof(M7DxgiRepairFrameV1))
    r.overlap = ((const M7DxgiRepairFrameV1 *)f)->overlap_us;
#else
  const M7GpuRepairFrameV1 *gpu = f->size >= sizeof(M7GpuRepairFrameV1) ?
      (const M7GpuRepairFrameV1 *)f : NULL;
  M7StallPlanV1 *stall = NULL;
  if (gpu && gpu->earliest_us) r.flags |= RX_EARLIEST;
  if (f->size >= sizeof(M7WaylandRepairFrameV1) && ((const M7WaylandRepairFrameV1 *)f)->adaptive) {
    r.flags |= RX_ADAPTIVE;
    if (gpu) {
      r.overlap = gpu->overlap_us;
      r.handoff = gpu->handoff_us;
    }
    if (surface == REPAIR_VULKAN && (uint64_t)width*height >= 3840*2160) {
      r.flags |= RX_ASYNC_UHD;
      if (gpu) {
        r.gpu_decode = gpu->gpu_decode_us;
        r.gpu_draw = gpu->gpu_draw_us;
      }
      if (f->size >= sizeof(M7StallRepairFrameV1))
        stall = ((const M7StallRepairFrameV1 *)f)->stall;
      if (stall) r.flags |= RX_STALL;
    }
    if (surface == REPAIR_VULKAN && f->size >= sizeof(M7AdaptiveRepairFrameV1) &&
        ((const M7AdaptiveRepairFrameV1 *)f)->observe_only) r.flags |= RX_OBSERVE;
  }
#endif
#ifdef M7_REPAIR_BROKER
  int status = -1;
  if (c->worker && r.serial) {
#ifdef _WIN32
    // A texture allocation can still fail on the first copy or after a
    // resize. Keep planning after that copy until the resources are ready.
    const M7DxgiBatch *batch = f->size == sizeof(M7DxgiBatch) ? (const M7DxgiBatch *)f : NULL;
    if (batch && batch->run && surface == REPAIR_DXGI_READY)
      status = batch->run(batch, c->worker, &r, d);
    else
#endif
      status = m7_sdk_call(c->worker, &r, sizeof(r), d, sizeof(*d));
  }
  if (status) {
    close_control(c);
    return 0;
  }
#else
  *d = (RepairDecision){.abi=r.abi, .serial=r.serial};
  repair_decision(&c->policy, &r, d);
#endif
  if (!valid_decision(c, &r, d)) {
    close_control(c);
    return 0;
  }
  if (s) {
    s->target_us = d->target;
    s->source_period_us = d->period;
  }
#ifndef _WIN32
  if (gpu && gpu->earliest_us) *gpu->earliest_us = d->earliest;
  if (stall && d->stall_ticks) {
    stall->wait_us = 10000;
    stall->fraction = 1.f + (float)d->stall_ticks / (m->tags[1]-c->rtp);
  }
#endif
  c->pending_reset = 0;
  c->retained = (d->flags & COPY_ORIGINAL) && m->tags[2] && !m->lost_packets;
  c->id = f->id;
  c->epoch = f->epoch;
  c->sequence = m->tags[0];
  c->rtp = m->tags[1];
  c->hdr = m->tags[3];
  return 1;
}
