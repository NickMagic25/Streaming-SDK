// Not implemented yet: every session keeps the copy path.
#include "sdl_surface.h"

int32_t ml_surface_open(SDL_Renderer *renderer, uint32_t width, uint32_t height, int32_t linear,
                        MlSurface **out) {
  (void)renderer, (void)width, (void)height, (void)linear, (void)out;
  return ML_SURFACE_SETUP;
}
int32_t ml_surface_import(void *ctx, void *pixel_buffer, const MlSurfaceColour *colour) {
  (void)ctx, (void)pixel_buffer, (void)colour;
  return ML_SURFACE_SETUP;
}
int32_t ml_surface_draw(MlSurface *surface, SDL_Renderer *renderer, const SDL_FRect *dst) {
  (void)surface, (void)renderer, (void)dst;
  return ML_SURFACE_SETUP;
}
int32_t ml_surface_redraw(MlSurface *surface, SDL_Renderer *renderer, const SDL_FRect *dst) {
  (void)surface, (void)renderer, (void)dst;
  return ML_SURFACE_SETUP;
}
void ml_surface_reset(MlSurface *surface) { (void)surface; }
void ml_surface_close(MlSurface *surface) { (void)surface; }
const char *ml_surface_error(const MlSurface *surface) {
  (void)surface;
  return "zero-copy video is not implemented";
}
void ml_surface_counts(MlSurfaceCounts *counts) { *counts = (MlSurfaceCounts){0}; }
uint64_t ml_surface_drain(uint32_t timeout_ms) {
  (void)timeout_ms;
  return 0;
}
