#pragma once
#include "hud_provider.h"
#include "stream_text.h"
#include <string.h>

// Commit a complete, bounded set of rows or keep the original display.
// Changing a formatter must not change the data used to score a frame.
static inline int m7_hud_present(M7HudFormatV1 format, const M7StreamStats *stats, const M7RemoteStats *remote,
    uint32_t width, uint32_t height, uint32_t fps, const char *codec,
    M7StreamLines *lines, M7CompactText *compact) {
    if (!format) return 1;
    const uint32_t size = remote && remote->window_ms ? sizeof(M7HostedHudSampleV1) : sizeof(M7HudSampleV1);
    const M7HostedHudSampleV1 sample = {{size, sizeof *stats, width, height, fps, codec, stats}, remote};
    M7HudContentV1 edit = {0};
    edit.count = lines->count;
    for (unsigned i=0; i<lines->count; ++i)
        snprintf(edit.text[i], sizeof edit.text[i], "%s", lines->text[i]);
    snprintf(edit.policy, sizeof edit.policy, "%s", compact->policy);
    snprintf(edit.latency, sizeof edit.latency, "%s", compact->latency);
    if (format(&sample, &edit) != 1 || !edit.count || edit.count > 16 ||
        !memchr(edit.policy, 0, sizeof edit.policy) ||
        !memchr(edit.latency, 0, sizeof edit.latency)) return 0;
    for (unsigned i=0; i<edit.count; ++i) {
        if (!edit.text[i][0] || !memchr(edit.text[i], 0, sizeof edit.text[i]) ||
            strpbrk(edit.text[i], "\r\n")) return 0;
    }
    lines->count = edit.count;
    memcpy(lines->text, edit.text, sizeof lines->text);
    memcpy(compact->policy, edit.policy, sizeof compact->policy);
    memcpy(compact->latency, edit.latency, sizeof compact->latency);
    return 1;
}
