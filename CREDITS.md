# Credits

Treile's code is its own. These projects shaped its approach; the spec
([docs/spec.md §14](docs/spec.md#14-research-notes-and-credits)) says what was taken from each and
where.

| Project | License | What Treile borrows |
| --- | --- | --- |
| [Beszel](https://github.com/henrygd/beszel) | MIT | One small agent per host; systemd units listed with `ListUnitsByPatterns` after a bus probe; the compact unit state enum; a `journalctl` permission probe before offering logs; Docker through the Engine API socket; alert thresholds with a minimum duration |
| [Prometheus node_exporter](https://github.com/prometheus/node_exporter) | Apache-2.0 | Idea of the textfile collector: programs report by writing a file (temporary name, then rename) into a directory the agent reads; Treile's checks |
| [ntfy](https://github.com/binwiederhier/ntfy) | Apache-2.0 / GPL-2.0 | Used as a service, no code: phone notifications, replaced in place through `X-Sequence-ID` |
| [Cockpit](https://github.com/cockpit-project/cockpit) | LGPL-2.1-or-later | Approach only, no code: journal reads through `journalctl -q --output=json` with cursors to resume |
| [VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor) / [winvd](https://crates.io/crates/winvd) | MIT | Moving windows between Windows virtual desktops through the undocumented COM interface |
| [VD.ahk](https://github.com/FuPeiJiang/VD.ahk) | MIT | Idea: a table of interface IIDs keyed by Windows build, picked at runtime |
| [Chromium](https://chromium.googlesource.com/chromium/src/) | BSD-3-Clause | Full-screen detection: `SHQueryUserNotificationState` plus "foreground window covers its monitor" |
