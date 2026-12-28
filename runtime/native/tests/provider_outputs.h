// Linux test drivers pass pre-opened outputs. Each callback owns its FILE,
// leaving the inherited descriptor available for later opens and resets.
#pragma once
#if defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdio.h>
#ifdef __linux__
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#endif

static inline FILE *fixture_append(const char *path, const char *mode) {
#ifdef __linux__
    if (!strncmp(path, "fd:", 3)) {
        char *end;
        long fd = strtol(path + 3, &end, 10);
        if (*end || fd < 3 || fd > INT_MAX) return NULL;
        int copy = dup((int)fd);
        if (copy < 0) return NULL;
        FILE *file = fdopen(copy, mode);
        if (!file) close(copy);
        return file;
    }
#endif
    return fopen(path, mode);
}
