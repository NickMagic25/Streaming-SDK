# Results

**The SDL 3 path did not match PR #2's drawing approach.** It passed all six limits in one of five blocks at 1440p120 and one of five at 4K120. Four of five were needed in each. The limits were fixed before any timings were seen and have not been changed.

Measured at commit 075bf42 on a base M3 with a 165 Hz display, idle, on mains power. All five blocks were valid on the first attempt. Each figure is the mean of five eight-second runs. Per-run values are in [RESULTS.csv](RESULTS.csv).

F is the copy path, Z is zero-copy through SDL 3, and M is PR #2's shader approach rebuilt on SDL 3 (not PR #2's own program).

| | 1440p120 F | Z | M | 4K120 F | Z | M |
|---|---|---|---|---|---|---|
| Player CPU, cores | 0.415 | 0.287 | 0.258 | 0.594 | 0.328 | 0.288 |
| Player CPU, ms per frame | 3.46 | 2.39 | 2.15 | 4.95 | 2.73 | 2.40 |
| Import, draw and present, mean ms | n/a | 0.302 | 0.183 | n/a | 0.302 | 0.179 |
| Due to on-screen, median ms | 5.34 | 5.76 | 5.72 | 8.02 | 7.87 | 7.76 |
| Gap between frames, SD ms | 0.614 | 0.574 | 0.426 | 0.973 | 0.588 | 0.542 |
| Gap between frames, p99 ms | 9.95 | 10.11 | 9.31 | 10.55 | 10.13 | 9.98 |

F's draw time is left out because it does not include its download and upload. The CPU figures do.

## Against the reference (M)

- **Render call:** 0.08 to 0.15 ms slower, against a limit of 0.10 ms. This caused or contributed to all eight failed blocks.
- **CPU:** 0.25 ms per frame more on average at 1440p120 and 0.33 ms at 4K120, against a limit of 0.25 ms.
- **Frame gaps:** less even at 1440p120, where the SD limit was missed in three of five blocks. At 4K120 it was missed in one.
- **Dropped frames:** Z never missed one. There were no fallbacks and every buffer was released.

## Against the copy path (F)

- **CPU:** 0.27 cores less at 4K120 and 0.13 less at 1440p120.
- **Frame gaps:** clearly more even at 4K120, and about the same at 1440p120.
- **Delay:** 0.15 ms less at 4K120, and 0.42 ms more at 1440p120.

## Earlier attempt

A first run at ac73298 was stopped by the runner's CPU load limit because unrelated builds were running on the Mac. It had two valid blocks of the five needed: one of two passed at 1440p120 and none of two at 4K120. The run above started again from nothing, with the same limits and scoring. The drawing code did not change between them.
