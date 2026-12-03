## Qt/QML hover benchmark — anchor 'controls', hover 'jitter', pid 1788

Window client 1440x860 at 560,266; CPU cores 16; anchor 1255,344 (client)
Foreground at phase start: 4/4 phases; pointer repairs 0; hit-test failures 0. Pointer parked off-window for idle/after.

| phase | dur s | samples | 3D min % | 3D avg % | 3D max % | Copy avg % | frames | fps | moves/s | GPU ms/pass | CPU % | events | hit fail |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 5 | 0.000 | 0.000 | 0.000 | 0.000 | 27 | 3.3 | 10 | 0.000 | 0.060 | 0 | 0 |
| hover | 10.2 | 9 | 0.000 | 0.000 | 0.000 | 0.000 | 20 | 2.0 | 614 | 0.000 | 0.327 | 6470 | 0 |
| drag | 8.2 | 7 | 1.191 | 1.197 | 1.203 | 0.017 | 1,798 | 219.7 | 617 | 0.054 | 3.508 | 5186 | 0 |
| after | 6.2 | 5 | 0.000 | 0.000 | 0.000 | 0.000 | 24 | 3.9 | 2 | 0.000 | 0.079 | 0 | 0 |

Hottest seconds by 3D (whole run):

| time | phase | 3D % | frames/s | moves/s | GPU ms/pass |
|---|---|---|---|---|---|
| 07:58:42.778 | drag | 1.203 | 225 | 632 | 0.053 |
| 07:58:43.778 | drag | 1.200 | 225 | 592 | 0.053 |
| 07:58:39.777 | drag | 1.198 | 225 | 620 | 0.053 |
| 07:58:41.778 | drag | 1.198 | 225 | 645 | 0.053 |
| 07:58:38.777 | drag | 1.196 | 225 | 602 | 0.053 |

Idle presented 27 frames in 8.2s at 3.3 fps, 3D was 0.000% avg / 0.000% max.
per-second table: D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-spike\measure\runs\controls-jitter\per-second.csv
