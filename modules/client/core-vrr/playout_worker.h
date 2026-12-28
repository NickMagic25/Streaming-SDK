#pragma once
#include "playout_rpc.h"

extern "C" {
uint64_t m7_vrr_deadline_v1(const M7WholeTiming *, unsigned, uint64_t, uint64_t, uint64_t, unsigned, unsigned);
uint64_t m7_vrr_playout_v1(M7Playout *, const M7WholeTiming *, uint64_t);
uint64_t m7_vrr_playout_v2(M7FifoClock *, const M7WholeTiming *, uint64_t, uint64_t);
uint64_t m7_vrr_playout_v3(M7FifoClock *, M7FifoBuffer *, const M7WholeTiming *,
                           uint64_t, uint64_t, uint64_t, unsigned, unsigned);
uint64_t m7_vrr_playout_v4(M7AdaptiveFifo *, const M7WholeTiming *, uint64_t, uint64_t, unsigned, unsigned);
uint64_t m7_vrr_playout_v5(M7AdaptiveFifo *, M7FifoControl *, const M7WholeTiming *, const M7FifoWindow *, uint64_t);
uint64_t m7_vrr_playout_v6(M7AdaptiveFifo *, M7FifoControl *, const M7WholeTiming *, const M7FifoWindow *, uint64_t, uint64_t);
uint64_t m7_vrr_playout_v6_smooth(M7AdaptiveFifo *, M7FifoControl *, const M7WholeTiming *, const M7FifoWindow *, uint64_t, uint64_t);
}

static bool dispatch_playout(const PlayoutRequest &q, PlayoutReply &r) {
  const auto *s = &q.timing;
  const auto *w = &q.window;
  auto fifo = q.fifo;
  auto buffer = q.buffer;
  auto clock = q.adaptive;
  auto control = q.control;
  r = {};
  switch (q.op) {
    case PlayoutOp::Deadline:
      if (!w->refresh || q.kind > M7_SLOT_RELEASE) return false;
      r.due = m7_vrr_deadline_v1(s, q.kind, q.target, q.now, q.motion, w->refresh, w->tolerance);
      return true;
    case PlayoutOp::Cursor:
      r.due = m7_vrr_playout_v1(&fifo.cursor, s, q.now);
      break;
    case PlayoutOp::Fifo:
      r.due = m7_vrr_playout_v2(&fifo, s, q.now, q.hold);
      break;
    case PlayoutOp::Buffered:
      r.due = m7_vrr_playout_v3(&fifo, &buffer, s, q.now, q.hold, q.extra, w->refresh, w->tolerance);
      r.reset = buffer.epoch != q.buffer.epoch || buffer.block != q.buffer.block ||
                buffer.peak != q.buffer.peak || buffer.second != q.buffer.second ||
                buffer.previous != q.buffer.previous;
      r.offset = buffer.offset;
      break;
    case PlayoutOp::Adaptive:
      r.due = m7_vrr_playout_v4(&clock, s, q.now, w->limit, w->refresh, w->tolerance);
      break;
    case PlayoutOp::Predictive:
      r.due = m7_vrr_playout_v5(&clock, &control, s, w, q.now);
      break;
    case PlayoutOp::AtAge:
      r.due = m7_vrr_playout_v6(&clock, &control, s, w, q.now, q.age);
      break;
    case PlayoutOp::Smooth:
      r.due = m7_vrr_playout_v6_smooth(&clock, &control, s, w, q.now, q.age);
      break;
    default:
      return false;
  }
  if (q.op <= PlayoutOp::Buffered) {
    r.base = fifo.cursor.deadline;
    r.remainder = fifo.cursor.remainder;
    r.room = fifo.room;
    r.recover = fifo.recover;
    r.ticks = fifo.ticks;
  } else {
    r.reset = clock.samples != q.adaptive.samples || clock.count != q.adaptive.count ||
              clock.peak != q.adaptive.peak || clock.previous != q.adaptive.previous ||
              control.flip != q.control.flip || control.interval != q.control.interval ||
              control.completed != q.control.completed || control.service != q.control.service ||
              control.lead != q.control.lead || control.pressure != q.control.pressure;
    r.interval = clock.interval;
    r.age = clock.age;
    r.arrival = control.arrival;
    r.rate = control.rate;
    r.scan = control.scan;
    r.early = control.early;
    r.peak = control.peak;
    r.count = control.count;
  }
  return true;
}
