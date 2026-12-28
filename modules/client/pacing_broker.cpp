// Trusted adapter for core.vrr. The viewer owns all function pointers, the
// clock reader and the HUD canvas. The worker sees only bounded value records.
#include "pacing_broker.h"
#include "provider_settings.h"
#include "sdk_worker.h"
#include "core-vrr/rpc.h"
#include "core-vrr/graph_rpc.h"
#include "qt-vrr/app/streaming/video/ffmpeg-renderers/pacer/vrr/scheduledlead.h"
#include "repair_budget.h"
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <type_traits>
#ifdef __linux__
#include "core-vrr/playout_rpc.h"
#elif defined(_WIN32)
#include "dxgi_planning.h"
#endif

namespace {
using namespace VrrRpc;

// As in pacing_loader.c, the API has no context parameter for open. One
// presenter owns the stack. Only draw_graph can run on another thread.
struct Connection {
  void *worker = nullptr;
  // Only value notifications may wait. Every query (including teardown)
  // drains this bounded prefix in order on the same policy instance.
  unsigned char pending[MaxPending]{};
  uint32_t used = 0;
  bool failed = false;
  bool open = false;
  M7CaptureClockReader reader = nullptr;
  uint64_t capture = 0;
  uint64_t slot = 0;
  bool pending_commit = false;
  uint32_t committed_interval = 0;
  bool can_recover = true;
  bool query_horizon = false;
  bool have_hud = false;
  bool requested_score = false;
  uint64_t hud_time = 0;
  Hud hud{};
} connection;
std::mutex channel;

struct LocalWork {
  void (*run)(void *);
  void *context;
};

template<class Input, class Output>
bool exchange_locked(Op op, const Input &in, Output &out, [[maybe_unused]] void *repair = nullptr,
                     [[maybe_unused]] LocalWork work = {}) {
  static_assert(std::is_trivially_copyable_v<Input> && std::is_trivially_copyable_v<Output>);
  static_assert(sizeof(Packet<Input>) == sizeof(Header) + sizeof(Input));
  if (!connection.worker || connection.failed) return false;
  // A clock sample may be requested between the HUD snapshot and its
  // score. Any other exchange or pending event invalidates that snapshot.
  if (op != Op::Capture) connection.have_hud = false;
  Header header{Version, op, sizeof(in), sizeof(out), connection.used, 0};
  unsigned char request[sizeof(Packet<Input>) + MaxPending];
  std::memcpy(request, &header, sizeof(header));
  std::memcpy(request + sizeof(header), connection.pending, connection.used);
  std::memcpy(request + sizeof(header) + connection.used, &in, sizeof(in));
  const size_t length = sizeof(header) + connection.used + sizeof(in);
  connection.used = 0;
  Packet<Output> answer{};
  const int status =
#ifdef _WIN32
      repair ? m7_sdk_plan_repair(connection.worker, repair, request, length, &answer, sizeof(answer)) :
      work.run ? m7_sdk_call_during(connection.worker, request, length, &answer, sizeof(answer),
                                    work.run, work.context) :
#endif
      m7_sdk_call(connection.worker, request, length, &answer, sizeof(answer));
  if (connection.pending_commit && answer.header.interval <= 1000000)
    header.interval = answer.header.interval;
  if (status || std::memcmp(&answer.header, &header, sizeof(header))) {
    connection.failed = true;
    std::fprintf(stderr, "[pacing] SDK worker unavailable, no further policy deadlines\n");
    return false;
  }
  if (connection.pending_commit) {
    connection.committed_interval = header.interval;
    connection.pending_commit = false;
  }
  if (op == Op::Reset || op == Op::Close) connection.committed_interval = 0;
  if (op == Op::Reset || op == Op::Close || op == Op::Disjoint) {
    connection.can_recover = true;
    connection.query_horizon = false;
  }
  out = answer.value;
  return true;
}

template<class Input, class Output>
bool exchange(Op op, const Input &in, Output &out) {
  std::lock_guard<std::mutex> lock(channel);
  return exchange_locked(op, in, out);
}

template<class Input>
void notify(Op op, const Input &in) {
  std::lock_guard<std::mutex> lock(channel);
  if (!connection.worker || connection.failed) return;
  connection.have_hud = false;
  if constexpr (std::is_same_v<Input, Commit>) {
    connection.pending_commit = true;
    connection.query_horizon = connection.can_recover && in.success && in.scheduled;
  }
  switch (op) {
    case Op::Prepared: case Op::Commit: case Op::Feedback: case Op::Displayed:
    case Op::Service: case Op::Ready:
      if (connection.used + sizeof(Header) + sizeof(in) <= MaxPending) {
        const Header h{Version, op, sizeof(in), sizeof(Ack), 0, 0};
        auto *p = connection.pending + connection.used;
        std::memcpy(p, &h, sizeof(h));
        std::memcpy(p + sizeof(h), &in, sizeof(in));
        connection.used += sizeof(h) + sizeof(in);
        return;
      }
      break;
    default: break;
  }
  Ack ack;
  exchange_locked(op, in, ack);
}

#ifdef __linux__
bool proxy_playout(const PlayoutRequest &in, PlayoutReply &out) {
  return exchange(Op::Playout, in, out);
}
#include "core-vrr/playout_host.h"
#endif

int configure(const M7SettingV1 *settings) {
  const char *value = m7_setting(settings, "graph_line_width");
  if (!value || *value < '1' || *value > '4' || value[1]) return -1;
  Ack ok;
  return exchange(Op::Configure, Ack(*value - '0'), ok) && ok == 1 ? 0 : -1;
}

Policy *open(int fps, int refresh, int adaptive, int scheduled, int vsync, int options,
             const int32_t *settings) {
  if (connection.open) return nullptr;
  Open in{fps, refresh, adaptive, scheduled, vsync, options, settings != nullptr, {}};
  if (settings) std::copy_n(settings, 6, in.settings);
  Ack ok;
  if (!exchange(Op::Open, in, ok) || ok != 1) return nullptr;
  connection.open = true;
  return reinterpret_cast<Policy *>(&connection);
}

void close(Policy *) {
  notify(Op::Close, Ack{});
  connection.open = false;
  connection.reader = nullptr;
  connection.slot = connection.capture = 0;
}

void reset(Policy *) {
  connection.slot = connection.capture = 0;
  notify(Op::Reset, Ack{});
}

uint64_t apply_plan(bool ok, const Deadline &out, uint64_t now, uint64_t capture, int *latched) {
  connection.slot = 0;
  connection.can_recover = true;
  connection.query_horizon = false;
  connection.capture = capture;
  *latched = 0;
  if (!ok || unsigned(out.can_recover) > 1 || unsigned(out.latch) > 1 ||
      (out.target > now && out.target - now > M7_VRR_QUEUE_HORIZON_US)) return 0;
  connection.can_recover = out.can_recover;
  if (out.slot <= now || out.slot - now <= M7_VRR_QUEUE_HORIZON_US) connection.slot = out.slot;
  *latched = out.latch;
  return out.target;
}

uint64_t plan_frame(const M7FrameMeta *frame, uint64_t decoded, uint64_t now, int *latched,
                    const M7TimingProposalV1 *proposal, LocalWork work) {
  Plan in{};
  if (frame) in.frame = *frame;
  in.decoded = decoded;
  in.now = now;
  if (proposal && proposal->size >= sizeof(*proposal)) in.proposal = *proposal;
  std::lock_guard<std::mutex> lock(channel);
  Deadline out{};
  const bool ok = exchange_locked(Op::Plan, in, out, nullptr, work);
  return apply_plan(ok, out, now,
      in.proposal.flags & M7_TIMING_RECONSTRUCTED ? 0 : in.frame.capture_host_us, latched);
}

uint64_t plan_with_proposal(Policy *, const M7FrameMeta *frame, uint64_t decoded, uint64_t now,
                            int *latched, const M7TimingProposalV1 *proposal) {
  return plan_frame(frame, decoded, now, latched, proposal, {});
}

#ifdef _WIN32
int plan_repair(const M7DxgiBatch *batch, void *repair, const RepairRequest *request,
                RepairDecision *decision) {
  RepairPlan in{*request, *batch->input.base.frame, batch->decoded, batch->now, batch->refresh};
  std::lock_guard<std::mutex> lock(channel);
  RepairDeadline out{};
  const bool ok = exchange_locked(Op::PlanRepair, in, out, repair);
  auto &result = *batch->deadline;
  // Never retry a stateful plan after an ambiguous failure.
  result.planned = 1;
  result.target = apply_plan(ok, out.deadline, in.now,
      out.repair.flags & RUN_REPAIR ? 0 : in.frame.capture_host_us, &result.latch);
  if (!ok) return -1;
  *decision = out.repair;
  return 0;
}
#endif

uint64_t plan(Policy *p, const M7FrameMeta *frame, uint64_t decoded, uint64_t now, int *latched) {
  return plan_with_proposal(p, frame, decoded, now, latched, nullptr);
}

void prepared(Policy *, uint64_t a, uint64_t b) { notify(Op::Prepared, Times{a, b, 0}); }

Clock sample(uint64_t host) {
  Clock clock{};
  if (connection.reader && connection.reader(host, &clock.sample)) clock.valid = 1;
  return clock;
}

void commit(Policy *, uint64_t id, uint64_t submitted, int ok, int latch, uint64_t scheduled) {
  const auto clock = ok && connection.capture ? sample(connection.capture) : Clock{};
  notify(Op::Commit, Commit{id, submitted, scheduled, ok, latch, clock});
}

void feedback(Policy *, uint64_t id, uint64_t qpc, uint32_t refresh, uint32_t count, uint64_t now) {
  notify(Op::Feedback, Feedback{id, qpc, now, refresh, count});
}

void displayed(Policy *, uint64_t id, uint64_t display, uint64_t now) {
  notify(Op::Displayed, Times{id, display, now});
}

void disjoint(Policy *) { notify(Op::Disjoint, Ack{}); }

void reader(Policy *, M7CaptureClockReader fn) {
  connection.reader = fn;
  notify(Op::Reader, Ack(fn != nullptr));
}

bool valid_capture(const Captured &out) {
  return out.stats.endpoint <= M7_CAPTURE_MODELED_RENDER && unsigned(out.valid) <= 1;
}

int capture_window(Policy *, uint64_t now, M7CaptureStats *stats, M7CaptureWindow *window) {
  *stats = {};
  if (window) *window = {};
  Captured out{};
  if (!exchange(Op::Capture, Sample{now, sample(0), window != nullptr}, out) ||
      !valid_capture(out)) return 0;
  *stats = out.stats;
  if (window) *window = out.window;
  return out.valid;
}

void capture(Policy *p, uint64_t now, M7CaptureStats *stats) {
  capture_window(p, now, stats, nullptr);
}

void apply_snapshot(Snapshot &out, uint64_t now, M7PolicyStats *stats, char *text, size_t size,
                    bool requested_score = false) {
  auto &c = out.counters;
  if (c.stats.active > 1 || c.stats.evidence_valid > 1 ||
      c.stats.goal_ppm > 1000000 || c.stats.quality_ppm > 1000000) return;
  *stats = c.stats;
  connection.hud_time = now;
  connection.hud = c.hud;
  connection.have_hud = true;
  connection.requested_score = requested_score;
  if (text && size) {
    out.text[sizeof(out.text) - 1] = 0;
    const auto n = std::min(size - 1, std::strlen(out.text));
    std::memcpy(text, out.text, n);
    text[n] = 0;
  }
}

void snapshot(Policy *, uint64_t now, M7PolicyStats *stats, char *text, size_t size) {
  *stats = {};
  if (text && size) *text = 0;
  std::lock_guard<std::mutex> lock(channel);
  Snapshot out{};
  const bool ok = text && size ? exchange_locked(Op::Snapshot, now, out) :
                                exchange_locked(Op::Counters, now, out.counters);
  if (ok) apply_snapshot(out, now, stats, text, size);
}

unsigned points(Policy *, uint64_t now, M7GraphFrame *frames, unsigned capacity) {
  if (!frames || !capacity) return 0;
  History in{now, std::min(MaxPoints, capacity)};
  Points out{};
  if (!exchange(Op::Points, in, out) || out.count > in.capacity) return 0;
  for (unsigned i = 0; i < out.count; ++i)
    if (out.frames[i].valid > 15 || out.frames[i].display_kind > 2) return 0;
  std::copy_n(out.frames, out.count, frames);
  return out.count;
}

const void *graph(Policy *, uint64_t now) {
  Ack ok;
  return exchange(Op::Graph, now, ok) && ok == 1 ? &connection : nullptr;
}

int draw(const void *picture, const M7GraphCanvas *canvas) {
  GraphReply out{};
  if (picture != &connection || !exchange(Op::Draw, Ack{}, out)) return 0;
  return draw_commands(out, canvas);
}

void service(Policy *, uint64_t decode, uint64_t draw_us, uint64_t now) {
  notify(Op::Service, Times{decode, draw_us, now});
}

uint64_t horizon(Policy *, uint64_t now) {
  std::lock_guard<std::mutex> lock(channel);
  // No recovery window exists until a qualifying plan is committed.
  // Never cache a positive horizon. It depends on the caller's clock.
  if (!connection.query_horizon) return 0;
  uint64_t out;
  return exchange_locked(Op::Horizon, now, out) && out <= M7_REPAIR_AGE_US ? out : 0;
}

void repaint(Policy *, M7RepaintStats *stats) {
  std::lock_guard<std::mutex> lock(channel);
  if (connection.failed) return;
  M7RepaintStats out{};
  if (connection.have_hud) out = connection.hud.repaint;
  else if (!exchange_locked(Op::Repaint, Ack{}, out)) return;
  if (out.score_valid <= 2 && out.gain_ppm >= -1000000 && out.gain_ppm <= 1000000)
    *stats = out;
}

int repair(Policy *) {
  Ack out;
  return exchange(Op::Repair, Ack{}, out) && out == 1;
}

void effective(Policy *, M7PolicyStats *stats) {
  std::lock_guard<std::mutex> lock(channel);
  if (connection.failed) return;
  M7PolicyStats out{};
  if (connection.have_hud) {
    out.applied_us = connection.hud.applied;
    out.extra_us = connection.hud.extra;
  } else if (!exchange_locked(Op::Effective, Ack{}, out)) return;
  if (out.applied_us != UINT64_MAX) {
    stats->applied_us = out.applied_us;
    stats->extra_us = out.extra_us;
  }
}

int score(Policy *, uint64_t now, M7PacingScore *stats) {
  Score out{};
  *stats = {};
  std::lock_guard<std::mutex> lock(channel);
  if (connection.failed) return 0;
  if (connection.have_hud && connection.hud_time == now &&
      (connection.requested_score || connection.hud.score.valid))
    out = connection.hud.score;
  else if (!exchange_locked(Op::Score, now, out)) return 0;
  if (out.valid != 1 || out.stats.display > 1 ||
      out.stats.failed > out.stats.eligible) return 0;
  *stats = out.stats;
  return 1;
}

void ready(Policy *, uint64_t id, uint64_t decoded, uint64_t done, uint64_t lead, uint64_t now) {
  notify(Op::Ready, Ready{id, decoded, done, lead, now});
}

uint64_t interval(Policy *) {
  std::lock_guard<std::mutex> lock(channel);
  if (connection.failed) return 0;
  // Feedback can beat the next query. In that case drain the pending
  // commit now. Otherwise its exact interval arrived with that query.
  uint64_t out{};
  if (connection.pending_commit && !exchange_locked(Op::Interval, Ack{}, out)) return 0;
  return connection.committed_interval;
}

uint64_t slot(Policy *) {
  // The current plan owns this slot until the next plan or reset.
  std::lock_guard<std::mutex> lock(channel);
  return connection.failed ? 0 : connection.slot;
}

const M7PacingV1 *query() {
  static const M7PacingV1 api{
    1, sizeof(M7PacingV1), open, close, reset, plan, prepared, commit, feedback,
    displayed, disjoint, reader, capture, snapshot, points, graph, draw, capture_window,
    plan_with_proposal, service, horizon, repaint, repair, effective, score, ready, interval, slot
  };
  return &api;
}
}

extern "C" void *m7_pacing_broker_load(const void *path) {
  if (!path || connection.worker) return nullptr;
  connection.worker = m7_sdk_start("core.vrr", path);
  if (!connection.worker) return nullptr;
  Ack version;
  if (!exchange(Op::Hello, Version, version) || version != Version) {
    m7_pacing_broker_unload(&connection);
    return nullptr;
  }
  return &connection;
}

#ifdef _WIN32
extern "C" uint64_t m7_pacing_plan_during(const M7PacingV1 *api, Policy *policy,
    const M7FrameMeta *frame, uint64_t decoded, uint64_t now, int *latch,
    void (*run)(void *), void *context) {
  if (api != query() || policy != reinterpret_cast<Policy *>(&connection))
    return api->plan(policy, frame, decoded, now, latch);
  return plan_frame(frame, decoded, now, latch, nullptr, {run, context});
}

extern "C" int m7_pacing_panel(const M7PacingV1 *api, Policy *policy, uint64_t now, char *text,
                               size_t size, int graph, M7DxgiPanel *out) {
  if (api != query() || policy != reinterpret_cast<Policy *>(&connection)) return 0;
  PanelRequest in{now, sample(0), text && size, graph != 0};
  std::lock_guard<std::mutex> lock(channel);
  PanelReply reply{};
  if (!exchange_locked(Op::Panel, in, reply)) return 1;
  apply_snapshot(reply.snapshot, now, &out->stats, text, size, in.formatted);
  if (valid_capture(reply.capture)) {
    out->capture = reply.capture.stats;
    out->window = reply.capture.window;
    out->have_window = reply.capture.valid;
  }
  if (graph && reply.graph == 1) out->picture = &connection;
  return 1;
}

extern "C" void m7_pacing_bind_batch(M7DxgiBatch *batch, const M7PacingV1 *api, Policy *policy) {
  if (api == query() && policy == reinterpret_cast<Policy *>(&connection)) {
    batch->input.base.size = sizeof(*batch);
    batch->run = plan_repair;
  }
}
#endif

extern "C" void m7_pacing_broker_unload(void *handle) {
  if (handle != &connection || !connection.worker) return;
  m7_sdk_stop(connection.worker);
  connection = {};
}

extern "C" void *m7_pacing_broker_symbol(void *handle, const char *name) {
  if (handle != &connection || !connection.worker || !name) return nullptr;
  if (!std::strcmp(name, "m7_get_pacing_v1")) return reinterpret_cast<void *>(query);
  if (!std::strcmp(name, "m7_configure_pacing_v1")) return reinterpret_cast<void *>(configure);
#ifdef __linux__
  if (!std::strcmp(name, "m7_vrr_last_interval_v1")) return reinterpret_cast<void *>(interval);
  return playout_symbol(name);
#else
  return nullptr;
#endif
}
