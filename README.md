# Rimkey

Hold a key, and your laptop's touchpad becomes a set of sliders, buttons and drawn shortcuts. Let go, and it is a touchpad again. Rimkey runs on Linux and Windows.

<p align="center">
  <img src="docs/images/overlay.gif" width="640" alt="The Rimkey overlay, a picture of the touchpad. At first the canvas in the middle shows a circle, a tick and a Z. A finger slides up the right edge and the volume rises from 43 to 70%. It slides along the bottom and playback jumps 15 seconds forward. Then it draws a circle on the canvas and the overlay answers with Launcher, and with the name Circle in smaller text below it.">
</p>

The key is left Alt unless you choose another one. Rimkey calls it the trigger key. While you hold it, the overlay shows a picture of the touchpad on the screen, so you can see which part your finger is on.

- [What each part of the touchpad does](#what-each-part-of-the-touchpad-does)
- [What has been tested](#what-has-been-tested)
- [Install on Linux](#install-on-linux)
- [Install on Windows](#install-on-windows)
- [First use](#first-use)
- [Customise it](#customise-it)
- [Shapes](#shapes)
- [Configuration file](#configuration-file)
- [Commands](#commands)
- [Troubleshooting](#troubleshooting)
- [How it works, and what it does with your keys](#how-it-works-and-what-it-does-with-your-keys)
- [Build and test](#build-and-test)
- [Limits](#limits)
- [Licence](#licence)

## What each part of the touchpad does

The touchpad has five zones: four edges, and the canvas in the middle. These are the defaults, and you can change all of them.

| Zone | What you do | What happens |
| --- | --- | --- |
| Left edge | Slide up or down | Screen brightness, 1% for every 0.5 mm |
| Right edge | Slide up or down | Volume, 1% for every 0.5 mm |
| Bottom edge | Slide right or left | Playback jumps 5 seconds forward or back for every 8 mm |
| Top edge | Tap one of five buttons | Screenshot, Play/Pause, Mute, Mic mute, Empty workspace |
| Canvas | Draw a shape | A circle opens the launcher, a tick takes a screenshot, a Z locks the screen |

<p align="center">
  <img src="docs/images/overlay-volume.png" width="49%" alt="The overlay during a slide on the right edge. The edge has a blue tint, a white mark shows where the finger is, and the canvas reads Volume 63% above a scale.">
  <img src="docs/images/overlay-drawing.png" width="49%" alt="The overlay while a circle is drawn on the canvas. The line so far is white, with a dot where the finger is.">
</p>

- A slider moves by how far your finger slides, not by where it lands. Touching the right edge does not make the volume jump.
- Volume stops at 100%. Brightness stops at 1%, so the screen does not go black.
- A finger belongs to the zone where it landed until you lift it. You can slide past the end of an edge.
- A button runs when you lift your finger. To change your mind, slide off the button before you lift.
- Only the first finger counts. The others are ignored.
- Screenshot waits until you release the trigger key. On Linux you then select a part of the screen, and the picture goes to the clipboard and to the `Screenshots` folder in your Pictures folder. On Windows it opens the screen selection of the Snipping Tool.

## What has been tested

| System | State |
| --- | --- |
| Linux with Hyprland | Works |
| Linux with Sway or KDE Plasma | Should work, because they have the `wlr-layer-shell` protocol. Not tested |
| Linux with GNOME, or with X11 | Does not work |
| Windows 11 | Worked in a virtual machine with a virtual precision touchpad: touches and keys, overlay, settings, tray icon, actions and installer. Not tested on a real laptop |
| Windows 10 | Not tested |

On Windows, brightness on a real laptop screen and the use of two monitors are not tested either.

## Install on Linux

No version has been released yet, so you build Rimkey yourself.

### What you need

- A laptop touchpad that reports each finger separately. Mice do not work.
- A Wayland compositor with the `wlr-layer-shell` protocol. See [what has been tested](#what-has-been-tested).
- systemd. Rimkey uses it to start at login and to check whether the screen is locked.
- The tools for the actions you want to use:

| Action | Tools |
| --- | --- |
| Volume, Mute, Mic mute | `wpctl`, from WirePlumber, with PipeWire running |
| Brightness | `brightnessctl` |
| Seek, Play/Pause, Next track, Previous track | `playerctl` |
| Screenshot | `slurp`, `grim`, and `wl-copy` from wl-clipboard |
| Launcher | `rofi`, `fuzzel` or `wofi`. The first one found is used, in that order |
| Lock screen | `hypridle` or `swayidle` if one of them is running, otherwise `hyprlock` |
| Empty workspace | Hyprland, with a Lua config or with the classic `hyprland.conf` |

A missing tool only affects its own action. Rimkey then shows a message such as "playerctl is not installed".

### 1. Allow Rimkey to use the touchpad

Rimkey reads the touchpad and keyboard directly from the kernel, and uses `/dev/uinput` to [press one key](#how-it-works-and-what-it-does-with-your-keys). By default, Linux allows a normal user neither.

**Know this first:** this permission is not limited to Rimkey. After the change, every program you run can read all your keys, passwords included, and can press keys itself. You can [undo it](#undo-the-permission) at any time.

These commands allow both:

```sh
sudo usermod -aG input $USER
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' |
  sudo tee /etc/udev/rules.d/60-rimkey.rules
```

Then restart the computer.

The second command may not be needed. If `ls -l /dev/uinput` already shows `crw-rw----` and the group `input`, another package has set it up.

#### Undo the permission

```sh
sudo gpasswd -d $USER input
sudo rm /etc/udev/rules.d/60-rimkey.rules
```

Then log out and back in. Rimkey does not work after this. Stay in the `input` group if another program needs it.

### 2. Build and install

You need a current stable [Rust](https://rustup.rs) (1.89 is the oldest its dependencies accept, 1.100 is what it was built with), `make`, a C compiler, `pkg-config`, and the development files of xkbcommon. Those are in `libxkbcommon-dev` on Debian and Ubuntu, `libxkbcommon-devel` on Fedora and `libxkbcommon` on Arch.

Clone this repository with `git`. Then run this in its folder:

```sh
make install
systemctl --user enable --now rimkey.service
```

`make install` puts everything under `~/.local` and does not need `sudo`. To type `rimkey` in a terminal, you need `~/.local/bin` in your `PATH`.

Do not install Rimkey with `cargo install` from crates.io. It needs patched copies of two libraries, which are in [`vendor/`](vendor), and such an installation would leave the patches out.

The service starts together with `graphical-session.target`. It also needs `WAYLAND_DISPLAY` in the environment of your systemd user session. If your compositor does not take care of both, skip the `systemctl` command and let your compositor run `~/.local/bin/rimkey daemon` at login.

### 3. On Hyprland, turn off the fade

Hyprland fades the overlay in, which makes it look slow. With a Lua config, add this to `~/.config/hypr/hyprland.lua`. It was tested on Hyprland 0.57:

```lua
hl.layer_rule({ match = { namespace = "rimkey" }, no_anim = true })
```

With the classic `hyprland.conf`, use one of these lines. They follow Hyprland's documentation for [0.54](https://wiki.hypr.land/0.54.0/Configuring/Window-Rules/) and [0.52](https://wiki.hypr.land/0.52.0/Configuring/Window-Rules/) and have not been tested with Rimkey:

```ini
# Hyprland 0.53 and 0.54
layerrule = no_anim on, match:namespace rimkey

# Hyprland 0.52 and older
layerrule = noanim, rimkey
```

### Update or uninstall

To update, run this in the folder of the repository:

```sh
git pull
make install
systemctl --user daemon-reload
systemctl --user restart rimkey.service
```

`make uninstall` stops Rimkey and removes what `make install` added. It leaves your settings in `~/.config/rimkey`. The permission from step 1 also stays until you [undo it](#undo-the-permission).

## Install on Windows

You need:

- 64-bit Windows. The installer refuses anything older than Windows 10 version 1809. See [what has been tested](#what-has-been-tested).
- A precision touchpad, the kind that Windows reads with its own driver. Rimkey does not see other touchpads, because their drivers show them to Windows as a mouse. If Rimkey finds no precision touchpad, it says so when it starts.

You do not need to install any other tools. Every action uses parts of Windows itself.

1. Get the installer. No version has been released yet, so there is nothing to download. [Build it yourself](#build-on-windows), which gives you `rimkey-0.1.0-setup.exe`.
2. Run it. It does not need administrator rights and installs Rimkey only for you. It asks whether to start Rimkey at login.
3. Leave **Start Rimkey** ticked on the last page. Rimkey then starts and its settings window opens.

The installer is not signed. SmartScreen, the part of Windows that checks downloaded programs, may therefore show "Windows protected your PC". Nobody has seen this in testing so far. If it appears and you trust where your copy came from, click **More info**, then **Run anyway**.

While Rimkey runs, it has an icon beside the clock. Windows may keep it behind the small arrow there. Click the icon to open the settings. Right-click it for **Settings**, **Start at login** and **Quit**. After you quit, open Rimkey from the Start menu to start it again.

Some names are different on Windows:

| Linux | Windows |
| --- | --- |
| Empty workspace | New desktop |
| Launcher | Start menu |
| Super | Win |

To update, run the newer installer. It closes Rimkey, replaces it and keeps your settings. If the settings window has changes you have not saved, the installer asks you to save or discard them first.

To uninstall, open **Apps** in the Windows settings and remove Rimkey from the list of installed apps. Your configuration file stays in `%APPDATA%\rimkey`. Delete that folder if you do not want it any more.

## First use

1. Take your fingers off the touchpad and hold left Alt. After a moment the picture of the touchpad appears near the bottom of the screen.
2. Keep holding. Put one finger on the right edge of the touchpad and slide up. The volume rises.
3. Lift your finger, then draw a circle on the canvas in the middle. The launcher opens. On Windows it is the Start menu.
4. Release left Alt. The touchpad moves the pointer again.

You do not have to wait for the picture. If you touch the touchpad right after pressing the key, you get a small readout instead. It turns into the whole picture when no finger has touched for a moment.

<p align="center">
  <img src="docs/images/overlay-compact.png" width="340" alt="The small readout: a blue line at its left end, then Volume, and 63% in large figures on the right.">
</p>

Your keyboard shortcuts still work. If you press another key while you hold left Alt, as in Alt+Tab, Rimkey steps back until you press left Alt again.

## Customise it

Open **Rimkey** from your application launcher or the Start menu, or run `rimkey settings`.

<p align="center">
  <img src="docs/images/settings-zones.png" width="760" alt="The settings window. A row of keys at the top, with left Alt lit and the delay of 200 ms on the space bar. Below it a picture of the touchpad with the right edge selected, in blue with a white frame. Under that the settings of the right edge: Volume, Brightness, Seek, Buttons or Off, then width, speed and colour. The last line says that Rimkey is running.">
</p>

The window looks like the lower half of a laptop. The keyboard row is at the top, the touchpad is in the middle, and the settings of what you selected are below it.

**Keyboard row.** Click a key to make it the trigger key: Ctrl, Super (Win on Windows) or Alt on either side, or Menu. The number on the space bar is how many milliseconds you hold the key before the overlay appears.

**Touchpad.** Click an edge, a button or the canvas to see its settings. A white frame shows what is selected. To make an edge larger or smaller, drag its inner border. An edge that is off stays as a thin strip that says "Off", so you can still click it. The canvas then reaches to the rim of the touchpad there, and you can draw shapes on that part too.

**An edge.** Choose Volume, Brightness, Seek, Buttons or Off. Any edge can do any of these.

- **Width** or **Height** is how far the edge reaches into the touchpad.
- **Speed** 2 needs half the distance for the same change. 0.5 needs twice the distance. Buttons do not have it.
- **Step** is how many seconds Seek jumps at a time.
- **Colour** is the colour of the edge in the overlay. Pick one or type it as `#rrggbb`.

Width, height and speed can have a decimal point or a decimal comma.

**A button.** An edge can have 1 to 10 buttons. The large text is the label. Click it and type to rename the button. The arrows move the button, and **Add** and **Remove** change how many there are. **Whole edge** goes back to the settings of the edge. Choose one of the [actions](#actions), or **Command** to run a shell command you type.

**Save** and **Revert** appear only while you have changes that are not saved. If a value is wrong, the line at the bottom says which one, **Show** takes you to it, and you cannot save until you correct it. If Rimkey is running, it uses the saved settings at once, or as soon as you release the trigger key. **Reset to defaults** asks first and also changes nothing until you save.

The bottom line also says whether Rimkey is running, and how to start it if it is not.

## Shapes

A shape is something you draw on the canvas with one finger, without lifting it. Rimkey comes with a circle, a tick and a Z. The overlay shows your shapes on the canvas. When you draw one, it shows the action that ran and the name of the shape below it. For a custom command it shows only the name of the shape.

Click the canvas in the settings window to see all shapes. Click a shape to rename it, choose its action, record it again, turn it off or remove it.

<p align="center">
  <img src="docs/images/settings-shapes.png" width="760" alt="The settings window with the canvas selected, in a white frame. Below the touchpad are the circle, the tick and the Z, each with its name and action, and the buttons Test shapes and Record a new shape.">
</p>

To add your own:

1. Click the canvas, then **Record a new shape**.
2. Draw the shape three times. You can use the whole touchpad. It does not move the pointer while you record. Backspace takes back the last drawing, and Esc cancels. Recording also stops after 20 seconds without a touch, or when you switch to another window.
3. Read what Rimkey says about the three drawings, which it calls samples. It warns you if they differ a lot or look like another shape. Press **Use these**, or **Record again** to start over.
4. Type a name, choose an action, then press **Save**.

<p align="center">
  <img src="docs/images/settings-recording.png" width="760" alt="Recording a shape. The second circle is being drawn in the picture of the touchpad. Below it are the first circle, the second so far and an empty place for the third. The window says Draw it, 2 of 3, that the touchpad does not move the pointer now, that Esc cancels and Backspace undoes, and that recording stops in 20 seconds without a touch.">
</p>

**Test shapes** lets you draw as often as you like and shows what each drawing matches, without running anything.

What counts, and what does not:

- Size, place and drawing direction do not matter. You can start a closed shape such as a circle anywhere.
- Rotation does matter. Up to about 10 degrees is fine.
- A drawing must be at least 5 mm long. Anything shorter is ignored.
- If nothing is close enough, the overlay says "No match" and nothing runs.
- A shape that is turned off is still compared. If your drawing is closest to it, you get "No match". Remove the shape if it gets in the way.

If Rimkey often misses a shape, record it again in your own hand: select the shape and press **Record again**. Then draw it a few times under **Test shapes**, which shows the name of the shape it finds and runs nothing. A stroke that looks like none of your shapes runs nothing either, so a miss does no harm.

How close is close enough has so far been tuned on simulated strokes, not on drawings by real people.

## Configuration file

The settings window writes this file. You can also edit it yourself. Rimkey notices the change and reads it again.

- Linux: `~/.config/rimkey/config.toml`, or `$XDG_CONFIG_HOME/rimkey/config.toml` if that is set
- Windows: `%APPDATA%\rimkey\config.toml`

You only need to write what you want to change. Anything you leave out has its default, and the file itself may be missing. A misspelled setting is an error, and Rimkey says on which line it is. The settings window writes the whole file again when you save, so comments you added are lost.

This example contains every setting:

```toml
trigger_key = "right_ctrl"
overlay_delay_ms = 150

[edges.left]
enabled = false

[edges.right]
size_mm = 14.0
color = "#4da3ff"
sensitivity = 1.5
behavior = "volume"

[edges.bottom]
behavior = { seek = { seconds = 10 } }

[[edges.top.behavior.buttons]]
label = "Next"
action = "next_track"

[[edges.top.behavior.buttons]]
label = "Files"
action = { command = "xdg-open ~" }

[[shapes]]
name = "Corner"
action = "lock_screen"
enabled = true
samples = [
  [[0.0, 0.0], [0.0, 20.0], [15.0, 20.0]],
  [[0.0, 0.0], [0.0, 22.0], [16.0, 22.0]],
  [[0.0, 0.0], [0.0, 18.0], [15.0, 18.0]],
]
```

### General

| Setting | Values | Default |
| --- | --- | --- |
| `trigger_key` | `"left_alt"`, `"right_alt"`, `"left_ctrl"`, `"right_ctrl"`, `"left_super"`, `"right_super"`, `"menu"` | `"left_alt"` |
| `overlay_delay_ms` | Whole number from 0 to 5000 | `200` |

### Edges

There are four: `[edges.left]`, `[edges.right]`, `[edges.top]` and `[edges.bottom]`.

| Setting | Values | Default |
| --- | --- | --- |
| `enabled` | `true`, `false` | `true` |
| `size_mm` | 1 to 100 | `12.0` for left and right, `10.0` for top and bottom |
| `color` | `"#rrggbb"` | left `"#f5b83d"`, right `"#4da3ff"`, top `"#e5738f"`, bottom `"#4fd19c"` |
| `sensitivity` | 0.1 to 10. The settings window calls it **Speed**. It has no effect on buttons | `1.0` |
| `behavior` | See below | left brightness, right volume, top buttons, bottom seek |

On a touchpad less than 100 mm wide or 50 mm high, the default sizes shrink in proportion. The edges must leave at least 10 mm by 10 mm for the canvas. An edge that is off takes no room.

| `behavior` | Meaning |
| --- | --- |
| `"volume"` | Volume slider |
| `"brightness"` | Brightness slider |
| `"seek"` | Seek in steps of 5 seconds |
| `{ seek = { seconds = 10 } }` | Seek in steps of your choice. `seconds` is a whole number from 1 to 600 |
| `{ buttons = [ ... ] }` | 1 to 10 buttons, each with a `label` and an `action`. The order is left to right, or top to bottom on the left and right edges |

The top edge has these buttons by default: `screenshot`, `play_pause`, `mute`, `mic_mute` and `empty_workspace`. If you write any buttons, they replace all five.

### Shapes

Each `[[shapes]]` is one shape. If you write any, they replace the circle, the tick and the Z. `shapes = []` at the top of the file gives you none.

| Setting | Values | Default |
| --- | --- | --- |
| `name` | Any text that is not empty | Required |
| `action` | See below | Required |
| `enabled` | `true`, `false` | `true` |
| `samples` | Exactly three drawings. Each is a list of up to 1000 `[x, y]` points in millimetres, from -1000 to 1000, with y growing downwards, and at least 5 mm long | Required |

It is easier to record the samples in the settings window than to write them.

### Actions

| `action` | Name in the settings window |
| --- | --- |
| `"screenshot"` | Screenshot |
| `"play_pause"` | Play/Pause |
| `"next_track"` | Next track |
| `"previous_track"` | Previous track |
| `"mute"` | Mute |
| `"mic_mute"` | Mic mute |
| `"empty_workspace"` | Empty workspace, or New desktop on Windows |
| `"launcher"` | Launcher, or Start menu on Windows |
| `"lock_screen"` | Lock screen |
| `{ command = "..." }` | Command, a shell command of your own. The text must not be empty |

On Linux a custom command runs with `sh -c`. On Windows it runs with `cmd /C`, without a console window. Put a command with backslashes in single quotes, as in `{ command = 'start C:\Windows' }`. If a command fails within its first five seconds, the overlay says so.

While the screen is locked, or another user's session is on it, Rimkey still changes volume, brightness and playback. It refuses custom commands, Screenshot, Launcher, Lock screen and Empty workspace.

## Commands

| Command | What it does |
| --- | --- |
| `rimkey daemon` | Runs the background part, which handles the touchpad and draws the overlay |
| `rimkey settings` | Opens the settings window |
| `rimkey --help` | Lists the commands and options |
| `rimkey --version` | Shows the version |

`rimkey daemon` has these options:

| Option | What it does |
| --- | --- |
| `--dry-run` | Prints what Rimkey would do and runs no action. It shows no overlay, and still takes the touchpad while you hold the trigger key |
| `--touchpad PATH` | Uses only this touchpad, such as `/dev/input/event5`. Linux only |
| `--keyboard PATH` | Uses only this keyboard. Linux only |

## Troubleshooting

### Linux

The log usually says what is wrong:

```sh
journalctl --user -u rimkey.service -e
```

**"Rimkey may not read the touchpad and keyboard" or "Rimkey may not use /dev/uinput".** Do [step 1 of the installation](#1-allow-rimkey-to-use-the-touchpad), restart the computer, and check that `id -nG` lists `input`.

**"The kernel module uinput is not loaded".** Run the two commands that come with the message.

**The overlay appears slowly.** On Hyprland, [turn off the fade](#3-on-hyprland-turn-off-the-fade). You can also lower the delay on the space bar in the settings window.

**Moving windows with Alt and the touchpad no longer works.** The trigger key takes the touchpad from every other program. Choose a trigger key that you do not use together with the touchpad.

**A button or shape shows a message such as "grim is not installed".** Install [the tool it needs](#what-you-need), or use a custom command.

**"Rimkey may not change the brightness".** Run `brightnessctl set 5%-` in a terminal. If that fails too, the problem is in the setup of `brightnessctl`.

**"Empty workspace works only on Hyprland".** Use a custom command that does the same in your compositor.

**The wrong touchpad is used.** Rimkey takes the first one it finds. Start it with `rimkey daemon --touchpad /dev/input/eventN` to choose. The log names the touchpad and keyboards in use.

To see what Rimkey makes of your touches without running any action, stop the service and start a dry run. Ctrl+C ends it.

```sh
systemctl --user stop rimkey.service
rimkey daemon --dry-run
```

### Windows

If Rimkey cannot start, it says why in a message box. Later problems appear in the overlay for three seconds. There is no log file. To see the log, quit Rimkey from its icon beside the clock and start it from PowerShell:

```powershell
& "$env:LOCALAPPDATA\Programs\Rimkey\rimkey.exe" daemon
```

**"Rimkey needs a precision touchpad and Windows reports none".** Check that the touchpad is switched on, and look for a precision touchpad driver from the maker of the computer. If there is none, Rimkey cannot use this touchpad.

**Nothing happens in one particular program.** The program may run as administrator. Windows does not let Rimkey see keys while such a window is in front.

**Rimkey does not start at login.** Right-click its icon beside the clock and tick **Start at login**. It counts as off if you switched Rimkey off under **Startup** in the Windows settings.

**The page scrolls while you use Rimkey with two fingers.** Use one finger. Rimkey cannot keep two-finger scrolling from every program.

**The installer says "Rimkey is still open".** The settings window has changes that are not saved. Save or discard them, then choose **Retry**.

### Both

**The overlay never appears.** Look at the bottom of the settings window. It says "Running", or tells you how to start Rimkey. If it is running, take all fingers off the touchpad and hold only the trigger key. Rimkey waits while a finger is down, and does nothing if another key was already held.

**"The screen is locked".** The [actions that reach beyond sound and media](#actions) are refused then.

**"Another program is using the touchpad".** Something else has taken it. A Rimkey settings window that is recording a shape does that too.

**"This screen has no brightness control".** Rimkey changes the brightness of a built-in screen only.

**"No match" for a shape.** Use **Test shapes** in the settings window, then **Record again** for the shape that fails.

**A message that starts with "Config".** The configuration file has a mistake, and the message gives the line if it can. A running Rimkey keeps the old settings until you correct it. Rimkey does not start with a broken file. The settings window shows the full message and can replace the file with the defaults.

## How it works, and what it does with your keys

Rimkey is one program with two parts. `rimkey daemon` runs in the background, handles the touchpad and draws the overlay. `rimkey settings` is the settings window.

Rimkey has to notice when you hold the trigger key, and when you press any other key. So the background part receives every key press while it runs. This is what it does with them:

- It reads key presses and releases from every keyboard. It does not take them away, so your programs get them as usual. There is one exception, on Windows with Menu as the trigger key: if you touched the touchpad while you held it, Rimkey keeps the release of the Menu key from other programs, so that no context menu opens.
- It remembers only which keys are held at this moment, and forgets each one when you release it.
- It uses this for three questions: did the trigger key go down, did it come up, and is any other key pressed or held. On Windows it also uses it to put keys such as Alt or Ctrl back as you hold them after it pressed a shortcut.
- It never writes keys to a file or to the log, never shows them and never passes them on.

Rimkey makes no network connections. Commands you add yourself can do whatever you tell them to.

Recording a shape stores the path of your finger in the configuration file. Other touches are not stored.

### On Linux

Rimkey reads the keyboards and the touchpad from the kernel. The keys you type on the lock screen reach it too, and it treats them the same way.

It takes the touchpad from the pointer only while the trigger key is held, and gives it back when no finger is on it. If Rimkey ends or crashes, the kernel gives the touchpad back.

Rimkey presses one key itself. The first time you touch the touchpad while you hold the trigger key, it taps Muhenkan, a key from Japanese keyboards. Without that, a program could take the press of Alt alone as a command to open its menu.

### On Windows

Rimkey reads the keyboards and the touchpad through Raw Input, a part of Windows. While a window that runs as administrator is in front, Windows keeps the keys from Rimkey, so nothing happens.

Windows does not let a program take the touchpad. Instead, while the trigger key is held, Rimkey holds back the pointer movement, clicks and scrolling that come from the touchpad. A mouse still works. It stops at most two seconds after you release the key. If Rimkey ends or crashes, Windows removes this by itself. Some touchpad input gets past it. See [Limits](#limits).

Instead of Muhenkan it taps a key code that no keyboard has. It also presses keys for two actions: Win for Start menu, and Ctrl+Win+D for New desktop. The trigger key counts as released for that moment.

[GLOSSARY.md](GLOSSARY.md) explains the names used in the code, and [docs/adr](docs/adr) records why it is written in Rust with iced.

## Build and test

### Build on Linux

You need what is listed under [Build and install](#2-build-and-install).

```sh
cargo build --release --locked
cargo test --locked
```

The program is then at `target/release/rimkey`. The tests in `tests/daemon.rs` start the real program with a virtual touchpad and keyboard. They need the permissions from [step 1](#1-allow-rimkey-to-use-the-touchpad). Without write access to `/dev/uinput` they print `SKIPPED` and count as passed.

To look at the overlay without touching anything:

```sh
cargo run --example overlay -- demo
```

[`examples/overlay.rs`](examples/overlay.rs) lists the other states it can show.

### Build on Windows

You need [Rust](https://rustup.rs), the Visual Studio Build Tools with the C++ workload, which the Rust installer offers, and [Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 or newer for the installer.

Clone this repository. Then run this in its folder, in PowerShell:

```powershell
cargo build --release --locked
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" "/DVersion=0.1.0" packaging\windows\rimkey.iss
```

`0.1.0` is the version in `Cargo.toml`. The program is then at `target\release\rimkey.exe` and the installer at `target\release\rimkey-0.1.0-setup.exe`. `cargo test --locked` works on Windows too, without the tests in `tests/daemon.rs`.

## Limits

### Both

- Rimkey uses one touchpad at a time. The settings window always uses the first one it finds, also for recording.
- While you hold the trigger key, the touchpad does not scroll, click or move the pointer. On Windows there are exceptions, listed below.
- The canvas is only for shapes. A shape is one stroke with one finger.
- Shape matching has so far been tuned on simulated strokes.
- Brightness works on built-in screens, not on external monitors.

### Linux

- Only tried on Hyprland. See [what has been tested](#what-has-been-tested).
- Empty workspace works only on Hyprland. Elsewhere, use a custom command.
- The screenshot depends on `grim`, which does not work on every compositor.
- The trigger key is the physical key. If you swapped keys in your compositor, Rimkey does not know about it.

### Windows

- Not tested on a real laptop, on Windows 10, with a real screen brightness control or with two monitors.
- Only precision touchpads work.
- Gestures with three or four fingers still reach Windows while you hold the trigger key.
- Scrolling with two fingers still scrolls some programs while you hold the trigger key.
- Nothing happens while a window that runs as administrator is in front.
- `--touchpad` and `--keyboard` do not work.
- The installer is not signed.

## Licence

Rimkey is under the MIT licence. See [LICENSE](LICENSE). The licences of the libraries and fonts it ships are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
