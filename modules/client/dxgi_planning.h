#pragma once
#include "repair_planning.h"
#include "core-repair/wire.h"

// Private, stack-owned extension for the two embedded policies. The native
// repair ABI always sees just M7DxgiRepairFrameV1. No pointers cross IPC.
typedef struct {
  uint64_t target;
  int latch, planned;
} M7DxgiDeadline;

typedef struct M7DxgiBatch {
  M7DxgiRepairFrameV1 input;
  uint64_t decoded, now, refresh;
  M7DxgiDeadline *deadline;
  int (*run)(const struct M7DxgiBatch *, void *, const RepairRequest *, RepairDecision *);
} M7DxgiBatch;

typedef struct {
  M7PolicyStats stats;
  M7CaptureStats capture;
  M7CaptureWindow window;
  int have_window, defer_graph;
  const void *picture;
} M7DxgiPanel;

#ifdef __cplusplus
extern "C" {
#endif
void m7_pacing_bind_batch(M7DxgiBatch *batch, const M7PacingV1 *api, Policy *policy);
uint64_t m7_pacing_plan_during(const M7PacingV1 *api, Policy *policy, const M7FrameMeta *frame,
    uint64_t decoded, uint64_t now, int *latch, void (*run)(void *), void *context);
int m7_pacing_panel(const M7PacingV1 *api, Policy *policy, uint64_t now, char *text,
                    size_t size, int graph, M7DxgiPanel *out);
#ifdef __cplusplus
}
#endif

// A graph-only refresh still goes straight to capture_graph. The combined
// query is for callers that already need both statistics reads.
static inline M7DxgiPanel m7_dxgi_read_panel(const M7PacingV1 *api, Policy *policy,
    uint64_t now, char *text, size_t size, int graph) {
  M7DxgiPanel result = {0};
  if (text && size) text[0] = 0;
  if (!api) return result;
#ifdef M7_DXGI_BROKER
  if (m7_pacing_panel(api, policy, now, text, size, graph, &result)) return result;
#endif
  api->snapshot(policy, now, &result.stats, text, size);
  if (text && size && m7_pacing_has_capture_window(api))
    result.have_window = api->capture_stats_with_window(policy, now, &result.capture, &result.window);
  else
    api->capture_stats(policy, now, &result.capture);
  // Native providers capture after the score and repaint queries.
  result.defer_graph = graph;
  return result;
}

static inline uint64_t m7_dxgi_finish_plan(const M7PacingV1 *api, Policy *policy,
    const M7DxgiBatch *batch, int result, uint32_t phase, int *latch, M7RepairScheduleV1 *schedule) {
  const M7DxgiDeadline *deadline = batch->deadline;
  if (!deadline->planned)
    return m7_plan_repair(api, policy, batch->input.base.frame, batch->decoded, batch->now,
                          latch, result, phase, batch->refresh, schedule);
  // The repair callback independently checked the serial, timing bounds and
  // retained pictures before applying the shader. Discard a rejected batch.
  if (result < 0) {
    *latch = 0;
    schedule->source_period_us = 0;
    return 0;
  }
  *latch = deadline->latch;
  const M7TimingProposalV1 proposal = m7_repair_proposal(result, phase, batch->now,
      batch->refresh, schedule->target_us, schedule->source_period_us);
  schedule->source_period_us = deadline->target == proposal.target_us ? proposal.source_period_us : 0;
  return deadline->target;
}
