#!/bin/sh
# On-screen confirmation. Holds are the current player's median present lateness from
# the overnight runs, fixed before these runs, so the fix adds no typical delay.
# usage: screen.sh main120|main60|soak
cd "$(dirname "$0")"
RT=sched=realtime:wait=precise
case $1 in
main120) for m in "4k120 7000" "1440p120 4400"; do set -- $m
  caffeinate -d python3 cad.py cad-screen-main 5 8 $1 F:F M:M X:X Mburn:M:burn-us=2500 Mrt:M:$RT Mfix:M:$RT:hold-us=$2 Frt:F:$RT Ffix:F:$RT:hold-us=$2; done;;
main60) for m in "4k60 8600" "1440p60 7300"; do set -- $m
  caffeinate -d python3 cad.py cad-screen-main 3 10 $1 F:F M:M Mfix:M:$RT:hold-us=$2 Ffix:F:$RT:hold-us=$2; done;;
soak) # latency sweep first; the stall test moved to "stall"
  R="M:$RT"
  caffeinate -d python3 cad.py cad-lat 3 7 4k120 F:F M:M h59:$R:hold-us=5900 h53:$R:hold-us=5300 b10h50:$R:hold-us=5000:burn-us=1000 b25h50:$R:hold-us=5000:burn-us=2500 b25h43:$R:hold-us=4300:burn-us=2500
  caffeinate -d python3 cad.py cad-lat 3 7 1440p120 F:F M:M h40:$R:hold-us=4000 h36:$R:hold-us=3600 b10h34:$R:hold-us=3400:burn-us=1000 b25h34:$R:hold-us=3400:burn-us=2500 b25h29:$R:hold-us=2900:burn-us=2500;;
stall) caffeinate -d python3 cad.py cad-soak 4 150 4k120 M:M X:X Mfix:M:$RT:hold-us=7000;;
esac
