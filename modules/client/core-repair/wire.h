#pragma once
#include "../frame_timing.h"
#include <assert.h>

// Private local protocol for the FSR policy process. No pointers, handles,
// pixel data, paths or variable-sized fields. Serial zero probes the ABI.
enum {
  REPAIR_WIRE_V1 = 0x46535201,
  RX_RESET = 1, RX_LARGE = 2, RX_ASYNC_UHD = 4, RX_SCHEDULE = 8,
  RX_ADAPTIVE = 16, RX_STALL = 32, RX_OBSERVE = 64, RX_EARLIEST = 128
};

typedef struct {
  uint32_t abi, serial, flags, epoch, refresh, threshold;
  uint64_t id, now, previous, decoded, overlap, handoff, gpu_decode, gpu_draw;
  M7FrameMeta frame;
} RepairRequest;

enum { COPY_ORIGINAL = 1, RUN_REPAIR = 2, CANDIDATE = 4, LONG_GAP = 8 };
typedef struct {
  uint32_t abi, serial, flags, period, phase, stall_ticks;
  uint64_t target, earliest;
} RepairDecision;

static_assert(sizeof(RepairRequest) == 144, "Unexpected FSR request layout");
static_assert(sizeof(RepairDecision) == 40, "Unexpected FSR decision layout");
