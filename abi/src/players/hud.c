// Reuse the renderers' bundled text, bounded edit validation and atomic fallback.
#include "../../../modules/client/hud_format.h"

int streaming_players_hud(M7HudFormatV1 format, const M7StreamStats *stats,
                          size_t stats_size, uint32_t width, uint32_t height,
                          uint32_t fps, const char *codec, int combine_drops,
                          M7HudContentV1 *content, size_t content_size) {
    if (stats_size != sizeof *stats || content_size != sizeof *content ||
        content->count > 16) return -1;

    M7StreamLines lines = {0};
    if (content->count) {
        lines.count = content->count;
        memcpy(lines.text, content->text, sizeof lines.text);
    } else {
        m7_stream_layout(&lines, stats, NULL, (int)width, (int)height, fps, codec, combine_drops);
    }
    M7CompactText compact;
    memcpy(compact.policy, content->policy, sizeof compact.policy);
    memcpy(compact.latency, content->latency, sizeof compact.latency);

    int ok = m7_hud_present(format, stats, NULL, width, height, fps, codec, &lines, &compact);
    content->count = lines.count;
    memcpy(content->text, lines.text, sizeof content->text);
    memcpy(content->policy, compact.policy, sizeof content->policy);
    memcpy(content->latency, compact.latency, sizeof content->latency);
    return ok;
}
