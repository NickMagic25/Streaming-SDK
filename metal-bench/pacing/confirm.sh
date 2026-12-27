#!/bin/sh
R=M:sched=realtime:wait=precise
c() { caffeinate -d python3 cad.py cad-confirm 5 8 "$1" F:F M:M "low:${R}:hold-us=$2" "fast:${R}:hold-us=$3:burn-us=2500"; }
c 4k120 5300 5000; c 1440p120 3600 2900; echo CONFIRM done; date
