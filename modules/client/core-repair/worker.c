// SDK User worker. Only a private request/reply stream is needed.
#include "policy.h"
#include <stdio.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

#include <stdlib.h>
#include <string.h>

typedef struct {
  RepairPolicy policy;
  uint32_t serial;
} Session;

void *m7_fsr_session(void) { return calloc(1, sizeof(Session)); }
void m7_fsr_destroy(void *session) { free(session); }

int m7_fsr_request(void *session, const void *bytes, size_t len, void *out, size_t capacity) {
  Session *s = session;
  RepairRequest request;
  if (!s || len != sizeof(request) || capacity != sizeof(RepairDecision)) return 0;
  memcpy(&request, bytes, sizeof(request));
  if (request.abi != REPAIR_WIRE_V1 || request.serial != s->serial) return 0;
  RepairDecision reply = {.abi=REPAIR_WIRE_V1, .serial=s->serial};
  if (s->serial) {
    if (request.threshold < 250 || request.threshold > 2000 || request.threshold%250) return 0;
    repair_decision(&s->policy, &request, &reply);
  }
  memcpy(out, &reply, sizeof(reply));
  return ++s->serial != 0;
}

#ifndef M7_EMBEDDED
int main(void) {
#ifdef _WIN32
  if (_setmode(_fileno(stdin), _O_BINARY) == -1 ||
      _setmode(_fileno(stdout), _O_BINARY) == -1) return 1;
#endif
  Session session = {0};
  RepairRequest request;
  RepairDecision reply;
  while (fread(&request, sizeof(request), 1, stdin) == 1) {
    if (!m7_fsr_request(&session, &request, sizeof(request), &reply, sizeof(reply)) ||
        fwrite(&reply, sizeof(reply), 1, stdout) != 1 || fflush(stdout)) return 1;
  }
  return feof(stdin) ? 0 : 1;
}
#endif
