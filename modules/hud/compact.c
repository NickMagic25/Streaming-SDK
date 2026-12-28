// Example independent HUD release. Preserve all latency and pacing evidence.
// Stream details collapse to two rows, with a frame history above the text.
#define M7_HUD_PROVIDER
#include "../client/hud_provider.h"
#include <stdio.h>
#include <string.h>

size_t ml_hud_layout_v1(uint8_t *out, size_t capacity) {
    static const char layout[] =
        "{\"contract\":\"stats-layout/1\",\"scale_percent\":110,"
        "\"rows\":[\"frametime_graph\",\"stream_stats\",\"compact_vrr\",\"capture_latency_estimate\"]}";
    if (capacity < sizeof layout - 1) return 0;
    memcpy(out, layout, sizeof layout - 1);
    return sizeof layout - 1;
}

int32_t ml_hud_format_v1(const void *sample, void *content) {
    const M7HudSampleV1 *s = sample;
    M7HudContentV1 *out = content;
    if (s->size < sizeof *s || s->stats_size < sizeof *s->stats) return 0;
    const M7StreamStats *stats = s->stats;
    if (!stats->live || !stats->duration_us) return 1;
    // Preserve the bundled delivery rows instead of reporting loopback loss.
    if (s->size >= sizeof(M7HostedHudSampleV1) && ((const M7HostedHudSampleV1 *)sample)->remote) return 1;
    double rate = 1000000. / stats->duration_us;
    snprintf(out->text[0], sizeof out->text[0], "%ux%u %s | In %.2f FPS | Render %.2f FPS",
             s->width, s->height, s->codec, stats->received * rate, stats->rendered * rate);
    snprintf(out->text[1], sizeof out->text[1], "%.1f Mbps | Network drops %llu | Pacing skips %llu",
             stats->received_mbps, (unsigned long long)stats->missing, (unsigned long long)stats->pacing_skips);
    out->count = 2;
    return 1;
}
