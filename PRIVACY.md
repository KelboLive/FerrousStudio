# Privacy

Ferrous Studio runs on your PC. There is no account, no telemetry, no analytics and no advertising,
and the application never uploads your recordings, scenes, settings, microphone or screen on its own.

## Network connections

This is everything the app connects to:

- **Update check.** When it starts, Ferrous Studio reads two small files from its releases on GitHub to see if there is a
  newer version. Nothing about you or your PC is sent, but GitHub sees your IP address, as any website does. If you click
  **Update now**, it downloads the new version from there too. It never downloads or installs anything without that click.
  Turn it off in **Settings → General**; **Help → Check for updates…** then only looks
  when you ask.
- **Setup.** If you leave **Check my upload speed** on, it sends random data to `speed.cloudflare.com` for about 8
  seconds. For Twitch it also gets the public server list from `ingest.twitch.tv`, and tries the closest ones in Twitch's
  test mode if you typed in your stream key.
- **Before you go live.** Eric checks that your streaming server answers.
- **Streaming.** Only to the servers you set, and only while you are live.
- **TikTok LIVE**, if you use it. You sign in through Streamlabs in your browser. The app then talks to Streamlabs to
  open and close your room, and to TikTok for chat, gifts, pictures of gifts and
  viewers, and your own profile picture. Your sign-in is kept in Windows Credential
  Manager on your PC.
- **Web page sources and panels** load the page you add, which sees the same as it would in a browser.
- **Links you click** in the app, such as release notes or **Buy me a coffee**, open in your browser.
- **Media sources** open the address you type in.
- **Ferrous Link** looks for other PCs on your own network, and connects to the one you choose. With a PIN the connection
  is encrypted.
- **Remote control** is off until you turn it on, and other PCs can't use it unless you allow that too.

OBS plugins you use follow their own rules.

## Files on your PC

**Rehearse** makes a short test video on your PC and deletes it when you close its window. It is never sent anywhere.

Settings, scenes, logs and crash reports live in `%APPDATA%\Ferrous Studio`; recordings go to the
folder you choose. Logs and crash reports are never uploaded automatically. When you report a
problem, attach them only if you are comfortable sharing the paths and device names they contain.

## Questions

Open an issue at <https://github.com/KelboLive/FerrousStudio/issues>, or see
[SECURITY.md](SECURITY.md) for reporting a vulnerability privately.
