# Privacy

Ferrous Studio runs on your PC. There is no account, no telemetry, no analytics and no advertising,
and the application never uploads your recordings, scenes, settings, microphone or screen on its own.

## Network connections

These are the only connections the application makes without you starting an output:

- **Update check** (on by default; the Qt shell has **no** startup check and runs it only when you
  press **Check for updates** in About). Shortly after startup, Ferrous Studio asks GitHub for the latest
  release at `https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest`. The request
  carries a user agent of the form `FerrousStudio/1.0.2` and nothing else: no identifiers, settings,
  scene names or footage. GitHub receives your IP address, as with any web request, and answers with
  the public release information. Turn it off with **Settings → General → Check for updates at
  startup**; **Help → Check for updates…** then runs it only when you ask. It never downloads or
  installs anything (see `docs/UPDATE-CHANNEL.md`).
- **Setup benchmark** (first run, or Tools → Setup & Benchmark). It measures upload speed by posting
  pseudo-random bytes to `https://speed.cloudflare.com/__up`, and fetches Twitch's public ingest
  list from `https://ingest.twitch.tv/ingests` to rank stream servers. Neither request carries
  anything about you.
- **Browser sources and custom browser docks** load the page you add, in WebView2. That page sees
  the request as it would in a normal browser, including this PC's IP address and whatever cookies
  it sets.
- **Ferrous Link** uses multicast discovery on your local network and connects only to the PC you
  choose. The stream is PIN-encrypted (ChaCha20-Poly1305) when a PIN is set.

Streaming connects only to the RTMP, RTMPS, SRT or WHIP server you configure, and only while you
are live. OBS plugin sources run the plugins you installed and are subject to those plugins' own
behaviour.

## Files on your PC

Settings, scenes, logs and crash reports live in `%APPDATA%\Ferrous Studio`; recordings go to the
folder you choose. Logs and crash reports are never uploaded automatically. When you report a
problem, attach them only if you are comfortable sharing the paths and device names they contain.

## Questions

Open an issue at <https://github.com/KelboLive/FerrousStudio/issues>, or see
[SECURITY.md](SECURITY.md) for reporting a vulnerability privately.
