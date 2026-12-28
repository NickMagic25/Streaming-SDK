// The trusted presenter owns the graphics API, fixed passes, texture history
// and deadline bounds. The SDK User worker owns every scheduling decision.
// It receives no driver permission, device handles, pixels or shader inputs.
#include "repair_broker.h"
#include "sdk_worker.h"
#include "core-repair/wire.h"
#include <string.h>

static void *missing_identity(const M7OpenV1 *info) {
  (void)info;
  return NULL;
}

#define M7_REPAIR_BROKER 1
#define REPAIR_OPEN missing_identity
#ifdef _WIN32
#include "core-repair/plugin.c"
#else
#include "core-repair/opengl.c"
#endif

static void *start_policy(const void *path) {
  void *worker = m7_sdk_start("core.video-repair.fsr3", path);
  if (!worker) return NULL;
  const RepairRequest hello = {.abi=REPAIR_WIRE_V1};
  const RepairDecision expected = {.abi=REPAIR_WIRE_V1};
  RepairDecision reply;
  if (m7_sdk_call(worker, &hello, sizeof(hello), &reply, sizeof(reply)) ||
      memcmp(&reply, &expected, sizeof(reply))) {
    m7_sdk_stop(worker);
    return NULL;
  }
  return worker;
}

int m7_repair_probe(const void *path) {
  void *worker = start_policy(path);
  if (!worker) return -1;
  m7_sdk_stop(worker);
  return 0;
}

void *m7_repair_open(const void *path, const M7OpenV1 *info) {
  Repair *repair = open_repair(info);
  if (!repair) return NULL;
  repair->control.worker = start_policy(path);
  if (!repair->control.worker) {
    close_repair(repair);
    return NULL;
  }
  return repair;
}
