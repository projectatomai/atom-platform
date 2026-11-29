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
