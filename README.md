# pupinUI

**The home screen of [pupinOS](https://github.com/drobilica/pupinOS).** A launcher, Settings
and a terminal for small handheld screens. Fast to start, quiet when idle, readable at a
glance.

Built first for the M5Stack CardputerZero: a 320x170 panel and a small keyboard.

> **Status:** planned. Design below; no code yet.

## Design

- **Rust, drawn straight to the panel** (`/dev/fb0`), keyboard from evdev. No X, no
  Wayland, no toolkit.
- **Redraws only what changed**, and only the rows that changed are sent to the panel.
- **Sleeps when the screen is off:** no redraws, no timers.
- **Spleen bitmap font**, 8x16 for text (a 40x10 character grid), larger sizes for big
  readouts. Nothing below 14 px.
- **Two themes:** *Instrument* (dark panels, amber focus, cyan data) and *Console*
  (phosphor green on black, solid selection bar). Same layout in both; themes are data.
- **Softkeys** on the number row right under the screen (keys 4-8), with labels drawn
  above them.
- **Starts first.** A system service that needs only the screen and keyboard, so the home
  screen is up while Wi-Fi is still connecting.

## v1

| Part | What it does |
|---|---|
| Launcher | lists installed apps, starts one, hands it the screen and keyboard, takes them back when it exits |
| Settings | Wi-Fi, Bluetooth (including headphones), brightness, screen-off timer, sound, battery, date/time/locale, Updates, About, power off and reboot |
| Terminal | a 40x10 shell on the device keyboard |

Settings talks to NetworkManager, BlueZ and PipeWire over D-Bus; Updates uses apt.

## Later

- **App installer** (v1.1): install, update and remove apps from the pupinOS apt
  repository, built for speed.
- **Shared UI crate:** drawing, font, theme and keyboard code as a library, so other apps
  look and behave the same.

## License

[GPL-3.0-or-later](LICENSE). The Spleen font is BSD-2-Clause, © Frederic Cambus.
