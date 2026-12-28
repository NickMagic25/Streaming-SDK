#pragma once

#include "../pacing_provider.h"
#include "../qt-vrr/app/streaming/video/timinggraph.h"
#include <cstring>

// The worker owns the timing history. Only ordered canvas operations cross
// the pipe. A zero stroke consumes the next caption instead of drawing a line.
struct GraphReply {
    using Layout = Overlay::TimingGraphLayout;
    struct Command {
        uint16_t x, y, xx, yy;
        uint32_t ink;
        unsigned stroke() const { return ink >> 24; }
        uint32_t color() const { return ink & 0xffffff; }
    };

    // graph_draw.h emits up to 11 cadence strokes and 8 input strokes per
    // frame, four grids of 3 ticks and 89 reference dashes, and 34 labels.
    static constexpr unsigned MaxLabels = 34;
    static constexpr unsigned Dashes = (Layout::Width - Layout::RightMargin - Layout::Left + 7) / 8;
    static constexpr unsigned MaxCommands = 19 * Layout::Frames + 4 * (3 + Dashes) + MaxLabels;
    uint16_t height, count;
    Command commands[MaxCommands];
    char captions[MaxLabels][160];

    bool valid() const {
        if (!height) return !count;
        if (height != Layout::Height && height != Layout::Height + Layout::DiagnosticsHeight)
            return false;
        if (!count || count > MaxCommands) return false;
        unsigned labels = 0;
        for (unsigned i = 0; i < count; ++i) {
            const auto &c = commands[i];
            if (c.x >= Layout::Width || c.y >= height || c.stroke() > 4) return false;
            if (c.stroke()) {
                if (c.xx >= Layout::Width || c.y + c.stroke() > height || c.yy + c.stroke() > height)
                    return false;
            } else {
                if (c.xx || c.yy || labels == MaxLabels) return false;
                const auto &text = captions[labels++];
                size_t j = 0;
                for (; j < sizeof(text) && text[j]; ++j)
                    if (text[j] < ' ' || text[j] > '~') return false;
                if (!j || j == sizeof(text)) return false;
            }
        }
        return true;
    }
};
static_assert(sizeof(GraphReply) <= 64 * 1024);

inline bool capture_commands(const M7PacingV1 *api, const void *picture, GraphReply &out) {
    if (!api || !api->draw_graph || !picture) return false;
    out.count = out.height = 0;
    struct Recorder {
        GraphReply &reply;
        unsigned labels = 0;
        bool failed = false;

        void record(int x, int y, int xx, int yy, uint32_t color, int stroke) {
            if (reply.count == GraphReply::MaxCommands || color > 0xffffff ||
                unsigned(x) >= GraphReply::Layout::Width || unsigned(xx) >= GraphReply::Layout::Width ||
                unsigned(y) > UINT16_MAX || unsigned(yy) > UINT16_MAX || unsigned(stroke) > 4) {
                failed = true;
                return;
            }
            reply.commands[reply.count++] = {
                uint16_t(x), uint16_t(y), uint16_t(xx), uint16_t(yy), color | (uint32_t(stroke) << 24)
            };
        }
    } recorder{out};
    M7GraphCanvas canvas{
        &recorder,
        [](void *ctx, const char *s, int x, int y, uint32_t color) {
            auto &r = *static_cast<Recorder *>(ctx);
            if (!s || r.labels == GraphReply::MaxLabels) {
                r.failed = true;
                return;
            }
            auto &text = r.reply.captions[r.labels++];
            size_t n = 0;
            while (n < sizeof(text) && s[n]) ++n;
            if (n == sizeof(text)) {
                r.failed = true;
                return;
            }
            std::memcpy(text, s, n + 1);
            r.record(x, y, 0, 0, color, 0);
        },
        [](void *ctx, int x, int y, int xx, int yy, uint32_t color, int stroke) {
            auto &r = *static_cast<Recorder *>(ctx);
            if (!stroke) r.failed = true;
            else r.record(x, y, xx, yy, color, stroke);
        }
    };
    int height = api->draw_graph(picture, &canvas);
    if (recorder.failed || unsigned(height) > UINT16_MAX) return false;
    out.height = uint16_t(height);
    return out.valid();
}

inline int draw_commands(const GraphReply &in, const M7GraphCanvas *canvas) {
    // Validate the complete message before making even the first HUD call.
    if (!canvas || !canvas->line || !canvas->label || !in.valid()) return 0;
    unsigned labels = 0;
    for (unsigned i = 0; i < in.count; ++i) {
        const auto &c = in.commands[i];
        if (c.stroke())
            canvas->line(canvas->ctx, c.x, c.y, c.xx, c.yy, c.color(), c.stroke());
        else
            canvas->label(canvas->ctx, in.captions[labels++], c.x, c.y, c.color());
    }
    return in.height;
}
