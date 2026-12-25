# Dock scrub: one dock at a time

Generated 2026-12-08 12:42:48 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` SHA-256 `7540C8D8A049D7097DA2405FE6CB303E5A85C1F5130B960CACD988A83E64CB77` (built 2026-12-08T12:20:43.2824108-05:00), HEAD `b5f35c9`.

Each row is one launch with exactly one dock open, 20 s, first second discarded, at a fixed 1440x880 outer window. Preview is off except `vertical`/`all`. `gpu busy` is the app's own measured GPU cost per second; `card` is the whole card and includes DWM/WebView2.

| dock | status | app 3D % (mean/max) | card % (mean/max) | WebView2 3D (mean/max) | DWM 3D | app VRAM MB | process VRAM MB | WS MB | UI redraws/s | gpu busy ms/s | GPU per pass |
|---|---|---|---|---|---|---|---|---|---|---|---|
| scenes | PASS | 0.1/0.4 | 4/4 | 0.0/0.0 | 0.4 | 22 | 226 | 347 | 0.6/1.8 | 0.02/0.03 | not measured |
| sources | PASS | 0.1/0.5 | 4/6 | 0.0/0.0 | 0.4 | 22 | 253 | 350 | 0.7/1.5 | 0.03/0.04 | not measured |
| controls | PASS | 0.1/0.3 | 4/6 | 0.0/0.0 | 0.4 | 22 | 242 | 349 | 0.7/1.5 | 0.03/0.04 | not measured |
| mixer | PASS | 0.1/0.4 | 4/6 | 0.0/0.0 | 0.4 | 22 | 247 | 350 | 0.7/1.5 | 0.03/0.04 | not measured |
| properties | PASS | 0.1/0.4 | 5/6 | 0.0/0.0 | 0.4 | 22 | 247 | 349 | 0.7/1.5 | 0.02/0.04 | not measured |
| stats | PASS | 0.8/1.4 | 4/6 | 0.0/0.0 | 0.4 | 22 | 247 | 355 | 4.4/5.6 | 0.16/0.19 | not measured |
| performance | PASS | 0.8/1.2 | 5/6 | 0.0/0.0 | 0.4 | 22 | 247 | 355 | 4.4/5.7 | 0.19/0.21 | not measured |
| tiktok-chat | PASS | 0.1/0.4 | 5/6 | 0.0/0.0 | 0.4 | 22 | 236 | 350 | 0.7/1.8 | 0.02/0.06 | not measured |
| tiktok | PASS | 0.1/0.7 | 4/6 | 0.0/0.0 | 0.4 | 22 | 236 | 352 | 4.3/24.8 | 0.08/1.13 | not measured |
| soundboard | PASS | 0.1/0.4 | 4/6 | 0.0/0.0 | 0.4 | 22 | 247 | 350 | 0.7/1.5 | 0.03/0.04 | not measured |
| vertical | PASS | 10.9/17.8 | 7/8 | 0.0/0.0 | 0.7 | 23 | 386 | 366 | 30.2/30.6 | 2.79/2.82 | vertical canvas 0.02 ms x285, compose total 0.03 ms x285 || vertical canvas 0.02 ms x301, compose total 0.03 ms x301 |
| browser | PASS | 0.0/0.2 | 8/10 | 0.9/0.9 | 0.5 | 22 | 231 | 353 | 0.6/1.3 | 0.02/0.04 | not measured |
| multiview | PASS | 0.1/0.7 | 4/5 | 0.0/0.0 | 0.4 | UNMEASURED | 241 | 388 | 1.2/4.0 | UNMEASURED | not measured |
| all | PASS | 14.2/18.2 | 8/8 | 0.0/0.0 | 0.7 | 22 | 386 | 375 | 32.9/47.7 | 4.00/4.37 | vertical canvas 0.02 ms x301, compose total 0.05 ms x301 |
| link | BLOCKED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | UNMEASURED | not measured |
| none | PASS | 0.1/0.4 | 4/6 | 0.0/0.0 | 0.4 | 22 | 247 | 348 | 0.7/1.5 | 0.02/0.03 | not measured |
| preview | PASS | 0.2/0.6 | 4/6 | 0.0/0.0 | 0.4 | 22 | 253 | 351 | 1.3/2.4 | 0.05/0.07 | not measured |

## Other GPU processes by name

- **scenes**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **sources**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **controls**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **mixer**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **properties**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **stats**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **performance**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **tiktok-chat**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **tiktok**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **soundboard**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **vertical**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **browser**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **multiview**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **all**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **none**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)
- **preview**: dwm.exe(2100);ShellHost.exe(11408);explorer.exe(11240);StartMenuExperienceHost.exe(13024);SearchHost.exe(12936);msedgewebview2.exe(15216)

## Raw

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\dock-scrub-20261208\dock-scrub.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\dock-scrub-20261208\dock-scrub.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\dock-scrub-20261208\run.log`
- screenshots: `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\dock-scrub-20261208\shots`
