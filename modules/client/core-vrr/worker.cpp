// The embedded SDK worker and standalone tests use the same dispatcher.
// Only timing metadata enters the policy. It never owns a frame or a device.
#include "rpc.h"
#include "graph_rpc.h"
#include "../pacing.h"
#include "../provider_settings.h"
#include <cstdio>
#include <cstdlib>
#include <new>
#include <cstring>
#include <vector>
#include <type_traits>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include "../repair_planning.h"
extern "C" int m7_fsr_request(void *, const void *, size_t, void *, size_t);
#elif defined(__linux__)
#include "playout_rpc.h"
#include "playout_worker.h"
#endif

// The vendored PacedFrame deleter references FFmpeg even for timestamp-only
// frames. Refuse any accidental future transfer of a decoder-owned frame.
struct AVFrame;
extern "C" void av_frame_free(AVFrame **frame) {
  if (frame && *frame) std::abort();
}

extern "C" const M7PacingV1 *m7_get_pacing_v1();
extern "C" int m7_configure_pacing_v1(const M7SettingV1 *);

namespace {
using namespace VrrRpc;
static_assert(MaxPoints == Overlay::TimingGraphHistory::SnapshotPoints);

// The presenter's clock stays in the viewer. The worker can only consult
// the one correlation provided for the current commit or statistics call.
Clock correlation{};
int read_clock(uint64_t, M7CaptureClock *out) {
  *out = correlation.sample;
  return correlation.valid != 0;
}

struct Worker {
  const unsigned char *input = nullptr;
  void *output = nullptr;
  uint32_t interval = 0;

  template<class Input, class Output, class Handler>
  bool transact(Header h, Handler handle) {
    static_assert(std::is_trivially_copyable_v<Input> && std::is_trivially_copyable_v<Output>);
    Input in{};
    if (h.request != sizeof(in) || h.response != sizeof(Output)) return false;
    std::memcpy(&in, input, sizeof(in));
    Packet<Output> answer{h, {}};
    if (!handle(in, answer.value)) return false;
    answer.header.interval = interval;
    static_assert(sizeof(answer) == sizeof(h) + sizeof(Output));
    std::memcpy(output, &answer, sizeof(answer));
    return true;
  }

  const M7PacingV1 *api = m7_get_pacing_v1();
  Policy *policy = nullptr;
  Ack width = 2;
  const void *picture = nullptr;

  void close() {
    if (policy) api->close(policy);
    policy = nullptr;
    picture = nullptr;
    correlation = {};
  }
  ~Worker() { close(); }

  void snapshot(uint64_t now, Counters &out, char *text = nullptr, size_t size = 0,
                bool want_score = false) {
    api->snapshot(policy, now, &out.stats, text, size);
    M7PolicyStats effective{};
    effective.applied_us = UINT64_MAX;
    api->effective_plan(policy, &effective);
    out.hud.applied = effective.applied_us;
    out.hud.extra = effective.extra_us;
    // Adaptive snapshots have already advanced the score window to now.
    // Do not advance it speculatively on fixed-refresh or inactive paths.
    if (want_score || (out.stats.active && out.stats.goal_ppm))
      out.hud.score.valid = api->score(policy, now, &out.hud.score.stats);
    out.hud.repaint.score_valid = UINT32_MAX;
    api->repaint_stats(policy, &out.hud.repaint);
  }

  void capture(uint64_t now, const Clock &clock, bool window, Captured &out) {
    correlation = clock;
    out.valid = api->capture_stats_with_window(policy, now, &out.stats, window ? &out.window : nullptr);
  }

  void plan(const M7FrameMeta &frame, uint64_t decoded, uint64_t now,
            const M7TimingProposalV1 *proposal, Deadline &out) {
    out.target = api->plan_with_proposal(policy, &frame, decoded, now, &out.latch, proposal);
    out.slot = api->timed_slot(policy);
    out.can_recover = ml_pace_can_recover(policy);
  }

  bool dispatch(Header h, [[maybe_unused]] void *repair = nullptr) {
    if (h.version != Version) return false;
    switch (h.op) {
      case Op::Hello:
        return transact<Ack, Ack>(h, [this](Ack version, Ack &out) {
          if (version != Version || !m7_pacing_compatible(api) || !m7_pacing_has_timed_slot(api))
            return false;
          out = Version;
          return true;
        });
      case Op::Configure:
        return transact<Ack, Ack>(h, [this](Ack pixels, Ack &out) {
          if (pixels < 1 || pixels > 4) return false;
          width = pixels;
          out = 1;
          return true;
        });
      case Op::Open:
        return transact<Open, Ack>(h, [this](const Open &in, Ack &out) {
          if (policy) return false;
          // The native controller reads thread-local configuration during
          // open. Reapply this channel's setting even after a previous close.
          char value[] = {char('0' + width), 0};
          M7SettingV1 settings[] = {{"graph_line_width", value}, {}};
          if (m7_configure_pacing_v1(settings)) return false;
          policy = api->open(in.fps, in.refresh, in.adaptive, in.scheduled, in.vsync, in.options,
                             in.configured ? in.settings : nullptr);
          out = policy != nullptr;
          return true;
        });
#ifdef __linux__
      case Op::Playout:
        return transact<PlayoutRequest, PlayoutReply>(h, dispatch_playout);
#endif
      default:
        if (!policy) return false;
    }
    switch (h.op) {
      case Op::Close:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) { close(); return true; });
      case Op::Reset:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) { api->reset(policy); return true; });
      case Op::Plan:
        return transact<Plan, Deadline>(h, [this](const Plan &in, Deadline &out) {
          plan(in.frame, in.decoded, in.now, in.proposal.size ? &in.proposal : nullptr, out);
          return true;
        });
#ifdef _WIN32
      case Op::PlanRepair:
        return transact<RepairPlan, RepairDeadline>(h, [this, repair](const RepairPlan &in, RepairDeadline &out) {
          if (!repair || !in.repair.serial) return false;
          auto &d = out.repair;
          // A declined repair still needs exactly one ordinary VRR plan.
          const int ok = m7_fsr_request(repair, &in.repair, sizeof(in.repair), &d, sizeof(d));
          if (!ok) d = {};
          const auto proposal = m7_repair_proposal(ok ? !!(d.flags & RUN_REPAIR) : -1,
              d.phase, in.now, in.refresh, d.target, d.period);
          plan(in.frame, in.decoded, in.now, proposal.flags ? &proposal : nullptr, out.deadline);
          return true;
        });
#endif
      case Op::Prepared:
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          api->prepared(policy, t.a, t.b);
          return true;
        });
      case Op::Commit:
        return transact<Commit, Ack>(h, [this](const Commit &in, Ack &) {
          correlation = in.clock;
          api->commit(policy, in.id, in.submitted, in.success, in.latch, in.scheduled);
          const auto us = api->intended_interval(policy);
          interval = us <= 1000000 ? uint32_t(us) : 0;
          return true;
        });
      case Op::Feedback:
        return transact<Feedback, Ack>(h, [this](Feedback in, Ack &) {
          api->feedback(policy, in.id, in.qpc, in.refresh, in.count, in.observed);
          return true;
        });
      case Op::Displayed:
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          api->displayed(policy, t.a, t.b, t.c);
          return true;
        });
      case Op::Disjoint:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) { api->disjoint(policy); return true; });
      case Op::Reader:
        return transact<Ack, Ack>(h, [this](Ack enabled, Ack &) {
          api->capture_reader(policy, enabled ? read_clock : nullptr);
          return true;
        });
      case Op::Capture:
        return transact<Sample, Captured>(h, [this](const Sample &in, Captured &out) {
          capture(in.now, in.clock, in.window != 0, out);
          return true;
        });
#ifdef _WIN32
      case Op::Panel:
        return transact<PanelRequest, PanelReply>(h, [this](const PanelRequest &in, PanelReply &out) {
          if (in.formatted > 1 || in.graph > in.formatted) return false;
          auto &s = out.snapshot;
          if (in.formatted) snapshot(in.now, s.counters, s.text, sizeof(s.text), true);
          else snapshot(in.now, s.counters);
          capture(in.now, in.clock, in.formatted, out.capture);
          // The previous picture can still be in use on the HUD thread.
          // Never replace it on a timing poll or a text-only refresh.
          if (in.graph) {
            picture = api->capture_graph(policy, in.now);
            out.graph = picture != nullptr;
          }
          return true;
        });
#endif
      case Op::Counters:
        return transact<uint64_t, Counters>(h, [this](uint64_t now, Counters &out) {
          snapshot(now, out);
          return true;
        });
      case Op::Snapshot:
        return transact<uint64_t, Snapshot>(h, [this](uint64_t now, Snapshot &out) {
          snapshot(now, out.counters, out.text, sizeof(out.text));
          return true;
        });
      case Op::Points:
        return transact<History, Points>(h, [this](History in, Points &out) {
          if (in.capacity > MaxPoints) return false;
          out.count = api->points(policy, in.now, out.frames, unsigned(in.capacity));
          return out.count <= in.capacity;
        });
      case Op::Graph:
        return transact<uint64_t, Ack>(h, [this](uint64_t now, Ack &out) {
          picture = api->capture_graph(policy, now);
          out = picture != nullptr;
          return true;
        });
      case Op::Draw:
        return transact<Ack, GraphReply>(h, [this](Ack, GraphReply &out) {
          return capture_commands(api, picture, out);
        });
      case Op::Service:
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          api->gpu_service(policy, t.a, t.b, t.c);
          return true;
        });
      case Op::Horizon:
        return transact<uint64_t, uint64_t>(h, [this](uint64_t now, uint64_t &out) {
          out = api->queue_horizon(policy, now);
          return true;
        });
      case Op::Repaint:
        return transact<Ack, M7RepaintStats>(h, [this](Ack, M7RepaintStats &out) {
          out.score_valid = UINT32_MAX; // Unchanged means use the presenter's fallback.
          api->repaint_stats(policy, &out);
          return true;
        });
      case Op::Repair:
        return transact<Ack, Ack>(h, [this](Ack, Ack &out) {
          out = api->repair_needed(policy);
          return true;
        });
      case Op::Effective:
        return transact<Ack, M7PolicyStats>(h, [this](Ack, M7PolicyStats &out) {
          out.applied_us = UINT64_MAX;
          api->effective_plan(policy, &out);
          return true;
        });
      case Op::Score:
        return transact<uint64_t, Score>(h, [this](uint64_t now, Score &out) {
          out.valid = api->score(policy, now, &out.stats);
          return true;
        });
      case Op::Ready:
        return transact<Ready, Ack>(h, [this](const Ready &in, Ack &) {
          api->timed_ready(policy, in.id, in.decoded, in.ready, in.lead, in.observed);
          return true;
        });
      case Op::Interval:
        return transact<Ack, uint64_t>(h, [this](Ack, uint64_t &out) {
          out = api->intended_interval(policy);
          return true;
        });
      default:
        return false;
    }
  }
};
}

// The presenter can prefix a query with earlier notifications. Replay
// them in order before producing the one reply the presenter actually needs.
extern "C" void *m7_vrr_session() {
  return new (std::nothrow) Worker;
}
extern "C" void m7_vrr_destroy(void *session) { delete static_cast<Worker *>(session); }
static int request(void *session, void *repair, const unsigned char *bytes, size_t len,
                   void *out, size_t capacity) {
  auto *w = static_cast<Worker *>(session);
  Header h{};
  if (!w || len < sizeof(h)) return 0;
  std::memcpy(&h, bytes, sizeof(h));
  if ((h.op == Op::PlanRepair) != (repair != nullptr) ||
      h.version != Version || h.interval || h.pending > MaxPending ||
      sizeof(h) + h.pending + h.request != len || sizeof(h) + h.response != capacity) return 0;
  w->interval = 0;
  const auto *p = bytes + sizeof(h);
  const auto *end = p + h.pending;
  while (p < end) {
    Header event{};
    if (size_t(end - p) < sizeof(event)) return 0;
    std::memcpy(&event, p, sizeof(event));
    p += sizeof(event);
    if (event.pending || event.interval || event.request > size_t(end - p) ||
        event.response != sizeof(Ack)) return 0;
    switch (event.op) {
      case Op::Prepared: case Op::Commit: case Op::Feedback: case Op::Displayed:
      case Op::Service: case Op::Ready: break;
      default: return 0;
    }
    Packet<Ack> discarded{};
    w->input = p;
    w->output = &discarded;
    if (!w->dispatch(event)) return 0;
    p += event.request;
  }
  w->input = p;
  w->output = out;
  return w->dispatch(h, repair);
}

extern "C" int m7_vrr_request(void *session, const unsigned char *bytes, size_t len,
                               void *out, size_t capacity) {
  return request(session, nullptr, bytes, len, out, capacity);
}
#ifdef _WIN32
extern "C" int m7_vrr_plan_repair(void *session, void *repair, const unsigned char *bytes,
                                  size_t len, void *out, size_t capacity) {
  return repair && request(session, repair, bytes, len, out, capacity);
}
#endif

#ifndef M7_EMBEDDED
int main() {
#ifdef _WIN32
  if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0) return 1;
#endif
  Worker worker;
  Header header{};
  while (std::fread(&header, sizeof(header), 1, stdin) == 1) {
    if (header.pending > MaxPending || header.request > 4194304 || header.response > 4194304) return 1;
    std::vector<unsigned char> in(sizeof(header) + header.pending + header.request);
    std::vector<unsigned char> out(sizeof(header) + header.response);
    std::memcpy(in.data(), &header, sizeof(header));
    if (std::fread(in.data()+sizeof(header), in.size()-sizeof(header), 1, stdin) != 1 ||
        !m7_vrr_request(&worker, in.data(), in.size(), out.data(), out.size()) ||
        std::fwrite(out.data(), out.size(), 1, stdout) != 1 || std::fflush(stdout)) return 1;
  }
  return std::feof(stdin) ? 0 : 1;
}
#endif
