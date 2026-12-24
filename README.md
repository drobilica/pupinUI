# pupinUI

**The home screen of [pupinOS](https://github.com/drobilica/pupinOS).** A launcher, Settings
and a terminal for small handheld screens. Fast to start, quiet when idle, readable at a
glance.

Built first for the M5Stack CardputerZero: a 320x170 panel and a small keyboard.

> **Status:** 0.5.0: Home, Settings (Display, Battery, Power, Ports, Reset, Wi-Fi,
> Bluetooth, Sound, Updates, Developer, About with a self-test), Terminal, lock, Wi-Fi
> idle-off. Open: "Erase everything", the Cap check. The full hardware check waits for the
> clean reflash ([pupinOS plan](https://github.com/drobilica/pupinOS/blob/main/docs/plan.md#roadmap)).

## Design

- **Rust, drawn straight to the panel** (`/dev/fb0`), keyboard from evdev. No X, no
  Wayland, no toolkit.
- **Redraws only what changed**, and only the rows that changed are sent to the panel.
- **Sleeps when the screen is off:** no redraws, no timers.
- **Spleen bitmap font**, 8x16 for text (a 40x10 character grid), larger sizes for big
  readouts. Nothing below 14 px.
- **Two themes:** *Instrument* (dark panels, amber focus, cyan data) and *Console*
  (phosphor green on black, solid selection bar). Same layout in both; themes are data.
  The theme chosen here is the system theme, which every pupin app uses too.
- **Softkeys** on the number row right under the screen (keys 4-8), with labels drawn
  above them.
- **Starts first.** A system service that needs only the screen and keyboard, so the home
  screen is up while Wi-Fi is still connecting.

## v1

| Part | What it does |
|---|---|
| Launcher | lists installed apps, starts one, hands it the screen and keyboard, takes them back when it exits |
| Settings | Wi-Fi, Bluetooth (including headphones), brightness, screen-off timer, Wi-Fi off after idle, sound, battery, Ext/Grove 5V (off at boot), Updates, About with a self-test, USB debugging, megaLink, reset settings, power off and reboot |
| Terminal | a 40x9 shell on the device keyboard |

Battery Settings keeps up to seven days of readings across reboots. The launcher reads the
gauge every ten minutes while the power engine is reachable.

Settings talks to pupinOS's engines for the battery, display, Wi-Fi, Bluetooth and sound;
Updates uses apt.

## Home

Two layouts, picked in *Settings → Display → Home layout*:

- **Grid** (default): 2x3 tiles, each with a name and one live status line. More than six
  entries go on pages; ← → past the edge turns the page; dots in the status bar show where
  you are.
- **Carousel:** one big entry in the middle (its icon, or its name in a large font), the
  neighbours at the sides.

Settings and Terminal come first, then apps in install order. *Move* (key 6) picks a tile
up; arrows move it, Enter drops it, Esc cancels. The order is saved. Typing letters jumps
to the first name that starts with them; Esc clears. Until typing starts F X Z C are arrows,
so use Shift to start with one of them.

The status bar shows the breadcrumb, Wi-Fi and Bluetooth glyphs when connected, the 24 h
clock (updated once a minute, only while the screen is on) and the battery. Dates follow
`LC_TIME`.

## Keys

| Key | Does |
|---|---|
| arrows (Fn+F X Z C) | move |
| Enter | open |
| Esc | back; on Home, clears the jump text, else opens the menu: Lock, Power off, Reboot |
| hold Tab | lock the screen. Unlock: press any key 3 times within 1.5 s, or hold Tab again. While locked only Fn keys work. A short press is Tab |
| 4-8 | softkeys under the screen |
| a-z on Home | jump to a name (Shift for F X Z C) |
| Fn+H | key help |
| Fn+U / Fn+I | brightness down / up |
| Fn+S / Fn+D | volume down / up |
| Fn+A | mute |
| Fn+J | screenshot to `~/Pictures/pupinui/` as PNG |
| Shift+↑ ↓ | arrows; in the Terminal, scroll back |
| Ctrl, Alt + key | for the Terminal |

The Fn shortcuts only work while pupinUI has the screen; a running app gets every key.

## Terminal

*Terminal* on Home runs the user's login shell (`$SHELL`, else the one in `/etc/passwd`,
else `/bin/bash`, else `/bin/sh`) in `$HOME` on a pseudo-terminal, 40x9 under the status
bar, with `TERM=linux`. Every key goes to the shell, numbers, Esc and F X Z C included;
Tab is a short press; Ctrl and Alt combinations work. Shift+↑ ↓ scroll back through the
last 500 lines; any other key returns to the bottom.

**Esc** at the prompt closes the shell and goes back to Home (while a program runs, Esc goes to it); the next open starts a
clean one. **Enter** on the Fn+H key list goes Home and keeps the shell running. `exit` ends it.

The emulator covers what the Linux console's terminfo uses: cursor movement, erase, scroll
regions, insert and delete, the 8 colours and their bright forms (256 and RGB colours
mapped to the nearest), bold, underline, reverse, the line-drawing set, saved cursor,
cursor visibility, application cursor keys and the alternate screen (1049). The shell is
read while the screen is off, so it never stalls; it is not read while an app has the
screen.

## Power

After the screen-off time (Settings → Display) the screen dims to 20%, then goes dark 10 s
later. pupinOS's display engine keeps the brightness, screen-off time and theme, and sets the
backlight; pupinUI asks it for on, dim and off, and follows changes made over megaLink. Any key wakes it, and that key does nothing else. While the screen is off pupinUI
does no work at all: no timers, no redraws, no file watching. A held key repeats for at
most 10 s and does not keep the screen on.

The battery, power off and reboot come from pupinOS's power engine (`pupinos-system`), the
same one megaLink and scripts use. At 15% battery pupinUI shows a warning once and the
battery turns red; the warning comes back after charging or above 18%. At 7% (two readings
5 s apart, and a cell voltage that agrees) it counts down 10 s and powers off cleanly.
Plugging in a charger stops the countdown, and so does the gauge reading 10% or more. If
power off fails, it is not tried again until the battery is no longer empty. This also
works while an app is running: the app is asked to quit first. A power off or reboot asked
for elsewhere (`megalink call:power:reboot`) shows here too.

## Updates

On pupinOS, *Settings → Updates* checks for and installs updates through
`/usr/lib/pupinos/updates` (run with `sudo -n`), which runs apt in its own systemd unit, so
leaving the page or restarting the home screen does not stop it. The page shows how many
updates there are and apt's last line while it works. Afterwards it offers *Reboot to
finish* when a new kernel waits for its trial boot, or *Restart home screen* when a new
pupinUI was installed; the restart ends the process and systemd starts the new version.
Every reboot goes through `/usr/lib/pupinos/kernel-trial reboot` when it exists. The page
says *coming* when the helper is missing; the simulator uses `samples/fake-updates`.

## Sound

*Settings → Sound* shows the output volume (← → in 5% steps, at most 100%), mute and the
current output device. Fn+S, Fn+D and Fn+A work on every screen pupinUI draws and show the
level in a toast. The page is a client of pupinOS's sound engine, which runs as the device
user next to its PipeWire, so `megalink sound …` and changes made elsewhere (a headset
connecting) show here too; without an output the page says why. The simulator answers with a
sample output.

Commands never run on the UI thread: each backend has one worker thread that runs its
requests in order, each with a time limit, and wakes the main loop when it is done.

## Wi-Fi

*Settings → Wi-Fi* turns Wi-Fi on and off, shows the current network with its signal and
address, and lists the networks nearby (*Scan*, key 6, looks again). Enter connects: saved
and open networks at once, others after typing the password (every key types, numbers too;
Esc cancels). 802.1X networks are not supported yet. *Forget* deletes a saved network after
a confirmation. The page is a client of pupinOS's Wi-Fi engine, which also turns Wi-Fi off a
while after the screen goes off (*Settings → Display → Wi-Fi off*) and back on with it, so
`megalink wifi …` changes show here too. Without the engine the page says *not available*;
the simulator answers with sample networks.

## Bluetooth

*Settings → Bluetooth* turns Bluetooth on and off and lists paired devices, connected or
not. *Scan* (key 6) looks for new devices for 10 s; Enter pairs a new one, trusts and
connects it, connects a paired one or disconnects a connected one. While pairing, a code to
type on a keyboard shows on the page; a code to compare asks Yes (Enter) or No (Esc); a
device that wants a code typed here opens a page to type it. *Forget* removes a pairing after
a confirmation. The page is a client of pupinOS's Bluetooth engine, so `megalink bluetooth …`
pairings and prompts show here too; without the engine the page says *not available*. The
simulator answers with sample devices, one for each kind of prompt.

## Self-test

*Settings → About → Self-test* (Enter) checks the hardware; nothing runs until it is
started. Esc stops it; the steps not done count as skipped.

1. **Screen:** red, green, blue and white fill the panel; then *Pass* or *Fail*.
2. **Keys:** a picture of the built-in keyboard; each key lights once pressed (by its
   matrix position, so Shift, Fn, Sym, Ctrl and Alt count too). All 46 pass; Esc twice gives up.
3. **Battery:** the gauge reports a level, a known state, and a sane voltage and temperature.
4. **Sound:** `pw-play` plays a short tone (no stream stays open); *Yes* or *No*.
5. **IR:** `ir-ctl` sends an NEC code on the transmitter while the receiver is read; it
   passes when the 9 ms leader comes back. The two face apart: on the test device 1 run in
   6 saw the frame, the others a single stray pulse.
6. **Wi-Fi/BT:** both adapters present, and their state.
7. **Cap:** skipped. Its I2C address is not known, so no bus is scanned; the line says
   whether `/dev/i2c-*` is open to the user.

The results show as a list (the selected step's detail below it) and go to
`~/.local/state/pupinui/selftest.txt` (`$XDG_STATE_HOME`): a `time` line, then
`<step> pass|fail|skipped <detail>` per step.

## USB debugging

On pupinOS, *Settings → Developer* turns adbd on and off through
`/usr/lib/pupinos/usb-debugging` (off by default; the state lives in systemd, not in
settings.txt), shows whether a computer is attached, explains the OTG
switch, and lists approved computers, each of which can be revoked after a confirmation.
The same page switches megaLink on and off (the remote screen, keys and app control used by
the `megalink` tools in [pupin-sdk](https://github.com/drobilica/pupin-sdk); off by default)
through `/usr/lib/pupinos/megalinkctl`. The page is hidden when neither helper exists.

While USB debugging is on, pupinUI stays connected to adbd's framework socket
(`/dev/socket/adbd`). When an unknown computer connects, adbd asks; pupinUI wakes the
screen and shows the computer's `user@host` and key fingerprint over whatever is on screen:
*Allow once*, *Always allow* (saved through the helper) or *Deny*, which is selected first.
While an app has the screen, or the battery counts down, the question waits; the computer
shows "unauthorized" until it is answered. The socket is watched with inotify and
reconnected after adbd restarts; nothing polls.

In the simulator, `samples/fake-adb` and `samples/fake-megalink` stand in for the helpers,
and adbd's socket is `<runtime>/adbd` (or `$PUPINUI_ADB_SOCKET`).

## Apps

An app is a `.desktop` file in `/usr/share/pupinui/apps/`:

```ini
[Desktop Entry]
Type=Application
Name=Weather Station
Comment=Sensors nearby
Exec=/usr/bin/weather
X-Pupin-Icon=/usr/share/pupinui/icons/weather.png
X-Pupin-Status=weather
```

- `Exec` follows the desktop-entry rules (quotes, `%` codes dropped).
- `X-Pupin-Icon` (or `Icon`, if it ends in `.png`): a small pixel-art PNG, drawn at 64x64
  in the carousel. Without one, the carousel shows the name in a large font.
- `X-Pupin-Status`: the id of the app's status line; the default is the file name.
- `X-Pupin-Text=true`: the app answers screen text asks, so `megalink text` and `until:` work
  inside it. pupinUI passes one end of a socket pair in `PUPINUI_TEXT_FD`; pupin-gfx's
  `ScreenText` answers on it (see pupin-sdk's `examples/hello.rs`).
- `Hidden`, `NoDisplay` and `Terminal=true` entries are skipped.

Entries in `/usr/share/APPLaunch/applications/` are shown too, read-only.

When the user opens an app, pupinUI stops drawing, releases the keyboard and waits. When
the app exits it takes the keyboard back, resets the panel and redraws. The five tool apps use **Esc** to go back one level or quit at the root.
They report activity over a private launcher socket. The launcher controls the idle timer.
A dim or dark screen pauses app frames. Held Tab during Scan & save returns to the lock
screen with the radio still running. For older apps without this support, **Esc twice** within
0.4 s asks the app to quit (SIGTERM, then SIGKILL after a few seconds); the app still sees
both Escs. An app that grabs the keyboard hides its keys from pupinUI, so this does not work there. One app runs at a
time, in its own process group, with stdin from `/dev/null`. If it crashes or exits with
an error, a message says so. When pupinUI is stopped, or the battery is empty, the app's
process group gets SIGTERM and, 3 s later, SIGKILL.

An app id (the file name) may use letters, digits, `.`, `_` and `-`. Files over 64 KiB are
skipped; names are cut at 64 characters.

### Status lines and messages

An app tells the home screen something by writing a small file. Both folders are passed to
the app in its environment:

| File | Env var | Shows |
|---|---|---|
| `$XDG_RUNTIME_DIR/pupinui/status/<id>` | `PUPINUI_STATUS_DIR` | the tile's status line |
| `$XDG_RUNTIME_DIR/pupinui/toast/<id>` | `PUPINUI_TOAST_DIR` | a short message at the top |

The first line sets the tile or toast. A status file can opt into a public lock-screen card
with a second line starting with `lock:` and an optional third line of detail. For example,

```text
RX · Scanning
lock:Scan & save · Scanning
2 remotes found
```

Only include public information. Clear or remove the status file when the activity ends.
Cards rotate by app ID on the minute and refresh on wake. The clock uses 32×64 cells.
Each line is limited to 40 characters, from a regular file (symlinks are
ignored). Write to a temporary name and rename it into place. The folders must belong to
the user with mode 700, or pupinUI does without them. `PUPINUI_APP_ID` holds the app's `<id>`. Files are read when they change, only
while the screen is on. Status lines changed while it is off show up when it wakes;
messages sent while it is off are dropped, and each message is shown once.

```sh
echo "18°C 54%" > "$PUPINUI_STATUS_DIR/.weather.tmp" && mv "$PUPINUI_STATUS_DIR/.weather.tmp" "$PUPINUI_STATUS_DIR/weather"
```

## Settings file

`~/.config/pupinui/settings.txt` (or `$XDG_CONFIG_HOME/pupinui`, or `$PUPINUI_CONFIG`),
one `key: value` per line: `home` (`grid`/`carousel`), `order`, `bridge` (`on`/`off`).
`theme`, `brightness`, `screen_off` and `wifi_idle` from older versions
are handed to the display and Wi-Fi engines once.

## Building

Rust 1.88 or newer.

```sh
cargo test --workspace
cargo run                        # the simulator window, with sample apps
```

In the simulator, F5/F6 are brightness, F7/F8 volume, F9 mute, F12 screenshot, and clicking
a softkey label presses it. To run it without a display:
`XMODIFIERS=@im=none xvfb-run -a cargo run`.

For the device, a static arm64 binary needs only `rustup target add
aarch64-unknown-linux-musl`:

```sh
./deploy.sh    # build the package, install it on the device, restart and check it runs
```

`deploy.sh` reaches the device over USB debugging (ADB) or SSH (`PUPINUI_HOST=user@host` or
`.pupinui-host`). It installs a `<version>-1+dev<time>` package, so apt keeps it until a release with a
newer workspace version.

On the device it runs as the normal login user (`pupinui device`), with access to the
framebuffer and input.

### Package

`packaging/build-deb.sh` builds `dist/pupinui_<version>-<rev>_arm64.deb` on any Linux host.
CI builds it on every push. After tests and simulator checks pass on main, a new workspace
version (minor or patch) is published once as a tagged GitHub release. The pupinOS apt
repository picks it up within the hour. Same-version pushes do not replace published packages.
The package installs:

- `pupinui.service`: starts the home screen at boot as the first user (uid 1000), needing
  only the screen and keyboard, no login session. The systemd generator orders it after
  first-boot setup until the completion marker and state directory exist.
  A reset by the early panel helper is consumed once. Restarts reset the panel again.
  Boot messages include uptime since the kernel started because journald may start later.
  USB status and retries for engine
  sockets that appear after Home run in the background. Status and message folders are under
  `/run/pupinui` (`$PUPINUI_RUNTIME`); `/run/pupinui/ready` appears once the first frame is
  on the screen.
- A fallback: after three failures in a row, each within a minute, the version from before
  the last upgrade runs; if that fails three times too, `pupinui-console.service` puts a
  text console with automatic login on the screen.
- Upgrades do not restart the running home screen; the new version starts the next time.

### Driving it remotely

With `PUPINUI_BRIDGE=1` (or `bridge: on`), pupinUI listens on 127.0.0.1, TCP port 7879,
for key presses, screen text and screenshots, with a token from
`~/.config/pupinui/bridge-token`. `ctl` reaches it through an SSH tunnel and reads the
token over SSH:

```sh
pupinui ctl user@device right right enter wait:500 text shot:home.png
```

## Code

`crates/pupinui` is the home screen, Settings and the Terminal. The drawing, fonts, themes,
widgets, keyboard, simulator and bridge come from the `pupin-gfx` crate in
[pupin-sdk](https://github.com/drobilica/pupin-sdk), shared with any app that wants to look
the same.

## License

pupinUI is [GPL-3.0-or-later](LICENSE). The `pupin-gfx` crate is
[MIT](https://github.com/drobilica/pupin-sdk/blob/main/LICENSE); its framebuffer flush and keyboard code come from
zerotag (MIT, © sukoshi1507). The Spleen font is BSD-2-Clause, © Frederic Cambus
([license](https://github.com/drobilica/pupin-sdk/blob/main/crates/pupin-gfx/assets/fonts/LICENSE.spleen)).
