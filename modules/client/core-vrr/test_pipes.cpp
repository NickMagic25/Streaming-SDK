#undef NDEBUG
#include "../sdk_worker.h"
#include "../tests/worker_pipes.h"
#include "rpc.h"
#include "graph_rpc.h"
#include <cstring>

using namespace VrrRpc;
static void (*corrupt)(void *);
static unsigned calls;

int m7_core_isolated() { return 1; }

void *m7_sdk_start(const char *owner, const void *path) {
  assert(!std::strcmp(owner, "core.vrr"));
  return test_worker_start(path);
}

int m7_sdk_call(void *handle, const void *request, size_t n, void *reply, size_t len) {
  ++calls;
  const int rc = test_worker_call(handle, request, n, reply, len);
  if (!rc && corrupt) {
    corrupt(reply);
    corrupt = nullptr;
  }
  return rc;
}

void m7_sdk_stop(void *handle) {
  int status = test_worker_stop(handle);
  assert(WIFEXITED(status) && !WEXITSTATUS(status));
}

// Simulate an untrusted worker returning bad records on a live channel.
void check_worker_boundary(const M7PacingV1 *api) {
  auto *p = api->open(60, 120, 1, 1, 1, 0, nullptr);
  assert(p);
  const uint64_t now = 2000000;
  M7FrameMeta frame{{1, 1500, 1, 0}, now-300, now-200, now-100, 0, 0, 0};
  int latch = 1;
  // The policy observes all five VRR events in order, with only the
  // deadline and interval requiring replies.
  calls = 0;
  api->displayed(p, 0, now-700, now-600);
  const auto target = api->plan(p, &frame, now, now, &latch);
  api->timed_slot(p);
  assert(!api->queue_horizon(p, now));
  assert(calls == 1);
  api->prepared(p, now, now+50);
  api->commit(p, 1, now+100, 1, latch, target);
  // The first plan has no recoverable floor, even after submission.
  assert(!api->queue_horizon(p, now+110));
  assert(!api->queue_horizon(p, now+120));
  assert(calls == 1);
  api->intended_interval(p);
  assert(calls == 2);
  M7PolicyStats stats{};
  M7PacingScore score{};
  M7RepaintStats repaint{};
  api->snapshot(p, now+120, &stats, nullptr, 0);
  api->effective_plan(p, &stats);
  assert(api->score(p, now+120, &score));
  api->repaint_stats(p, &repaint);
  assert(calls == 3);
  api->score(p, now+121, &score);
  assert(calls == 4);
  char text[256]{};
  api->snapshot(p, now+122, &stats, text, sizeof(text));
  assert(*text && calls == 5);
  api->displayed(p, 1, now+110, now+122);
  api->score(p, now+122, &score);
  assert(calls == 6);
  // A burst larger than the bounded prefix must flush before reset.
  for (int i = 0; i < 100; ++i) api->prepared(p, now+100, now+120);
  assert(calls > 6 && calls < 106);
  const auto before_reset = calls;
  api->reset(p);
  assert(!api->timed_slot(p) && calls == before_reset+1);

  // The second run reads each interval after the next plan. It must see
  // the same values with one fewer round trip per intervening frame.
  uint64_t expected[32]{};
  for (int deferred = 0; deferred <= 1; ++deferred) {
    api->reset(p);
    calls = 0;
    for (unsigned i = 0; i < 32; ++i) {
      const uint64_t t = now + i * 16667;
      M7FrameMeta m{{i+1, 1500*(i+1) + 40*(i%2), 1, 0}, t-300, t-200, t-100, 0, 0, 0};
      const auto due = api->plan(p, &m, t, t, &latch);
      if (deferred && i) assert(api->intended_interval(p) == expected[i-1]);
      api->prepared(p, t, t+50);
      api->commit(p, i+1, t+100, 1, latch, due);
      if (!deferred) expected[i] = api->intended_interval(p);
    }
    assert(expected[31] && api->intended_interval(p) == expected[31]);
    assert(calls == (deferred ? 33u : 64u));
  }
  api->reset(p);
  assert(!api->intended_interval(p));
  // Exercise a plan that permits a recovery window. No wait is allowed
  // before commit or after a failed submission. A successful submission
  // requires a fresh, bounded answer on each query.
  corrupt = [](void *r) { static_cast<Packet<Deadline> *>(r)->value.can_recover = 1; };
  api->plan(p, &frame, now, now, &latch);
  calls = 0;
  assert(!api->queue_horizon(p, now));
  api->commit(p, 1, now+100, 0, 0, now+200);
  assert(!api->queue_horizon(p, now+150) && !calls);
  corrupt = [](void *r) { static_cast<Packet<Deadline> *>(r)->value.can_recover = 1; };
  api->plan(p, &frame, now, now, &latch);
  api->commit(p, 2, now+200, 1, 0, now+300);
  corrupt = [](void *r) { static_cast<Packet<uint64_t> *>(r)->value = 1234; };
  assert(api->queue_horizon(p, now+250) == 1234 && calls == 2);
  corrupt = [](void *r) { static_cast<Packet<uint64_t> *>(r)->value = UINT64_MAX; };
  assert(!api->queue_horizon(p, now+260) && calls == 3);
  api->disjoint(p);
  assert(!api->queue_horizon(p, now+270) && calls == 4);
  api->reset(p);
  corrupt = [](void *r) { static_cast<Packet<Deadline> *>(r)->value = {UINT64_MAX, 1, 0, 0}; };
  assert(!api->plan(p, &frame, now, now, &latch) && !latch);
  api->commit(p, 1, now+100, 1, 0, 0);
  M7GraphFrame point{};
  point.frame = 123;
  corrupt = [](void *r) { static_cast<Packet<Points> *>(r)->value.count = UINT32_MAX; };
  assert(!api->points(p, now+200, &point, 1) && point.frame == 123);
  const auto *picture = api->capture_graph(p, now+200);
  assert(picture);
  M7GraphCanvas canvas{
    nullptr,
    [](void *, const char *, int, int, uint32_t) { assert(false); },
    [](void *, int, int, int, int, uint32_t, int) { assert(false); }
  };
  corrupt = [](void *r) { static_cast<Packet<GraphReply> *>(r)->value.count = UINT16_MAX; };
  assert(!api->draw_graph(picture, &canvas) && !corrupt);
  // A mismatched response permanently retires the channel.
  corrupt = [](void *r) { static_cast<Packet<Ack> *>(r)->header.op = Op::Open; };
  assert(!api->capture_graph(p, now+200) && !corrupt);
  assert(!api->capture_graph(p, now+200));
  api->close(p);
}
