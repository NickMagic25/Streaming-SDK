#pragma once
#include "../pacing_provider.h"
#include <cstdint>
#ifdef _WIN32
#include "../core-repair/wire.h"
#endif

// Private, same-architecture wire format for this worker and its host proxy.
// The receiver chooses both lengths. No addresses, file handles, C++ objects,
// graphics resources or worker-supplied buffer sizes cross this boundary.
namespace VrrRpc {
constexpr uint32_t Version = 0x56525204;
constexpr size_t MaxPending = 1024;
enum class Op : uint32_t {
  Hello, Configure, Open, Close, Reset, Plan, Prepared, Commit, Feedback,
  Displayed, Disjoint, Reader, Capture, Snapshot, Points, Graph, Draw,
  Service, Horizon, Repaint, Repair, Effective, Score, Ready, Interval,
  Counters, Playout, PlanRepair, Panel,
};
struct Header {
  uint32_t version;
  Op op;
  uint32_t request, response;
  uint32_t pending;
  // Zero on requests. The reply can carry the interval sampled immediately
  // after the last commit in this batch, even if a plan followed it.
  uint32_t interval;
};
template<class T> struct Packet {
  Header header;
  T value;
};
using Ack = uint32_t;
struct Open {
  int32_t fps, refresh, adaptive, scheduled, vsync, options, configured;
  int32_t settings[6];
};
struct Plan {
  M7FrameMeta frame;
  uint64_t decoded, now;
  M7TimingProposalV1 proposal;
};
struct Deadline { uint64_t target; int32_t latch, can_recover; uint64_t slot; };
#ifdef _WIN32
// The presenter samples now before drawing. The repair policy samples it
// after drawing and has a separate, optional schedule. Preserve both clocks.
struct RepairPlan {
  RepairRequest repair;
  M7FrameMeta frame;
  uint64_t decoded, now, refresh;
};
struct RepairDeadline { RepairDecision repair; Deadline deadline; };
#endif
struct Clock { M7CaptureClock sample; uint64_t valid; };
struct Commit {
  uint64_t id, submitted, scheduled;
  int32_t success, latch;
  Clock clock;
};
struct Feedback {
  uint64_t id, qpc, observed;
  uint32_t refresh, count;
};
struct Times { uint64_t a, b, c; };
struct Ready { uint64_t id, decoded, ready, lead, observed; };
struct Sample { uint64_t now; Clock clock; uint64_t window; };
struct Captured {
  M7CaptureStats stats;
  M7CaptureWindow window;
  int32_t valid;
};
struct Score { M7PacingScore stats; int32_t valid; };
struct Hud {
  uint64_t applied, extra;
  Score score;
  M7RepaintStats repaint;
};
struct Counters { M7PolicyStats stats; Hud hud; };
struct Snapshot { Counters counters; char text[1024]; };
#ifdef _WIN32
// Both the DXGI timing feed and HUD read policy and capture statistics
// together. Only a HUD refresh may advance the graph or request text.
struct PanelRequest { uint64_t now; Clock clock; Ack formatted, graph; };
struct PanelReply { Snapshot snapshot; Captured capture; Ack graph; };
#endif
struct History { uint64_t now, capacity; };
constexpr unsigned MaxPoints = 241; // TimingGraphHistory::SnapshotPoints
struct Points { uint32_t count; M7GraphFrame frames[MaxPoints]; };
}
