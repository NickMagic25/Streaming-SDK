#pragma once
#include "repair_provider.h"

// The path identifies the verified package binding. The ordinary open slot is
// deliberately unusable here, since the table does not carry this identity.
const M7MediaV1 *m7_repair_broker(void);
int m7_repair_probe(const void *path);
void *m7_repair_open(const void *path, const M7OpenV1 *info);
