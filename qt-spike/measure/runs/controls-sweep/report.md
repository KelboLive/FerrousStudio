## Qt/QML hover benchmark — anchor 'controls', hover 'sweep', pid 26804

Window client 1440x860 at 560,266; CPU cores 16; anchor 1255,344 (client)
Foreground at phase start: 4/4 phases; pointer repairs 0; hit-test failures 0. Pointer parked off-window for idle/after.

| phase | dur s | samples | 3D min % | 3D avg % | 3D max % | Copy avg % | frames | fps | moves/s | GPU ms/pass | CPU % | events | hit fail |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 8 | 0.000 | 0.006 | 0.048 | 0.000 | 55 | 6.8 | 5 | 0.009 | 0.036 | 0 | 0 |
| hover | 10.2 | 9 | 0.696 | 0.829 | 0.904 | 0.019 | 2,192 | 216.0 | 290 | 0.038 | 3.598 | 6468 | 0 |
| drag | 8.2 | 7 | 0.901 | 0.905 | 0.911 | 0.019 | 1,831 | 223.9 | 618 | 0.040 | 3.509 | 5179 | 0 |
| after | 6.2 | 5 | 0.000 | 0.000 | 0.000 | 0.000 | 26 | 4.2 | 2 | 0.000 | 0.079 | 0 | 0 |

Hottest seconds by 3D (whole run):

| time | phase | 3D % | frames/s | moves/s | GPU ms/pass |
|---|---|---|---|---|---|
| 07:51:46.318 | drag | 0.911 | 225 | 618 | 0.040 |
| 07:51:43.317 | drag | 0.908 | 225 | 628 | 0.040 |
| 07:51:36.314 | hover | 0.904 | 225 | 302 | 0.040 |
| 07:51:45.318 | drag | 0.904 | 225 | 621 | 0.040 |
| 07:51:41.316 | drag | 0.904 | 225 | 643 | 0.040 |

Idle presented 55 frames in 8.2s at 6.8 fps, 3D was 0.006% avg / 0.048% max.
per-second table: D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-spike\measure\runs\controls-sweep\per-second.csv
