#pragma once
#include <stdint.h>
#include <stddef.h>
#include "stream_stats.h"

// hud-presentation/1. All pointers are borrowed for one synchronous call.
// Providers must be reentrant and bounded. No allocation or ownership crosses
// this boundary. Return the byte length of a stats-layout/1 JSON document
// written to the supplied buffer, without a trailing NUL.
#ifndef M7_HUD_PROVIDER
#define M7_HUD_EXPORT
#elif defined(_WIN32)
#define M7_HUD_EXPORT __declspec(dllexport)
#else
#define M7_HUD_EXPORT __attribute__((visibility("default")))
#endif
typedef struct {
    uint32_t size, stats_size, width, height, fps;
    const char *codec;
    const M7StreamStats *stats;
} M7HudSampleV1;

// When a hosted viewer has a current delivery report, size covers this
// extension. Older formatters can still read the original sample prefix.
typedef struct {
    M7HudSampleV1 base;
    const M7RemoteStats *remote;
} M7HostedHudSampleV1;

// Prepopulated with the bundled presentation, including renderer-specific
// diagnostics. Keep 1..16 nonempty, NUL-terminated rows, one line each.
// The two compact fields may be empty and policy may contain line breaks.
typedef struct {
    uint32_t count;
    char text[16][256];
    char policy[448], latency[128];
} M7HudContentV1;

typedef int32_t (*M7HudFormatV1)(const void *sample, void *content);
#ifdef __cplusplus
extern "C" {
#endif
M7_HUD_EXPORT size_t ml_hud_layout_v1(uint8_t *out, size_t capacity);
// Cast the two pointers to const M7HudSampleV1* and M7HudContentV1*.
// Return 1 to accept the edits. Return 0 to keep the bundled content.
M7_HUD_EXPORT int32_t ml_hud_format_v1(const void *sample, void *content);
#ifdef __cplusplus
}
#endif
