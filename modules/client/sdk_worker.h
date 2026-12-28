#pragma once
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif
// A handle selects a role in the embedded core SDK worker. Paths
// denote the original package library (UTF-16 on Windows, bytes on Linux).
int m7_core_isolated(void);
void *m7_sdk_start(const char *owner, const void *path);
int m7_sdk_call(void *handle, const void *request, size_t request_len,
                void *reply, size_t reply_len);
#ifdef _WIN32
// Optional local work while waiting for a reply. The host callback runs
// synchronously on the caller, at most once, after a successful write.
int m7_sdk_call_during(void *handle, const void *request, size_t request_len,
                       void *reply, size_t reply_len, void (*run)(void *), void *context);
int m7_sdk_plan_repair(void *planner, void *repair, const void *request,
                       size_t request_len, void *reply, size_t reply_len);
#endif
void m7_sdk_stop(void *handle);
#ifdef __cplusplus
}
#endif
