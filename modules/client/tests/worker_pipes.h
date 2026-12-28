// Linux unit tests of the wire format. These launch only the freshly built
// test binaries. The separate integration suite checks SDK process isolation.
#pragma once
#include <assert.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

typedef struct { pid_t pid; FILE *requests, *replies; } Child;

static inline Child *test_worker_start(const void *path) {
  int requests[2], replies[2];
  assert(!pipe2(requests, O_CLOEXEC));
  assert(!pipe2(replies, O_CLOEXEC));
  Child *child = (Child *)malloc(sizeof(*child));
  assert(child);
  char *args[] = {(char *)path, NULL};
  char *empty[] = {NULL};
  posix_spawn_file_actions_t files;
  assert(!posix_spawn_file_actions_init(&files));
  assert(!posix_spawn_file_actions_adddup2(&files, requests[0], STDIN_FILENO));
  assert(!posix_spawn_file_actions_adddup2(&files, replies[1], STDOUT_FILENO));
  assert(!posix_spawn(&child->pid, args[0], &files, NULL, args, empty));
  posix_spawn_file_actions_destroy(&files);
  close(requests[0]);
  close(replies[1]);
  child->requests = fdopen(requests[1], "wb");
  child->replies = fdopen(replies[0], "rb");
  assert(child->requests && child->replies);
  return child;
}

static inline int test_worker_call(void *handle, const void *request, size_t n, void *reply, size_t len) {
  Child *child = (Child *)handle;
  return fwrite(request, n, 1, child->requests) == 1 && !fflush(child->requests) &&
         fread(reply, len, 1, child->replies) == 1 ? 0 : -1;
}

static inline int test_worker_stop(void *handle) {
  Child *child = (Child *)handle;
  fclose(child->requests);
  fclose(child->replies);
  int status;
  assert(waitpid(child->pid, &status, 0) == child->pid);
  free(child);
  return status;
}
