#define _GNU_SOURCE
#include "plugin_guest.h"

int m7_create_guest(void) { return m7_guest_namespace(); }
