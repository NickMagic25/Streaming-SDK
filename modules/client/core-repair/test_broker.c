// Exercise the real worker protocol without requiring a Rust SDK host for
// this CMake test. The SDK's process isolation is checked by the backend.
#undef NDEBUG
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <signal.h>
#include <string.h>
#include "../tests/worker_pipes.h"
#include "../repair_broker.h"
#include "../sdk_worker.h"
#include "wire.h"

static const char *worker;
static enum { NORMAL, BAD_SERIAL, BAD_TARGET, BAD_REFERENCE, CRASH } fault;

void *m7_sdk_start(const char *owner, const void *path) {
  assert(!strcmp(owner, "core.video-repair.fsr3"));
  return test_worker_start(path);
}

int m7_sdk_call(void *handle, const void *request, size_t n, void *reply, size_t len) {
  Child *child = handle;
  assert(n == sizeof(RepairRequest) && len == sizeof(RepairDecision));
  if (fault == CRASH) assert(!kill(child->pid, SIGKILL));
  if (test_worker_call(handle, request, n, reply, len)) return -1;
  RepairDecision *decision = reply;
  if (fault == BAD_SERIAL) --decision->serial;
  if (fault == BAD_TARGET) {
    decision->period = 10000;
    decision->target = UINT64_MAX;
  }
  if (fault == BAD_REFERENCE) {
    decision->flags = COPY_ORIGINAL | RUN_REPAIR;
    decision->period = 10000;
    decision->target = 16000;
    decision->phase = 1300;
  }
  return 0;
}

void m7_sdk_stop(void *handle) {
  if (!handle) return;
  int status = test_worker_stop(handle);
  if (fault == NORMAL) assert(WIFEXITED(status) && !WEXITSTATUS(status));
}

static void *open_worker(const M7OpenV1 *info) {
  return m7_repair_open(worker, info);
}

static const M7MediaV1 *check_worker(void) {
  alarm(30);
  signal(SIGPIPE, SIG_IGN);
  worker = getenv("M7_TEST_REPAIR_WORKER");
  assert(worker && !m7_repair_probe(worker));
  fault = BAD_SERIAL;
  assert(m7_repair_probe(worker) < 0);
  fault = NORMAL;
  const M7RepairMediaV1 *native = (const M7RepairMediaV1 *)m7_get_media_v1();
  static M7RepairMediaV1 broker;
  broker = *(const M7RepairMediaV1 *)m7_repair_broker();
  broker.base.open = open_worker;
  M7SettingV1 settings[] = {{"enabled","true"}, {NULL,NULL}};
  M7RepairOpenV1 info = {.base={.size=sizeof(info), .width=3840, .height=2160,
      .flags=M7_REPAIR_VULKAN_FSR, .settings=settings}, .interval_tolerance_us=500};
  void *local = native->base.open(&info.base);
  void *remote = open_worker(&info.base);
  assert(local && remote);
  uint64_t previous = 0;
  unsigned runs = 0;
  for (unsigned i=1; i<=180; ++i) {
    uint32_t stamp = i*1500+(i%2 ? 180 : 0);
    uint64_t arrival = 1000000+(uint64_t)stamp*100/9;
    M7FrameMeta meta = {.tags={i,stamp,1,1}, .receive_us=arrival-2000,
        .reassembled_us=arrival, .decode_submit_us=arrival+100};
    M7VulkanRepairScheduleV1 a = {.base={.decoded_us=arrival+410, .refresh_us=8333}}, b = a;
    M7WaylandRepairFrameV1 req = {.base={.size=sizeof(req), .epoch=1, .id=i, .frame=&meta,
        .schedule=&a.base, .previous_target_us=previous, .now_us=arrival+420}, .adaptive=1};
    uint32_t expected = 0, actual = 0;
    int run = native->repair(local, &req.base, &expected);
    req.base.schedule = &b.base;
    assert(run >= 0 && broker.repair(remote, &req.base, &actual) == run);
    assert(expected == actual && a.fraction == b.fraction && a.base.target_us == b.base.target_us &&
           a.base.source_period_us == b.base.source_period_us);
    previous = a.base.target_us ? a.base.target_us : arrival+14000;
    runs += run;
  }
  assert(runs);
  native->base.close(local);
  broker.base.close(remote);

  for (int failure = BAD_SERIAL; failure <= CRASH; ++failure) {
    remote = open_worker(&info.base);
    assert(remote);
    M7FrameMeta meta = {.tags={1,1500,1,1}, .reassembled_us=10000, .decode_submit_us=10100};
    M7VulkanRepairScheduleV1 plan = {.base={.decoded_us=10410, .refresh_us=8333}};
    M7RepairFrameV1 req = {.size=sizeof(req), .epoch=1, .id=1, .frame=&meta,
        .schedule=&plan.base, .now_us=10420};
    uint32_t phase = 0;
    fault = failure;
    assert(broker.repair(remote, &req, &phase) < 0);
    assert(!phase && !plan.base.target_us && !plan.base.source_period_us && !plan.fraction);
    // A failed worker cannot silently resume via a native implementation.
    fault = NORMAL;
    assert(broker.repair(remote, &req, &phase) < 0);
    broker.base.close(remote);
  }
  return &broker.base;
}

// Also exercise every original pixel and timing assertion via the broker.
#define m7_get_media_v1 check_worker
#include "test_opengl.c"
