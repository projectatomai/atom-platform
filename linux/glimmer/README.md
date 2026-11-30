# Glimmer for Linux: public Library prototype

Read, search and cache the latest public Glimmer guides in a local window. Search
is local to the loaded snapshot. No third-party endpoints, account cookies,
telemetry, or private Glimmer data. Refresh is explicit. This is not a full
Glimmer port and does not replace the native Mac/iPhone experience.

Use Python 3.10+ with Tk. For distributions that package Tk separately, install
the distribution's Python Tk package. Run from this directory:

```sh
python3 app.py
python3 -m unittest -v
```

The UI uses Tk native widgets, with keyboard focus, a scrollable title list and
body, and Control-R to refresh. Linux screen-reader and high-DPI testing is
still pending. This app is not packaged, signed, or distributed as a binary.
Cached public text is kept in the per-user XDG cache, with no login.

## Glimmer Media local demo

The opt-in Media mode opens a single browser experience for discovery, requests,
library and playback. The demo has one authorized title and filters for Movies,
TV and Music. The server listens only on a new loopback port. Open the URL printed
by the command:

```sh
python3 app.py --media --library "$(mktemp -d)"
```

Search for **Big Buck Bunny**, select **Request**, and choose **Library** and
**Play**. Opening a second tab before the first request lets you repeat the
original request and see the reuse result. The library uses an edition ID and
a single checksum-addressed copy. A first request verifies the pinned SHA-256
before publication. Once imported, repeat requests and playback work with the
source file offline. A clean library directory starts a fresh demo.

The demo trailer was transcoded from the [W3C-hosted Ogg sample](https://media.w3.org/2010/05/bunny/trailer.ogv)
to a browser-compatible MP4. The bundled poster is a resized still from that trailer. © 2008 Blender
Foundation / www.bigbuckbunny.org, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).
See [the Blender Foundation's attribution terms](https://peach.blender.org/about/).
The app scope is local and single-user. It has no downloader client, account
service, or production deployment. The Media route serves the vetted local
edition and no manager or administration routes.
