## Qt/QML hover benchmark — anchor 'center', hover 'jitter', pid 23556

Window client 1440x860 at 560,266; CPU cores 16; anchor 720,430 (client)
Foreground at phase start: 4/4 phases; pointer repairs 0; hit-test failures 0. Pointer parked off-window for idle/after.

| phase | dur s | samples | 3D min % | 3D avg % | 3D max % | Copy avg % | frames | fps | moves/s | GPU ms/pass | CPU % | events | hit fail |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 8 | 0.000 | 0.000 | 0.000 | 0.000 | 0 | 0.0 | 10 | 0.000 | 0.000 | 0 | 0 |
| hover | 10.2 | 9 | 0.000 | 0.000 | 0.000 | 0.000 | 0 | 0.0 | 615 | 0.000 | 0.471 | 6484 | 0 |
| drag | 8.2 | 7 | 0.000 | 0.000 | 0.000 | 0.000 | 0 | 0.0 | 642 | 0.000 | 0.573 | 5205 | 0 |
| after | 6.2 | 5 | 0.000 | 0.000 | 0.000 | 0.000 | 0 | 0.0 | 3 | 0.000 | 0.000 | 0 | 0 |

Hottest seconds by 3D (whole run):

| time | phase | 3D % | frames/s | moves/s | GPU ms/pass |
|---|---|---|---|---|---|
| 07:50:40.220 | idle | 0.000 | 0 | 0 | 0.000 |
| 07:51:11.233 | after | 0.000 | 0 | 0 | 0.000 |
| 07:51:10.232 | after | 0.000 | 0 | 0 | 0.000 |
| 07:51:09.232 | after | 0.000 | 0 | 0 | 0.000 |
| 07:51:08.231 | after | 0.000 | 0 | 0 | 0.000 |

Idle presented 0 frames in 8.2s at 0.0 fps, 3D was 0.000% avg / 0.000% max.
per-second table: D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-spike\measure\runs\center-jitter\per-second.csv
