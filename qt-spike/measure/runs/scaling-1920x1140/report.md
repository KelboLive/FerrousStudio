## Qt/QML hover benchmark — anchor 'controls', hover 'sweep', pid 26296

Window client 1920x1140 at 320,126; CPU cores 16; anchor 1735,456 (client)
Foreground at phase start: 4/4 phases; pointer repairs 0; hit-test failures 0. Pointer parked off-window for idle/after.

| phase | dur s | samples | 3D min % | 3D avg % | 3D max % | Copy avg % | frames | fps | moves/s | GPU ms/pass | CPU % | events | hit fail |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 8 | 0.000 | 0.000 | 0.000 | 0.000 | 29 | 3.5 | 5 | 0.000 | 0.000 | 0 | 0 |
| hover | 10.2 | 9 | 0.967 | 0.973 | 0.977 | 0.016 | 2,174 | 214.2 | 284 | 0.045 | 3.607 | 6464 | 0 |
| drag | 8.2 | 7 | 0.000 | 0.000 | 0.000 | 0.000 | 36 | 4.4 | 635 | 0.000 | 0.418 | 5187 | 0 |
| after | 6.2 | 5 | 0.000 | 0.000 | 0.000 | 0.000 | 0 | 0.0 | 3 | 0.000 | 0.000 | 0 | 0 |

Hottest seconds by 3D (whole run):

| time | phase | 3D % | frames/s | moves/s | GPU ms/pass |
|---|---|---|---|---|---|
| 07:52:46.500 | hover | 0.977 | 225 | 288 | 0.043 |
| 07:52:53.501 | hover | 0.976 | 225 | 307 | 0.043 |
| 07:52:48.500 | hover | 0.976 | 225 | 307 | 0.043 |
| 07:52:47.500 | hover | 0.976 | 225 | 302 | 0.043 |
| 07:52:54.502 | hover | 0.975 | 210 | 293 | 0.047 |

Idle presented 29 frames in 8.2s at 3.5 fps, 3D was 0.000% avg / 0.000% max.
per-second table: D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-spike\measure\runs\scaling-1920x1140\per-second.csv
